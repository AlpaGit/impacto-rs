//! What the game shows, built from the VM's events and memory, and drawn as quads.
//!
//! Layout comes from the game itself: the ADV text mode is the table `SetMesModeFormat(0,
//! label 96)` of `_system.scx` gives, in 1280x720 units (scaled here to 1920x1080).

use impacto_vm::{Input, MoviePosition, Text, Vm, VmEvent, pad, vars};

use crate::assets::{Archive, FileId, Loader, Request};
use crate::font::{Font, Placed, Style};
use crate::layout::{DESIGN_HEIGHT, DESIGN_WIDTH};
use crate::render::{Blend, Quad, QuadBatch, TextureId};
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
const WHITE: [u8; 4] = [255; 4];
const HIGHLIGHT: [u8; 4] = [255, 230, 120, 255];

/// A background layer.
#[derive(Default)]
struct Layer {
    picture: Picture,
    /// What the scripts set this frame: `SF_BG1DISP`, `SW_BG1ALPHA` (of 256), `SW_BG1PRI`.
    shown: bool,
    alpha: i32,
    priority: i32,
}

#[derive(Default, PartialEq)]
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
    pub fn new(loader: L, font: Font, debug: text::Font, textbox: TextureId) -> Self {
        Self {
            loader,
            font,
            debug,
            textbox,
            layers: Default::default(),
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
            // Characters, pictures, sound, saves and interface screens come later.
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
        for (slot, layer) in self.layers.iter_mut().enumerate() {
            let base = slot * vars::BG_STRUCT;
            let shown = vm.flag(SF_BG1DISP + slot).unwrap_or(false);
            let alpha = vm
                .global(vars::SW_BG1NO + SW_BG1ALPHA_OFFSET + base)
                .unwrap_or(0);
            let priority = vm
                .global(vars::SW_BG1NO + SW_BG1PRI_OFFSET + base)
                .unwrap_or(0);
            if (shown, alpha, priority) != (layer.shown, layer.alpha, layer.priority) {
                (layer.shown, layer.alpha, layer.priority) = (shown, alpha, priority);
                changed = true;
            }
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
        if self.line_waits || self.message_waits {
            self.next.advance = true;
            self.line_waits = false;
            self.message_waits = false;
        } else {
            // Nothing to read: the button may skip what plays (logos, title).
            self.next.pressed |= pad::A;
        }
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
        let full = [0.0, 0.0, DESIGN_WIDTH as f32, DESIGN_HEIGHT as f32];
        // Background layers by priority, then slot; at most 8, sorted without allocating.
        let mut order: [usize; LAYERS] = std::array::from_fn(|i| i);
        order.sort_by_key(|&i| (self.layers[i].priority, i));
        for &i in &order {
            let layer = &self.layers[i];
            if !layer.shown || layer.alpha <= 0 {
                continue;
            }
            // Out of 256.
            let alpha = (layer.alpha.min(256) * 255 / 256) as u8;
            match layer.picture {
                Picture::Texture {
                    texture, opaque, ..
                } => {
                    let blend = if opaque && alpha == 255 {
                        Blend::Opaque
                    } else {
                        Blend::Alpha
                    };
                    batch.push(
                        texture,
                        blend,
                        Quad {
                            dst: full,
                            uv: [0.0, 0.0, 1.0, 1.0],
                            color: [255, 255, 255, alpha],
                        },
                    );
                }
                Picture::Color([r, g, b]) => self.debug.rect(batch, full, [r, g, b, alpha]),
                Picture::None | Picture::Loading(_) => {}
            }
        }
        if self.window > 0 {
            let alpha = (u32::from(self.window) * 255 / u32::from(WINDOW_FADE)) as u8;
            let [_, _, w, h] = TEXTBOX;
            batch.push(
                self.textbox,
                Blend::Alpha,
                Quad {
                    dst: [0.0, (DESIGN_HEIGHT - h) as f32, w as f32, h as f32],
                    uv: [0.0, 0.0, 1.0, 1.0],
                    color: [255, 255, 255, alpha],
                },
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
}

/// Words of a background layer's record (impacto's `scriptvars.lua`, common to SG0's
/// engine): `SW_BG1PRI` and `SW_BG1ALPHA` follow `SW_BG1NO` (4507).
const SW_BG1PRI_OFFSET: usize = 1;
const SW_BG1ALPHA_OFFSET: usize = 6;
/// Flag of layer 0's visibility, `SF_BG1DISP`.
const SF_BG1DISP: usize = 2400;
