//! What the game shows, built from the VM's events and memory, and drawn as quads.
//!
//! Layout comes from the game itself: the ADV text mode is the table `SetMesModeFormat(0,
//! label 96)` of `_system.scx` gives, in 1280x720 units (scaled here to 1920x1080).

use impacto_vm::save::{SaveKind, StorageRequest};
use impacto_vm::{DrawItem, Input, MAX_THREADS, Text, Vm, VmEvent, pad, vars};
use sg0_menus::backlog::LineVoice;
use sg0_menus::extras::MusicStatus;
use sg0_menus::script::{SW_SYSMENUSHOW, SW_SYSMESALPHA};
use sg0_menus::{DrawList, Surface};

use crate::assets::{Archive, FileId, Loader, Request};
use crate::backlog::BacklogQueue;
use crate::chara::{self, Character, Params, Sprite};
use crate::dialogue::{self, Dialogue, TEXT};
use crate::extra_voices::ExtraVoices;
use crate::font::{Font, Placed};
use crate::hud::{self, Hud};
use crate::layout::{DESIGN_HEIGHT, DESIGN_WIDTH};
use crate::menu::{Backgrounds, Painter, Surfaces};
use crate::movie::Movies;
use crate::render::{Blend, Fade, Quad, QuadBatch, TextureId};
use crate::screens::Screens;
use crate::screens::{MusicRequest, PhoneRingRequest, RevRequest};
use crate::sound::Sound;
use crate::text;

/// Background layers the scripts use (`BGload` slots).
const LAYERS: usize = 8;
/// Draw layers `Game.exe`'s scene walks (0x43F790): backgrounds and characters whose
/// `PRI` or `PRI2` is one of them are drawn, in this order.
const DRAW_LAYERS: std::ops::RangeInclusive<i32> = 0..=100;
/// Layers the movie may be drawn at in a frame ([`sg0_movies::vars::LAYERS`]).
const MOVIE_LAYERS: usize = 4;
const WHITE: [u8; 4] = [255; 4];
const HIGHLIGHT: [u8; 4] = [255, 230, 120, 255];

/// A background layer.
#[derive(Default)]
struct Layer {
    /// The picture shown. It stays while the next one loads: `Game.exe` holds the script
    /// until the new one is read and decoded (0x4844D0).
    picture: Picture,
    /// The `bg.mpk` entry asked for and on its way.
    pending: Option<i32>,
    state: BgState,
    /// `$W[3400 + slot]`: the surface `Game.exe` keeps this background in, which `BGswap`
    /// exchanges with the picture. The menus draw it by that number (the CG viewer).
    surface: i32,
}

/// What the scripts set for a background this frame (`Game.exe` 0x436BF0).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct BgState {
    /// `SF_BG1DISP`, unless the layer's hiding flag is set.
    shown: bool,
    /// `SW_BG1PRI`, `SW_BG1PRI2`.
    layers: [i32; 2],
    /// `SW_BG1ALPHA` plus its offset, of 255.
    alpha: i32,
    fade_type: i32,
    fade_count: i32,
    mask: i32,
    mask_range: i32,
}

/// A mask of `mask.mpk`, loaded the first time a fade uses it.
#[derive(Default, Clone, Copy, PartialEq)]
enum Mask {
    #[default]
    None,
    Loading,
    Ready(TextureId),
}

/// Something drawn on a draw layer.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    Background(usize),
    Character(usize),
    /// The movie at this opacity, after the layer's backgrounds and characters.
    Movie(u8),
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Picture {
    #[default]
    None,
    Texture {
        id: i32,
        texture: TextureId,
        size: [u32; 2],
        opaque: bool,
    },
    /// Ids with the high byte set are a plain colour (impacto's `Background2D::LoadSync`).
    Color([u8; 3]),
}

/// One of the choices offered.
struct Choice {
    glyphs: Vec<Placed>,
    /// Where a click picks it: x, y, width, height.
    area: [f32; 4],
}

/// Everything on screen but the VM's own state.
pub struct Scene<L> {
    pub loader: L,
    font: Font,
    debug: text::Font,
    layers: [Layer; LAYERS],
    characters: [Character; chara::SLOTS],
    /// By `mask.mpk` id; grows to the largest one used.
    masks: Vec<Mask>,
    /// `None` without an audio output (offline capture, no device).
    pub sound: Option<Sound>,
    /// Extra voice table (`_extra_voices.tsv`) for unvoiced dialogues and narration, empty
    /// when the active voice track has no `FileId(19999)`.
    pub extra_voices: ExtraVoices,
    /// The texture slots the scripts load pictures into (`LoadPic`), for the menus.
    pub surfaces: Surfaces,
    dialogue: Dialogue,
    /// The threads the frame draws, in order, and how many ([`Vm::draw_list`]).
    draws: [DrawItem; MAX_THREADS],
    draw_count: usize,
    /// Flag 1264 hides the scene's layers (`Game.exe` 0x48BE50).
    layers_hidden: bool,
    /// `$W[3318]`: opacity of the fills of draw type 3, 0 to 256; at 256 the layers under
    /// them are not drawn.
    fill_alpha: i32,
    choices: Vec<Choice>,
    selected: usize,
    /// Input for the next VM frame.
    pub next: Input,
    /// The scripts wait for this from the save data's store.
    pub storage: Option<StorageRequest>,
    /// Slots written this frame, whose pictures the app takes.
    pub written: Vec<(SaveKind, u8)>,
    /// What the scripts asked of the platform, for the app to hand on.
    pub request: Option<HostRequest>,
    /// The indicators over the story (draw type 6).
    pub hud: Hud,
    /// Lines that entered the backlog this frame, for the screens to lay out.
    pub backlog: BacklogQueue,
    pub movies: Movies,
    /// The game's mouse mode and the pointer, which the HUD's buttons follow.
    pub mouse: (bool, Option<[f32; 2]>),
    /// Textures dropped this frame, freed by the owner of the renderer.
    pub freed: Vec<TextureId>,
    /// Requests in flight.
    pub pending: usize,
    pub error: Option<anyhow::Error>,
}

