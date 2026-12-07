//! What the game shows, built from the VM's events and memory, and drawn as quads.
//!
//! Layout comes from the game itself: the ADV text mode is the table `SetMesModeFormat(0,
//! label 96)` of `_system.scx` gives, in 1280x720 units (scaled here to 1920x1080).

use impacto_vm::{Input, MoviePosition, Text, Vm, VmEvent, pad, vars};

use crate::assets::{Archive, FileId, Loader, Request};
use crate::chara::{self, Character, Loading, Params, Sprite};
use crate::font::{Font, Placed, Style};
use crate::layout::{DESIGN_HEIGHT, DESIGN_WIDTH};
use crate::render::{Blend, Fade, Quad, QuadBatch, TextureId};
use crate::sound::Sound;
use crate::text;

/// 1280x720 script units to design pixels.
const UNIT: f32 = DESIGN_WIDTH as f32 / 1280.0;
/// ADV mode 0 of `_system.scx`: text from (129, 520), 32-unit glyphs, lines 8 units apart,
/// 1070 units wide; the speaker's name centred on (200, 678) in 20-unit glyphs.
const TEXT_ORIGIN: (f32, f32) = (129.0 * UNIT, 520.0 * UNIT);
const TEXT: Style = Style {
    size: 32.0 * UNIT,
    line_spacing: 8.0 * UNIT,
    max_width: 1070.0 * UNIT,
};
const NAME_CENTER: (f32, f32) = (200.0 * UNIT, 678.0 * UNIT);
const NAME: Style = Style {
    size: 20.0 * UNIT,
    line_spacing: 0.0,
    max_width: f32::INFINITY,
};
/// The message window of `meswin.dds` (its first variant), drawn along the bottom edge. Its
/// place is not in the mode table; the bottom edge fits the text's place in it.
pub const TEXTBOX: [u32; 4] = [0, 886, 1920, 323];
/// Window fade, in frames. impacto's CHAOS;CHILD profile uses 0.33 s; SG0's is not known.
const WINDOW_FADE: u16 = 20;
/// Glyphs revealed per frame. The game's text speed setting is not ported yet.
const GLYPHS_PER_FRAME: usize = 2;
/// Background layers the scripts use (`BGload` slots).
const LAYERS: usize = 8;
/// Draw layers `Game.exe`'s scene walks (0x43F790): backgrounds and characters whose
/// `PRI` or `PRI2` is one of them are drawn, in this order.
const DRAW_LAYERS: std::ops::RangeInclusive<i32> = 0..=100;
const WHITE: [u8; 4] = [255; 4];
const HIGHLIGHT: [u8; 4] = [255, 230, 120, 255];

/// A background layer.
#[derive(Default)]
struct Layer {
    picture: Picture,
    state: BgState,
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
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Picture {
    #[default]
    None,
    /// `bg.mpk` entry being loaded.
    Loading(i32),
    Texture {
        id: i32,
        texture: TextureId,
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
    textbox: TextureId,
    layers: [Layer; LAYERS],
    characters: [Character; chara::SLOTS],
    /// By `mask.mpk` id; grows to the largest one used.
    masks: Vec<Mask>,
    /// `None` without an audio output (offline capture, no device).
    pub sound: Option<Sound>,
    /// Frames of the window's fade done: 0 hidden, [`WINDOW_FADE`] fully shown.
    window: u16,
    window_open: bool,
    line: Vec<Placed>,
    name: Vec<Placed>,
    /// Glyphs of the line revealed so far.
    revealed: usize,
    /// The VM waits for the player to read the line.
    line_waits: bool,
    choices: Vec<Choice>,
    selected: usize,
    /// The VM waits for a click without a line (a system message).
    message_waits: bool,
    /// Input for the next VM frame.
    pub next: Input,
    /// Textures dropped this frame, freed by the owner of the renderer.
    pub freed: Vec<TextureId>,
    /// Requests in flight.
    pub pending: usize,
    pub error: Option<anyhow::Error>,
}

impl<L: Loader> Scene<L> {
    pub fn new(
        loader: L,
        font: Font,
        debug: text::Font,
        textbox: TextureId,
        sound: Option<Sound>,
    ) -> Self {
        Self {
            loader,
            font,
            debug,
            textbox,
            layers: Default::default(),
            characters: Default::default(),
            masks: Vec::new(),
            sound,
            window: 0,
            window_open: false,
            // Sized once for the longest lines.
            line: Vec::with_capacity(256),
            name: Vec::with_capacity(32),
            revealed: 0,
            line_waits: false,
            choices: Vec::new(),
            selected: 0,
            message_waits: false,
            next: Input::default(),
            freed: Vec::new(),
            pending: 0,
            error: None,
        }
    }

    fn request(&mut self, request: Request) {
        self.pending += 1;
        self.loader.request(request);
    }

    /// Reacts to an event of the VM.
    pub fn handle(&mut self, event: VmEvent<'_>) {
        if let Some(sound) = &mut self.sound {
            let (loader, pending) = (&mut self.loader, &mut self.pending);
            sound.handle(&event, |request| {
                *pending += 1;
                loader.request(request);
            });
        }
        match event {
            VmEvent::Line(line) => {
                let (name, body) = line.text.split_name().unwrap_or((None, line.text));
                self.font.layout(body, TEXT_ORIGIN, TEXT, &mut self.line);
                self.name.clear();
                if let Some(name) = name {
                    let width = self
                        .font
                        .layout(name, (0.0, NAME_CENTER.1), NAME, &mut self.name);
                    for glyph in &mut self.name {
                        glyph.x += NAME_CENTER.0 - width / 2.0;
                    }
                }
                self.revealed = 0;
                self.line_waits = true;
                tracing::info!(script = line.script.0, line = line.line, "line");
            }
            VmEvent::Choices(choices) => self.offer(choices),
            VmEvent::SystemMessage { messages, choices } => {
                if let Some(first) = messages.first() {
                    self.font.layout(*first, TEXT_ORIGIN, TEXT, &mut self.line);
                    self.name.clear();
                    self.revealed = self.line.len();
                }
                if choices.is_empty() {
                    self.message_waits = true;
                } else {
                    self.offer(choices);
                }
            }
            // The title screen is not drawn yet: start a new game at once.
            VmEvent::TitleMenu { mode } => {
                if mode == vars::TITLE_PRESS_TO_START {
                    self.next.pressed |= pad::A;
                } else if mode == vars::TITLE_MAIN {
                    self.next.answer = Some(0);
                }
            }
            // Movies do not play yet: report each one as over.
            VmEvent::Movie { .. } => {
                self.next.movie = Some(MoviePosition {
                    frame: 1,
                    frames: 1,
                });
            }
            VmEvent::Window { open, .. } => {
                self.window_open = open;
                if !open {
                    self.line.clear();
                    self.name.clear();
                    self.revealed = 0;
                    self.line_waits = false;
                }
            }
            VmEvent::Background { slot, id } => {
                let Some(layer) = self.layers.get_mut(usize::from(slot)) else {
                    return;
                };
                if let Picture::Texture { texture, .. } = layer.picture {
                    self.freed.push(texture);
                }
                if id as u32 & 0xFF00_0000 != 0 {
                    let [_, r, g, b] = (id as u32).to_be_bytes();
                    layer.picture = Picture::Color([r, g, b]);
                } else {
                    layer.picture = Picture::Loading(id);
                    // Each layer loads its own copy: two layers rarely show the same picture.
                    self.request(Request::Png(Archive::BG, FileId(id as u32)));
                }
            }
            VmEvent::BackgroundRelease { slot } => {
                if let Some(layer) = self.layers.get_mut(usize::from(slot)) {
                    if let Picture::Texture { texture, .. } = layer.picture {
                        self.freed.push(texture);
                    }
                    layer.picture = Picture::None;
                }
            }
            VmEvent::BackgroundSwap { a, b } => {
                let (a, b) = (usize::from(a), usize::from(b));
                if a < LAYERS && b < LAYERS {
                    let picture = std::mem::take(&mut self.layers[a].picture);
                    self.layers[a].picture =
                        std::mem::replace(&mut self.layers[b].picture, picture);
                }
            }
            VmEvent::Character { slot, id, .. } => {
                let Some(character) = self.characters.get_mut(usize::from(slot)) else {
                    return;
                };
                match &character.sprite {
                    // Already there: `Game.exe` reloads it, the picture is the same.
                    Loading::Ready(sprite) if sprite.id == id => return,
                    Loading::Pending(pending) if *pending == id => return,
                    Loading::Ready(sprite) => self.freed.push(sprite.texture),
                    _ => {}
                }
                character.sprite = Loading::Pending(id);
                self.request(Request::Chara(FileId(id as u32)));
            }
            VmEvent::CharacterRelease { slot } => {
                if let Some(character) = self.characters.get_mut(usize::from(slot)) {
                    if let Loading::Ready(sprite) = &character.sprite {
                        self.freed.push(sprite.texture);
                    }
                    character.sprite = Loading::None;
                }
            }
            VmEvent::CharacterSwap { a, b } => {
                let (a, b) = (usize::from(a), usize::from(b));
                if a < chara::SLOTS && b < chara::SLOTS {
                    let sprite = std::mem::take(&mut self.characters[a].sprite);
                    self.characters[a].sprite =
                        std::mem::replace(&mut self.characters[b].sprite, sprite);
                }
            }
            // Pictures, sound, saves and interface screens come later.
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

    /// A picture asked by a layer arrived.
    pub fn picture(&mut self, id: i32, texture: TextureId, opaque: bool) -> bool {
        match self
            .layers
            .iter_mut()
            .find(|l| l.picture == Picture::Loading(id))
        {
            Some(layer) => {
                layer.picture = Picture::Texture {
                    id,
                    texture,
                    opaque,
                };
                true
            }
            None => {
                // Released or replaced while it loaded.
                self.freed.push(texture);
                false
            }
        }
    }

    /// A character sprite asked by a slot arrived.
    pub fn chara(&mut self, sprite: Sprite) -> bool {
        let id = sprite.id;
        match self
            .characters
            .iter_mut()
            .find(|c| matches!(c.sprite, Loading::Pending(p) if p == id))
        {
            Some(character) => {
                character.sprite = Loading::Ready(Box::new(sprite));
                true
            }
            None => {
                // Released or replaced while it loaded.
                self.freed.push(sprite.texture);
                false
            }
        }
    }

    /// A character sprite failed to load: the slot stays empty.
    pub fn chara_failed(&mut self, id: i32) {
        for character in &mut self.characters {
            if matches!(character.sprite, Loading::Pending(p) if p == id) {
                character.sprite = Loading::None;
            }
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

    /// A picture failed to load: the layer stays empty.
    pub fn picture_failed(&mut self, id: i32) {
        if let Some(layer) = self
            .layers
            .iter_mut()
            .find(|l| l.picture == Picture::Loading(id))
        {
            layer.picture = Picture::None;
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
        }
        // `Game.exe` 0x43F790 skips every character while this flag and this bit are set.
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
        let window = if self.window_open {
            (self.window + 1).min(WINDOW_FADE)
        } else {
            self.window.saturating_sub(1)
        };
        changed |= window != self.window;
        self.window = window;
        if self.revealed < self.line.len() {
            self.revealed = (self.revealed + GLYPHS_PER_FRAME).min(self.line.len());
            changed = true;
        }
        changed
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
        self.line_waits && self.revealed == self.line.len() && self.window == WINDOW_FADE
    }

    /// Click, tap, Enter or Space: picks the choice, shows the whole line, or goes on.
    pub fn advance(&mut self) -> bool {
        if !self.choices.is_empty() {
            self.next.answer = Some(self.selected as i32);
            self.choices.clear();
            self.message_waits = false;
            return true;
        }
        if self.revealed < self.line.len() {
            self.revealed = self.line.len();
            return true;
        }
        // The button is both the pad's A and the message input, as in Game.exe; the VM decides
        // what it ends: a line, a key wait (flag 1205), a logo.
        self.next.advance = true;
        self.next.pressed |= pad::A;
        self.line_waits = false;
        self.message_waits = false;
        false
    }

    /// A click at design coordinates: on a choice it picks it.
    pub fn click(&mut self, x: f32, y: f32) -> bool {
        if let Some(i) = self.choices.iter().position(|c| {
            let [cx, cy, w, h] = c.area;
            (cx..cx + w).contains(&x) && (cy..cy + h).contains(&y)
        }) {
            self.selected = i;
        } else if !self.choices.is_empty() {
            return false;
        }
        self.advance()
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

    pub fn compose(&self, batch: &mut QuadBatch) {
        // Backgrounds then characters, each slot at `PRI` then `PRI2`, layer by layer; at
        // most 26 entries, sorted without allocating.
        let mut items = [(i32::MAX, Item::Background(0), 0u8); 2 * (LAYERS + chara::SLOTS)];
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
        let items = &mut items[..count];
        items.sort_unstable();
        for &(_, item, _) in items.iter() {
            match item {
                Item::Background(slot) => self.draw_background(batch, &self.layers[slot]),
                Item::Character(slot) => self.characters[slot].compose(batch),
            }
        }
        if self.window > 0 {
            let alpha = (u32::from(self.window) * 255 / u32::from(WINDOW_FADE)) as u8;
            let [_, _, w, h] = TEXTBOX;
            batch.push(
                self.textbox,
                Blend::Alpha,
                Quad::rect(
                    [0.0, (DESIGN_HEIGHT - h) as f32, w as f32, h as f32],
                    [0.0, 0.0, 1.0, 1.0],
                    [255, 255, 255, alpha],
                ),
            );
            let color = [255, 255, 255, alpha];
            self.font.draw(batch, &self.name, NAME.size, color);
            let shown = &self.line[..self.revealed.min(self.line.len())];
            self.font.draw(batch, shown, TEXT.size, color);
        }
        if !self.choices.is_empty() {
            for (i, choice) in self.choices.iter().enumerate() {
                self.debug.rect(batch, choice.area, [0, 0, 0, 150]);
                let color = if i == self.selected { HIGHLIGHT } else { WHITE };
                self.font.draw(batch, &choice.glyphs, TEXT.size, color);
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
                batch.push_masked(texture, mask, quad, uv, fade);
            }
            (Picture::Color([r, g, b]), Some((mask, fade))) => {
                let quad = Quad::rect(full, self.debug.white_uv(), [r, g, b, alpha]);
                batch.push_masked(self.debug.texture, mask, quad, uv, fade);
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
            (Picture::None | Picture::Loading(_), _) => {}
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
/// Hides layer 0 while set (`Game.exe` 0x43F790 skips the layer); our name.
const SF_BG1HIDE: usize = 1270;
/// Fade types that draw through a mask of `mask.mpk`, `sh002ttlv_ps.cg` and its inverse.
const MASK_FADE: i32 = 15;
const MASK_FADE_INVERTED: i32 = 16;