impl<L: Loader> Scene<L> {
    pub fn new(loader: L, font: Font, debug: text::Font, sound: Option<Sound>) -> Self {
        Self {
            loader,
            font,
            debug,
            layers: Default::default(),
            characters: Default::default(),
            masks: Vec::new(),
            sound,
            extra_voices: ExtraVoices::default(),
            surfaces: Surfaces::default(),
            dialogue: Dialogue::default(),
            draws: [DrawItem::default(); MAX_THREADS],
            draw_count: 0,
            layers_hidden: false,
            fill_alpha: 0,
            choices: Vec::new(),
            selected: 0,
            next: Input::default(),
            storage: None,
            // A save and an automatic save in one frame at most.
            written: Vec::with_capacity(2),
            request: None,
            hud: Hud::default(),
            backlog: BacklogQueue::default(),
            movies: Movies::default(),
            mouse: (false, None),
            freed: Vec::new(),
            pending: 0,
            error: None,
        }
    }

    fn request(&mut self, request: Request) {
        self.pending += 1;
        self.loader.request(request);
    }

    /// Replaces the dialogue font (after switching language) and returns the old texture to free.
    pub fn set_font(&mut self, font: Font) -> TextureId {
        std::mem::replace(&mut self.font, font).texture()
    }

    /// Drops cached `system.mpk` and `manual.mpk` menu sheets so they reload from the newly
    /// selected language overlay on next draw.
    pub fn reload_language_surfaces(&mut self) {
        self.surfaces
            .reload_archives(&[Archive::SYSTEM, Archive::MANUAL], &mut self.freed);
    }

    /// Reacts to an event of the VM.
    pub fn handle(&mut self, event: VmEvent<'_>) {
        if let Some(sound) = &mut self.sound {
            let (loader, pending, extra_voices) =
                (&mut self.loader, &mut self.pending, &self.extra_voices);
            sound.handle(&event, extra_voices, |request| {
                *pending += 1;
                loader.request(request);
            });
        }
        match event {
            VmEvent::Line(line) => {
                let (name, body) = line.text.split_name().unwrap_or((None, line.text));
                let voiced = line.voice.is_some()
                    || self.extra_voices.lookup(line.script.0, line.line).is_some();
                self.dialogue.line(&self.font, name, body, voiced);
                tracing::info!(script = line.script.0, line = line.line, "line");
            }
            VmEvent::Choices(choices) => self.offer(choices),
            VmEvent::Movie { id, mode, .. } => self.movies.start(id, mode, &mut self.freed),
            VmEvent::MovieStop => self.movies.stop(&mut self.freed),
            // The window fades with the open flag the VM sets (see `Dialogue::frame`).
            VmEvent::Storage(request) => self.storage = Some(request),
            VmEvent::Exit => self.request = Some(HostRequest::Exit),
            VmEvent::Backlog { .. } | VmEvent::BacklogChoice { .. } => {
                self.backlog.push(&event, &self.extra_voices);
            }
            VmEvent::ScreenChange => self.request = Some(HostRequest::ToggleFullScreen),
            VmEvent::SlotWritten { kind, slot, icon } => {
                self.written.push((kind, slot));
                if icon {
                    self.hud.saved();
                }
            }
            VmEvent::Background { slot, id } => {
                let Some(layer) = self.layers.get_mut(usize::from(slot)) else {
                    return;
                };
                if id as u32 & 0xFF00_0000 != 0 {
                    let [_, r, g, b] = (id as u32).to_be_bytes();
                    let old = std::mem::replace(&mut layer.picture, Picture::Color([r, g, b]));
                    layer.pending = None;
                    self.free_picture(old);
                } else {
                    layer.pending = Some(id);
                    // Each layer loads its own copy: two layers rarely show the same picture.
                    self.request(Request::Png(Archive::BG, FileId(id as u32)));
                }
            }
            VmEvent::BackgroundRelease { slot } => {
                if let Some(layer) = self.layers.get_mut(usize::from(slot)) {
                    let old = std::mem::take(&mut layer.picture);
                    layer.pending = None;
                    self.free_picture(old);
                }
            }
            VmEvent::BackgroundSwap { a, b } => {
                let (a, b) = (usize::from(a), usize::from(b));
                if a < LAYERS && b < LAYERS {
                    let picture = std::mem::take(&mut self.layers[a].picture);
                    let pending = self.layers[a].pending.take();
                    self.layers[a].picture =
                        std::mem::replace(&mut self.layers[b].picture, picture);
                    self.layers[a].pending =
                        std::mem::replace(&mut self.layers[b].pending, pending);
                }
            }
            VmEvent::Character { slot, id, .. } => {
                let Some(character) = self.characters.get_mut(usize::from(slot)) else {
                    return;
                };
                let shown = character.sprite.as_ref().map(|s| s.id);
                // Already there or on its way: `Game.exe` reloads it, the picture is the
                // same.
                if character.pending == Some(id)
                    || (character.pending.is_none() && shown == Some(id))
                {
                    return;
                }
                character.pending = Some(id);
                self.request(Request::Chara(FileId(id as u32)));
            }
            VmEvent::CharacterRelease { slot } => {
                if let Some(character) = self.characters.get_mut(usize::from(slot)) {
                    if let Some(sprite) = character.sprite.take() {
                        self.freed.push(sprite.texture);
                    }
                    character.pending = None;
                }
            }
            VmEvent::CharacterSwap { a, b } => {
                let (a, b) = (usize::from(a), usize::from(b));
                if a < chara::SLOTS && b < chara::SLOTS {
                    let sprite = self.characters[a].sprite.take();
                    let pending = self.characters[a].pending.take();
                    self.characters[a].sprite =
                        std::mem::replace(&mut self.characters[b].sprite, sprite);
                    self.characters[a].pending =
                        std::mem::replace(&mut self.characters[b].pending, pending);
                }
            }
            VmEvent::Picture {
                surface,
                archive,
                file,
            } => self
                .freed
                .extend(self.surfaces.assign(surface, archive, file)),
            VmEvent::PictureRelease { surface } => {
                self.freed.extend(self.surfaces.release(surface));
            }
            // Saves and interface screens come later.
            _ => {}
        }
    }

    fn offer(&mut self, choices: &[Text<'_>]) {
        // Built when choices appear, a few times per chapter.
        self.choices.clear();
        let count = choices.len() as f32;
        let row = TEXT.size + 2.0 * TEXT.line_spacing;
        let top = (DESIGN_HEIGHT as f32 - count * row) / 2.0;
        for (i, text) in choices.iter().enumerate() {
            let y = top + i as f32 * row;
            let mut glyphs = Vec::new();
            let width = self.font.layout(*text, (0.0, y), TEXT, &mut glyphs);
            let x = (DESIGN_WIDTH as f32 - width) / 2.0;
            for glyph in &mut glyphs {
                glyph.x += x;
            }
            self.choices.push(Choice {
                glyphs,
                area: [0.0, y - TEXT.line_spacing, DESIGN_WIDTH as f32, row],
            });
        }
        self.selected = 0;
    }

    /// A picture asked by a layer arrived: it replaces the one shown.
    pub fn picture(&mut self, id: i32, texture: TextureId, size: [u32; 2], opaque: bool) -> bool {
        match self.layers.iter_mut().find(|l| l.pending == Some(id)) {
            Some(layer) => {
                layer.pending = None;
                let new = Picture::Texture {
                    id,
                    texture,
                    size,
                    opaque,
                };
                let old = std::mem::replace(&mut layer.picture, new);
                self.free_picture(old);
                true
            }
            None => {
                // Released or replaced while it loaded.
                self.freed.push(texture);
                false
            }
        }
    }

    /// A character sprite asked by a slot arrived: it replaces the one shown.
    pub fn chara(&mut self, sprite: Sprite) -> bool {
        let id = sprite.id;
        match self.characters.iter_mut().find(|c| c.pending == Some(id)) {
            Some(character) => {
                character.pending = None;
                if let Some(old) = character.sprite.replace(Box::new(sprite)) {
                    self.freed.push(old.texture);
                }
                true
            }
            None => {
                // Released or replaced while it loaded.
                self.freed.push(sprite.texture);
                false
            }
        }
    }

    /// A character sprite failed to load: the slot empties.
    pub fn chara_failed(&mut self, id: i32) {
        for character in &mut self.characters {
            if character.pending == Some(id) {
                character.pending = None;
                if let Some(old) = character.sprite.take() {
                    self.freed.push(old.texture);
                }
            }
        }
    }

    /// A background or a character is on its way ([`impacto_vm::Input::loading`]): the
    /// script that asked waits for it. `LoadPic`'s sheets load on first use instead, so
    /// they hold nothing.
    pub fn loading(&self) -> bool {
        self.layers.iter().any(|l| l.pending.is_some())
            || self.characters.iter().any(|c| c.pending.is_some())
    }

    fn free_picture(&mut self, picture: Picture) {
        if let Picture::Texture { texture, .. } = picture {
            self.freed.push(texture);
        }
    }

    /// A mask arrived (or failed to, with `None`: fades through it then show nothing).
    pub fn mask(&mut self, id: usize, texture: Option<TextureId>) -> bool {
        match (self.masks.get_mut(id), texture) {
            (Some(mask), Some(texture)) => {
                *mask = Mask::Ready(texture);
                true
            }
            (_, Some(texture)) => {
                self.freed.push(texture);
                false
            }
            (_, None) => false,
        }
    }

    /// A picture failed to load: the layer empties.
    pub fn picture_failed(&mut self, id: i32) {
        if let Some(layer) = self.layers.iter_mut().find(|l| l.pending == Some(id)) {
            layer.pending = None;
            let old = std::mem::take(&mut layer.picture);
            self.free_picture(old);
        }
    }

    /// After a VM frame: reads what the scripts set, moves fades and the text on. Returns
    /// whether the screen changed.
    pub fn follow(&mut self, vm: &Vm) -> bool {
        let mut changed = false;
        for slot in 0..LAYERS {
            let state = BgState::read(vm, slot);
            if matches!(state.fade_type, MASK_FADE | MASK_FADE_INVERTED) {
                self.want_mask(state.mask);
            }
            let layer = &mut self.layers[slot];
            if layer.state != state && state.shown {
                tracing::debug!(slot, ?state, "background");
            }
            changed |= layer.state != state;
            layer.state = state;
            // A constant index below `vars::GLOBALS`: the read always answers.
            layer.surface = vm.global(vars::SW_BG1SURF + slot).unwrap_or(-1);
        }
        // `Game.exe` 0x43F790 skips every character while this flag and this bit are set.
        self.movies.follow(vm);
        let hidden = vm.flag(vars::SF_UIHIDDEN).unwrap_or(false)
            && vm.global(vars::SW_GAMESTATE).unwrap_or(0) & 2 != 0;
        let lips = match &mut self.sound {
            Some(sound) => {
                sound.follow(vm);
                [0, 1, 2].map(|n| sound.lip_level(n))
            }
            None => [0; 3],
        };
        for (slot, character) in self.characters.iter_mut().enumerate() {
            let mut params = Params::read(vm, slot, lips);
            params.shown &= !hidden;
            if character.params != params {
                tracing::debug!(slot, ?params, "character");
            }
            changed |= character.params != params;
            character.params = params;
        }
        changed |= self.dialogue.frame(vm);

        let mut draws = [DrawItem::default(); MAX_THREADS];
        let list = vm.draw_list(&mut draws);
        let layers_hidden = vm.flag(SF_LAYERS_HIDDEN).unwrap_or(false);
        let fill_alpha = vm.global(SW_FILL_ALPHA).unwrap_or(0);
        changed |= list != &self.draws[..self.draw_count]
            || (layers_hidden, fill_alpha) != (self.layers_hidden, self.fill_alpha);
        self.draw_count = list.len();
        self.draws[..list.len()].copy_from_slice(list);
        (self.layers_hidden, self.fill_alpha) = (layers_hidden, fill_alpha);
        // The game steps the HUD as it draws it.
        if self.draws_kind(DRAW_HUD) {
            let (mouse, pointer) = self.mouse;
            changed |= self.hud.frame(vm, mouse, pointer);
        }
        changed
    }

    /// A thread of the frame draws the menus (draw type 10).
    pub fn draws_menus(&self) -> bool {
        self.draws_kind(DRAW_MENUS)
    }

    /// A thread of the frame draws the message box (draw type 11).
    pub fn draws_message_box(&self) -> bool {
        self.draws_kind(DRAW_MESSAGE_BOX)
    }

    fn draws_kind(&self, kind: i32) -> bool {
        self.draws[..self.draw_count]
            .iter()
            .any(|item| item.kind == kind)
    }

    /// Starts loading mask `id` unless it is there or on its way.
    fn want_mask(&mut self, id: i32) {
        let Ok(index) = usize::try_from(id) else {
            return;
        };
        if index >= self.masks.len() {
            // A handful of masks over a whole game.
            self.masks.resize(index + 1, Mask::None);
        }
        if self.masks[index] == Mask::None {
            self.masks[index] = Mask::Loading;
            self.request(Request::Png(Archive::MASK, FileId(index as u32)));
        }
    }

    /// The whole line is on screen, the window fully shown, and the VM waits for the player.
    /// Only the offline capture asks.
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    pub fn line_ready(&self) -> bool {
        self.dialogue.ready()
    }

    /// Goes on without a button: the offline capture reads its lines this way. Picks the
    /// highlighted choice when there are some.
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    pub fn advance(&mut self) -> bool {
        if self.accept() {
            return true;
        }
        self.next.advance = true;
        false
    }

    /// Enter or Space: picks the highlighted choice, if any. Otherwise the press goes to the
    /// VM as the pad's A.
    pub fn accept(&mut self) -> bool {
        if self.choices.is_empty() {
            return false;
        }
        self.next.answer = Some(self.selected as i32);
        self.choices.clear();
        true
    }

    /// A click at design coordinates: on a choice it picks it. Otherwise the click goes to
    /// the VM, which advances with it.
    pub fn click(&mut self, x: f32, y: f32) -> bool {
        let Some(i) = self.choices.iter().position(|c| {
            let [cx, cy, w, h] = c.area;
            (cx..cx + w).contains(&x) && (cy..cy + h).contains(&y)
        }) else {
            return false;
        };
        self.selected = i;
        self.accept()
    }

    /// Whether the game is in active dialogue reading state (no menus or message boxes up,
    /// `Game.exe` 0x489E10).
    pub fn is_reading_dialogue(&self, vm: &Vm) -> bool {
        let word = |i| vm.global(i).unwrap_or(0);
        word(vars::SW_GAMESTATE) & 5 == 1
            && word(vars::SW_GLOBALSYSMES) == 0xFF
            && !vm.flag(vars::SF_UIHIDDEN).unwrap_or(false)
            && word(SW_SYSMENUSHOW) == 0
            && word(SW_SYSMESALPHA) == 0
    }

    /// Whether a dialogue line is currently revealing glyphs in active reading state.
    pub fn is_dialogue_revealing(&self, vm: &Vm) -> bool {
        self.is_reading_dialogue(vm) && self.dialogue.revealing()
    }

    /// The text display takes an advance while the line is still coming out: the line
    /// shows whole, and the press does not end it. The VM's message wait would take it
    /// otherwise, as it cannot see the text. Read where the game reads the message input
    /// (0x489E10: game state, no global system message, the window not hidden) and when no
    /// menu or message box is up. Returns whether it revealed glyphs.
    ///
    /// When `touch_reveal_only` is set (a touch tap that started while the line was still
    /// revealing and finished just after the last glyph reached full alpha), the tap click is
    /// still consumed so releasing the finger does not skip the line.
    pub fn take_reveal_press(
        &mut self,
        vm: &Vm,
        input: &mut Input,
        touch_reveal_only: bool,
    ) -> bool {
        if !self.is_reading_dialogue(vm) {
            return false;
        }
        let buttons = pad::CUSTOM[23] | pad::CUSTOM[40];
        let pressed = input.pressed & buttons != 0;
        let clicked = input.mouse_pressed & 1 != 0 && input.hud_hover == 0;
        if !(pressed || clicked) {
            return false;
        }
        if self.dialogue.revealing() && self.dialogue.show_all() {
            input.pressed &= !buttons;
            if clicked {
                input.mouse_pressed &= !1;
            }
            return true;
        }
        if touch_reveal_only && clicked {
            input.mouse_pressed &= !1;
        }
        false
    }

    /// Moves the highlighted choice.
    pub fn select(&mut self, down: bool) -> bool {
        let n = self.choices.len();
        if n == 0 {
            return false;
        }
        self.selected = if down {
            (self.selected + 1) % n
        } else {
            (self.selected + n - 1) % n
        };
        true
    }

    /// What each drawn thread shows, in the draw list's order (`Game.exe` 0x48BE50), with
    /// what the `screens` drew this frame; `blocks`: sheets may load as BC blocks. When the
    /// system menu shows the scene, what is drawn before the menus goes into
    /// [`Surface::SCENE`] instead of the screen: the game draws every frame into that
    /// target (8), which the menu's monitor reads (0x456F70).
    pub fn compose(&mut self, batch: &mut QuadBatch, blocks: bool, screens: &Screens) {
        let mut capturing = false;
        if screens.shows_scene()
            && let Some(target) = self.surfaces.target(Surface::SCENE)
        {
            batch.begin_target(target, Some([0, 0, 0, 255]));
            capturing = true;
        }
        let mut phone_drawn = false;
        for i in 0..self.draw_count {
            let item = self.draws[i];
            match item.kind {
                DRAW_WINDOW => self.compose_window(batch, blocks),
                DRAW_SCENE if !self.layers_hidden && self.fill_alpha != 256 => {
                    self.compose_layers(batch);
                    self.paint(screens.phone_widget(), batch, blocks);
                }
                DRAW_SCENE => {
                    self.paint(screens.phone_widget(), batch, blocks);
                }
                DRAW_FILL => {
                    let [_, r, g, b] = item.colour.to_be_bytes();
                    let alpha = self.fill_alpha.clamp(0, 255) as u8;
                    let full = [0.0, 0.0, DESIGN_WIDTH as f32, DESIGN_HEIGHT as f32];
                    self.debug.rect(batch, full, [r, g, b, alpha]);
                }
                DRAW_MENUS => {
                    if !phone_drawn {
                        self.paint(screens.phone(), batch, blocks);
                        phone_drawn = true;
                    }
                    if capturing {
                        batch.end_target();
                        capturing = false;
                    }
                    self.paint(screens.menus(), batch, blocks);
                    if screens.draws_extras() && self.movies.draws_over_extras() {
                        self.movies.draw(batch, 255);
                    }
                }
                DRAW_MESSAGE_BOX => {
                    if !phone_drawn {
                        self.paint(screens.phone(), batch, blocks);
                        phone_drawn = true;
                    }
                    self.paint(screens.message_box(), batch, blocks);
                }
                DRAW_HUD => {
                    let (loader, pending) = (&mut self.loader, &mut self.pending);
                    let mut request = |request| {
                        *pending += 1;
                        loader.request(request);
                    };
                    let sheet = self.surfaces.get(hud::MESWIN, blocks, &mut request);
                    let hint = self.surfaces.get(hud::DATA01, blocks, &mut request);
                    self.hud.draw(batch, sheet, hint);
                }
                // TEMP: message pages (4), 0x4514F0 (21), 0x448E00 (30), 0x430690 (31)
                // (waits for: each of those ported)
                _ => {}
            }
        }
        if !phone_drawn {
            self.paint(screens.phone(), batch, blocks);
        }
        if capturing {
            batch.end_target();
        }
    }

    /// Voice channels still busy ([`Sound::voices`]); none without a sound output.
    pub fn voices(&self) -> u8 {
        self.sound.as_ref().map_or(0, Sound::voices)
    }

    /// The music channel as the extras' player reads it; nothing plays without a sound
    /// output.
    pub fn music_status(&self) -> MusicStatus {
        self.sound
            .as_ref()
            .map_or_else(MusicStatus::default, Sound::music_status)
    }

    /// Carries out what the phone's ringtone picker asked.
    pub fn phone_ring(&mut self, request: PhoneRingRequest) {
        let Some(sound) = &mut self.sound else {
            return;
        };
        match request {
            PhoneRingRequest::Ring(id) => {
                let (loader, pending) = (&mut self.loader, &mut self.pending);
                sound.play_ringtone(id, |request| {
                    *pending += 1;
                    loader.request(request);
                });
            }
            PhoneRingRequest::Stop => sound.stop_ringtone(),
        }
    }

    /// Carries out what the backlog asked of its voice channel.
    pub fn rev(&mut self, request: RevRequest) {
        let Some(sound) = &mut self.sound else {
            return;
        };
        match request {
            RevRequest::Play(LineVoice { voice, character }) => {
                let (loader, pending) = (&mut self.loader, &mut self.pending);
                sound.play_backlog_voice(voice, character, |request| {
                    *pending += 1;
                    loader.request(request);
                });
            }
            RevRequest::Stop => sound.stop_backlog_voice(),
        }
    }

    /// Carries out what the extras' music player asked.
    pub fn music(&mut self, request: MusicRequest) {
        let Some(sound) = &mut self.sound else {
            return;
        };
        match request {
            MusicRequest::Play {
                id,
                looped,
                after_fade,
            } => {
                let (loader, pending) = (&mut self.loader, &mut self.pending);
                sound.play_music(id, looped, after_fade, |request| {
                    *pending += 1;
                    loader.request(request);
                });
            }
            MusicRequest::Stop { fade } => sound.stop_music(fade),
        }
    }

    /// The backgrounds' surfaces and their pictures, for the menus.
    pub fn backgrounds(&self) -> Backgrounds {
        self.layers.each_ref().map(|layer| {
            let picture = match layer.picture {
                Picture::Texture { texture, size, .. } => Some((texture, size[0], size[1])),
                _ => None,
            };
            (layer.surface, picture)
        })
    }

    /// Adds what a screen drew to `batch`.
    fn paint(&mut self, list: &DrawList, batch: &mut QuadBatch, blocks: bool) {
        let backgrounds = self.backgrounds();
        let (loader, pending) = (&mut self.loader, &mut self.pending);
        let mut painter = Painter {
            surfaces: &mut self.surfaces,
            backgrounds,
            blocks,
            request: |request| {
                *pending += 1;
                loader.request(request);
            },
            white: self.debug.texture,
            white_uv: self.debug.white_uv(),
        };
        painter.draw(list, batch);
    }

    /// Backgrounds and characters of draw type 1 (`Game.exe` 0x43F790).
    pub fn compose_layers(&mut self, batch: &mut QuadBatch) {
        // Backgrounds then characters, each slot at `PRI` then `PRI2`, layer by layer; at
        // most 26 entries, sorted without allocating.
        let mut items =
            [(i32::MAX, Item::Background(0), 0u8); 2 * (LAYERS + chara::SLOTS) + MOVIE_LAYERS];
        let mut count = 0;
        let mut add = |layers: [i32; 2], item: Item| {
            for (which, layer) in (0u8..).zip(layers) {
                if DRAW_LAYERS.contains(&layer) {
                    items[count] = (layer, item, which);
                    count += 1;
                }
            }
        };
        for (slot, layer) in self.layers.iter().enumerate() {
            if layer.state.shown {
                add(layer.state.layers, Item::Background(slot));
            }
        }
        for (slot, character) in self.characters.iter().enumerate() {
            if character.params.shown {
                add(character.params.layers, Item::Character(slot));
            }
        }
        for (layer, alpha) in self.movies.layers() {
            if DRAW_LAYERS.contains(&layer) {
                items[count] = (layer, Item::Movie(alpha), 0);
                count += 1;
            }
        }
        let items = &mut items[..count];
        items.sort_unstable();
        for &(_, item, _) in items.iter() {
            match item {
                Item::Background(slot) => self.draw_background(batch, &self.layers[slot]),
                Item::Character(slot) => self.characters[slot].compose(batch),
                Item::Movie(alpha) => self.movies.draw(batch, alpha),
            }
        }
    }

    /// The message window of draw type 0, and the choices offered.
    fn compose_window(&mut self, batch: &mut QuadBatch, blocks: bool) {
        if self.dialogue.visible() {
            let (loader, pending) = (&mut self.loader, &mut self.pending);
            let sheet = dialogue::sheet(&mut self.surfaces, blocks, &mut |request| {
                *pending += 1;
                loader.request(request);
            });
            self.dialogue.draw(batch, &self.font, sheet);
        }
        if !self.choices.is_empty() {
            for (i, choice) in self.choices.iter().enumerate() {
                self.debug.rect(batch, choice.area, [0, 0, 0, 150]);
                let color = if i == self.selected { HIGHLIGHT } else { WHITE };
                self.font
                    .draw(batch, &choice.glyphs, TEXT.size, color, None);
            }
        }
    }

    /// A background by its fade type (`Game.exe`'s table at 0x5C7E90): through its mask for
    /// types 15 and 16, nothing for 17 and 18 (empty in the PC build), plainly otherwise.
    // TEMP: display modes (`SW_BG1DISPMODE`: position, scale, part of the picture) and the
    // other fade types (wipes drawn into surface 100, effect shaders) (waits for: a pass over
    // `Game.exe` 0x4377E0 and the cases of 0x5C7E90 with captures to compare).
    fn draw_background(&self, batch: &mut QuadBatch, layer: &Layer) {
        let state = &layer.state;
        if state.alpha <= 0 {
            return;
        }
        let full = [0.0, 0.0, DESIGN_WIDTH as f32, DESIGN_HEIGHT as f32];
        let uv = [0.0, 0.0, 1.0, 1.0];
        let alpha = state.alpha.min(255) as u8;
        let masked = match state.fade_type {
            MASK_FADE | MASK_FADE_INVERTED => {
                let mask = usize::try_from(state.mask)
                    .ok()
                    .and_then(|i| self.masks.get(i).copied());
                // Not loaded yet: the fade has just started and shows (almost) nothing.
                let (Some(Mask::Ready(mask)), true) = (mask, state.fade_count != 0) else {
                    return;
                };
                let inverted = state.fade_type == MASK_FADE_INVERTED;
                Some((
                    mask,
                    Fade::new(state.fade_count, state.mask_range, inverted),
                ))
            }
            17 | 18 => return,
            _ => None,
        };
        match (layer.picture, masked) {
            (Picture::Texture { texture, .. }, Some((mask, fade))) => {
                // The mask covers the screen (`Game.exe` 0x44C580 maps the picture's part
                // shown, here all of it, onto the whole mask).
                let quad = Quad::rect(full, uv, [255, 255, 255, alpha]);
                batch.push_masked(texture, Blend::Masked(mask), quad, uv, fade);
            }
            (Picture::Color([r, g, b]), Some((mask, fade))) => {
                let quad = Quad::rect(full, self.debug.white_uv(), [r, g, b, alpha]);
                batch.push_masked(self.debug.texture, Blend::Masked(mask), quad, uv, fade);
            }
            (
                Picture::Texture {
                    texture, opaque, ..
                },
                None,
            ) => {
                let blend = if opaque && alpha == 255 {
                    Blend::Opaque
                } else {
                    Blend::Alpha
                };
                batch.push(texture, blend, Quad::rect(full, uv, [255, 255, 255, alpha]));
            }
            (Picture::Color([r, g, b]), None) => self.debug.rect(batch, full, [r, g, b, alpha]),
            (Picture::None, _) => {}
        }
    }
}

impl BgState {
    fn read(vm: &Vm, slot: usize) -> Self {
        // Every index here is a constant below `vars::GLOBALS`, so the reads always answer.
        let w = |offset: usize| {
            vm.global(vars::SW_BG1NO + offset + slot * vars::BG_STRUCT)
                .unwrap_or(0)
        };
        let alpha_offset = vm
            .global(SW_BG1ALPHA_OFS + SW_BG_OFS_STRUCT * slot)
            .unwrap_or(0);
        Self {
            shown: vm.flag(SF_BG1DISP + slot).unwrap_or(false)
                && !vm.flag(SF_BG1HIDE + slot).unwrap_or(false),
            layers: [w(SW_BG1PRI_OFFSET), w(SW_BG1PRI2_OFFSET)],
            alpha: w(SW_BG1ALPHA_OFFSET) + alpha_offset,
            fade_type: w(SW_BG1FADETYPE_OFFSET),
            fade_count: w(SW_BG1FADECT_OFFSET),
            mask: w(SW_BG1MASKNO_OFFSET),
            mask_range: w(SW_BG1MASKFADERANGE_OFFSET),
        }
    }
}

/// Words of a background layer's record after `SW_BG1NO` (4507), impacto's names, the
/// places `Game.exe` 0x436BF0 reads.
const SW_BG1PRI_OFFSET: usize = 1;
const SW_BG1FADECT_OFFSET: usize = 3;
const SW_BG1FADETYPE_OFFSET: usize = 4;
const SW_BG1ALPHA_OFFSET: usize = 6;
const SW_BG1MASKNO_OFFSET: usize = 7;
const SW_BG1MASKFADERANGE_OFFSET: usize = 8;
const SW_BG1PRI2_OFFSET: usize = 11;
/// Offsets added to the record, 10 words per layer from 2400 (`Game.exe` 0x436BF0; impacto
/// puts them at 2500, where SG0 keeps the characters'); the alpha's is the ninth.
const SW_BG1ALPHA_OFS: usize = 2408;
const SW_BG_OFS_STRUCT: usize = 10;
/// Flag of layer 0's visibility, `SF_BG1DISP`.
const SF_BG1DISP: usize = 2400;
/// What the scripts ask of the platform.
#[derive(Debug, PartialEq, Eq)]
pub enum HostRequest {
    /// `ExitGame` (`Game.exe` 0x483220): close the game.
    Exit,
    /// `ScreenChange` (0x483200): swap full screen and window.
    ToggleFullScreen,
    /// The options' display settings took effect (0x454BF2, then 0x4906F0 resizes).
    Display(Display),
    /// The player picked a different language in Options; persist this code in host settings.
    Language(String),
    /// The player picked a different voice language in Options; persist this code in host settings.
    VoiceLanguage(String),
}

/// Full screen or a window, and the window's size: the options' display settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Display {
    pub full_screen: bool,
    /// 0 1024x576, 1 1280x720, 2 1920x1080, as the options number them.
    pub resolution: u8,
}

/// Draw types of the threads (`Game.exe` 0x48BE50): the message window, the scene's
/// layers, a fill of the thread's colour, the title and system menus.
const DRAW_WINDOW: i32 = 0;
const DRAW_SCENE: i32 = 1;
const DRAW_FILL: i32 = 3;
const DRAW_HUD: i32 = 6;
const DRAW_MENUS: i32 = 10;
const DRAW_MESSAGE_BOX: i32 = 11;
/// Hides the scene's layers (`Game.exe` 0x48BE50); our name.
const SF_LAYERS_HIDDEN: usize = 1264;
/// Opacity of the fills of draw type 3 (`Game.exe` 0x48BE50); our name.
const SW_FILL_ALPHA: usize = 3318;

/// Hides layer 0 while set (`Game.exe` 0x43F790 skips the layer); our name.
const SF_BG1HIDE: usize = 1270;
/// Fade types that draw through a mask of `mask.mpk`, `sh002ttlv_ps.cg` and its inverse.
const MASK_FADE: i32 = 15;
const MASK_FADE_INVERTED: i32 = 16;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::RgbaImage;

    struct Requests(Vec<Request>);

    impl Loader for Requests {
        fn request(&mut self, request: Request) {
            self.0.push(request);
        }

        fn recycle(&mut self, _: RgbaImage) {}
    }

    fn scene() -> Scene<Requests> {
        let font = Font::new(TextureId(0), 6016, Font::empty_ink());
        let debug = text::Font {
            texture: TextureId(0),
        };
        Scene::new(Requests(Vec::new()), font, debug, None)
    }

    fn shown(scene: &Scene<Requests>) -> Option<TextureId> {
        match scene.layers[0].picture {
            Picture::Texture { texture, .. } => Some(texture),
            _ => None,
        }
    }

    #[test]
    fn a_background_stays_until_the_next_one_is_in() {
        let mut scene = scene();
        scene.handle(VmEvent::Background { slot: 0, id: 5 });
        assert!(scene.loading());
        scene.picture(5, TextureId(1), [1920, 1080], true);
        assert!(!scene.loading());
        scene.handle(VmEvent::Background { slot: 0, id: 6 });
        // The scripts wait while the old picture still shows.
        assert!(scene.loading());
        assert_eq!(shown(&scene), Some(TextureId(1)));
        assert!(scene.freed.is_empty());
        scene.picture(6, TextureId(2), [1920, 1080], true);
        assert_eq!(shown(&scene), Some(TextureId(2)));
        assert_eq!(scene.freed, [TextureId(1)]);
        assert!(!scene.loading());
    }

    #[test]
    fn touch_reveal_only_consumes_click_after_line_finished_revealing() {
        // Minimal valid SC3 script that just halts cleanly so Vm::new succeeds.
        struct DummyScripts;
        impl impacto_vm::ScriptSource for DummyScripts {
            type Error = std::io::Error;
            fn read(
                &mut self,
                _id: impacto_vm::ScriptId,
                buf: &mut Vec<u8>,
            ) -> Result<(), Self::Error> {
                // Header: "SC3\0", string_table_ofs=24, return_table_ofs=24, label0=24, End=0x00
                let mut sc3 = Vec::new();
                sc3.extend_from_slice(b"SC3\0");
                sc3.extend_from_slice(&24u32.to_le_bytes());
                sc3.extend_from_slice(&24u32.to_le_bytes());
                sc3.extend_from_slice(&24u32.to_le_bytes());
                sc3.extend_from_slice(&24u32.to_le_bytes());
                sc3.extend_from_slice(&24u32.to_le_bytes());
                sc3.push(0x00);
                buf.extend_from_slice(&sc3);
                Ok(())
            }
        }
        let mut vm = Vm::new(&mut DummyScripts, impacto_vm::ScriptId(0), 0).unwrap();
        vm.put_global(vars::SW_GAMESTATE, 1);
        vm.put_global(vars::SW_GLOBALSYSMES, 0xFF);
        let mut scene = scene();
        // Line is already fully revealed (`dialogue.revealing() == false`), simulating a short
        // line that finished revealing between TouchPhase::Start and TouchPhase::End.
        let mut input = Input {
            mouse_pressed: 1,
            hud_hover: 0,
            ..Input::default()
        };
        assert!(!scene.take_reveal_press(&vm, &mut input, true));
        assert_eq!(
            input.mouse_pressed, 0,
            "tap that started while revealing must not skip the line"
        );
        // A tap on a HUD button (hud_hover != 0) is still delivered even if touch_reveal_only.
        let mut hud_input = Input {
            mouse_pressed: 1,
            hud_hover: impacto_vm::hud::AUTO,
            ..Input::default()
        };
        assert!(!scene.take_reveal_press(&vm, &mut hud_input, true));
        assert_eq!(hud_input.mouse_pressed, 1);
    }
}
