//! The message window of the ADV mode (page 0), as `Game.exe` draws it: the window of
//! `meswin.dds` opened through its mask (0x45FAF0), the speaker's name centred between two
//! brackets, the line's glyphs fading in one after another (0x469120), and the wait icon
//! turning after the last glyph.
//!
//! Places are the game's 1280x720 units (ADV format of `_system.scx`, label 96), scaled to
//! the 1920x1080 design by [`UNIT`].

use impacto_vm::{Text, Vm, vars};
use sg0_menus::Surface;

use crate::assets::Request;
use crate::font::{Font, Placed, Style};
use crate::menu::Surfaces;
use crate::render::{Blend, Fade, Quad, QuadBatch, TextureId};

/// 1280x720 units to design pixels.
const UNIT: f32 = 1.5;
/// The window's sheet, `meswin.dds` (`_system.scx` loads it into slot 74).
const MESWIN: Surface = Surface(74);

/// ADV format: the line from (129, 520), 32-unit glyphs, lines 8 units apart, 1070 wide.
pub const TEXT_ORIGIN: (f32, f32) = (129.0 * UNIT, 520.0 * UNIT);
pub const TEXT: Style = Style {
    size: 32.0 * UNIT,
    line_spacing: 8.0 * UNIT,
    max_width: 1070.0 * UNIT,
};
/// The name, format mode 3: centred on 880 * 128 >> 8 + 200 = 640 units, top at 678, in
/// 20-unit glyphs (`Game.exe` 0x466810).
const NAME_CENTER: (f32, f32) = (640.0 * UNIT, 678.0 * UNIT);
const NAME: Style = Style {
    size: 20.0 * UNIT,
    line_spacing: 0.0,
    max_width: f32::INFINITY,
};
/// Colour 0x3E of the game's table, which names take (`Game.exe` 0x4676D2), with a black
/// outline.
const NAME_COLOR: [u8; 3] = [0xFF, 0x90, 0x10];

/// The window: `meswin.dds` at (0, 882), shown through its own mask at (0, 1212), on the
/// screen at (0, 756), 1920 x 324 pixels; its level runs to 0x110 over a range of 16
/// (`Game.exe` 0x45FAF0 calls 0x44C0B0 with source, size, mask, then destination).
const WINDOW_DST: [f32; 4] = [0.0, 756.0, 1920.0, 324.0];
const WINDOW_SRC: (f32, f32) = (0.0, 882.0);
const WINDOW_MASK: (f32, f32) = (0.0, 1212.0);
const WINDOW_LEVEL: i32 = 0x110;
const WINDOW_RANGE: i32 = 16;
/// The window's opacity moves by 8 of 256 a frame towards open or closed (`Game.exe`
/// 0x48AB80): 32 frames.
const WINDOW_STEP: u16 = 8;
const WINDOW_OPEN: u16 = 256;
/// The name's brackets, 165 x 33 pixels of the sheet, at y 676 units: the left one ends
/// 528 units plus its width left of the name's half width (plus 8), the right one starts 644
/// units right of it.
const BRACKET_LEFT_SRC: [f32; 4] = [1.5, 817.5, 165.0, 33.0];
const BRACKET_RIGHT_SRC: [f32; 4] = [169.5, 817.5, 165.0, 33.0];
const BRACKET_LEFT_X: i32 = 528;
const BRACKET_RIGHT_X: i32 = 644;
const BRACKET_Y: f32 = 676.0 * UNIT;

/// The wait icon: 20 frames of 48 x 48 pixels, 10 a row 54 pixels apart from (1932, 1434),
/// one more every 3 frames; another set 6 and 522 pixels up-left when flags 2699 and 800 are
/// set. Drawn 8 units after the line's last glyph, on its line, 2 pixels up-left.
const ICON_FRAMES: u8 = 20;
const ICON_TICKS: u8 = 3;
const ICON_SRC: (f32, f32) = (1932.0, 1434.0);
const ICON_PITCH: f32 = 54.0;
const ICON_SIZE: f32 = 48.0;
const ICON_ALT_FLAGS: [usize; 2] = [2699, 800];
const ICON_ALT_OFFSET: (f32, f32) = (-6.0, -522.0);

/// Reveal: a glyph's turn comes every 0x600 units of progress, which grows by the text speed
/// each frame (0x300 by default: a glyph every 2 frames, 0x1000 shows all at once); its
/// opacity then grows by 16 a frame (`Game.exe` 0x466F90, 0x469120, 0x480F2B).
const GLYPH_TIME: u32 = 0x600;
const INSTANT_SPEED: u32 = 0x1000;
/// The speed the game uses while a voice plays, with the option that syncs text to voices.
const VOICE_SPEED: u32 = 0x300;
const FADE_STEP: u8 = 16;

pub struct Dialogue {
    line: Vec<Placed>,
    /// Opacity of each glyph of `line`, of 255.
    alphas: Vec<u8>,
    name: Vec<Placed>,
    /// Width of the name in whole units, which places the brackets.
    name_units: i32,
    progress: u32,
    /// The player asked for the whole line: every glyph fades in together.
    show_all: bool,
    /// The line has a voice (the text speed may follow it).
    voiced: bool,
    /// The VM waits for the player to read the line.
    pub waits: bool,
    /// Window opacity, 0 to 256.
    window: u16,
    icon_frame: u8,
    icon_tick: u8,
    /// Flags 2699 and 800 are up: the icon's other set.
    icon_alt: bool,
    /// 0 while the scripts hide the interface (flag 1244), 256 otherwise (`Game.exe`
    /// 0x48ABA4).
    ui: u16,
}

impl Default for Dialogue {
    fn default() -> Self {
        Self {
            // Sized once for the longest lines.
            line: Vec::with_capacity(256),
            alphas: Vec::with_capacity(256),
            name: Vec::with_capacity(32),
            name_units: 0,
            progress: 0,
            show_all: false,
            voiced: false,
            waits: false,
            window: 0,
            icon_frame: 0,
            icon_tick: 0,
            icon_alt: false,
            ui: 256,
        }
    }
}

impl Dialogue {
    /// A new line: `name` (if any) and `body`.
    pub fn line(&mut self, font: &Font, name: Option<Text<'_>>, body: Text<'_>, voiced: bool) {
        font.layout(body, TEXT_ORIGIN, TEXT, &mut self.line);
        self.alphas.clear();
        self.alphas.resize(self.line.len(), 0);
        self.name.clear();
        self.name_units = 0;
        if let Some(name) = name {
            let width = font.layout(name, (0.0, NAME_CENTER.1), NAME, &mut self.name);
            for glyph in &mut self.name {
                glyph.x += NAME_CENTER.0 - width / 2.0;
            }
            // The layout's width is whole units already.
            self.name_units = (width / UNIT).round() as i32;
        }
        self.progress = 0;
        self.show_all = false;
        self.voiced = voiced;
        self.waits = true;
    }

    /// A system message: shown whole at once.
    pub fn message(&mut self, font: &Font, text: Text<'_>) {
        font.layout(text, TEXT_ORIGIN, TEXT, &mut self.line);
        self.alphas.clear();
        self.alphas.resize(self.line.len(), 255);
        self.name.clear();
        self.name_units = 0;
    }

    /// The window closed: its line goes.
    pub fn clear(&mut self) {
        self.line.clear();
        self.alphas.clear();
        self.name.clear();
        self.waits = false;
    }

    fn revealed(&self) -> bool {
        self.alphas.iter().all(|&a| a == 255)
    }

    /// One frame of the game. Returns whether the window changed.
    pub fn frame(&mut self, vm: &Vm) -> bool {
        let mut changed = false;
        // `Game.exe` steps it from the open flag the scripts set.
        let open = vm.flag(vars::SF_MESWINDOW0OPENFL).unwrap_or(false);
        let window = if open {
            (self.window + WINDOW_STEP).min(WINDOW_OPEN)
        } else {
            self.window.saturating_sub(WINDOW_STEP)
        };
        changed |= window != self.window;
        self.window = window;
        // The line stays while the window fades out, then goes.
        if window == 0 && !open && !self.line.is_empty() {
            self.clear();
        }
        let ui = if vm.flag(vars::SF_UIHIDDEN).unwrap_or(false) {
            0
        } else {
            256
        };
        let icon_alt = ICON_ALT_FLAGS.iter().all(|&f| vm.flag(f).unwrap_or(false));
        changed |= (ui, icon_alt) != (self.ui, self.icon_alt);
        (self.ui, self.icon_alt) = (ui, icon_alt);

        if !self.revealed() {
            let config = vm.config();
            let speed = if self.voiced && config.0[impacto_vm::save::config::OPTIONS] == 1 {
                VOICE_SPEED
            } else {
                u32::from(u16::from_le_bytes([config.0[0], config.0[1]]))
            };
            self.reveal(speed);
            changed = true;
        }

        // `Game.exe` turns the icon while flag 1251 is up: the line is whole and waits.
        if self.icon_shown() {
            self.icon_tick += 1;
            if self.icon_tick >= ICON_TICKS {
                self.icon_tick = 0;
                self.icon_frame = (self.icon_frame + 1) % ICON_FRAMES;
                changed = true;
            }
        } else {
            (self.icon_frame, self.icon_tick) = (0, 0);
        }
        changed
    }

    /// One frame of the line's reveal at text `speed`.
    fn reveal(&mut self, speed: u32) {
        self.progress = if speed >= INSTANT_SPEED {
            u32::MAX
        } else {
            self.progress.saturating_add(speed)
        };
        for (placed, alpha) in self.line.iter().zip(&mut self.alphas) {
            let turn = self.show_all || self.progress >= u32::from(placed.rank) * GLYPH_TIME;
            if turn && *alpha < 255 {
                *alpha = if *alpha >= 255 - FADE_STEP {
                    255
                } else {
                    *alpha + FADE_STEP
                };
            }
        }
    }

    fn icon_shown(&self) -> bool {
        self.waits && !self.line.is_empty() && self.revealed()
    }

    /// The whole line is on screen, the window open, and the VM waits for the player.
    #[cfg(not(any(target_os = "android", target_arch = "wasm32")))]
    pub fn ready(&self) -> bool {
        self.waits && self.revealed() && self.window == WINDOW_OPEN
    }

    /// A click while the line fades in shows it whole (its glyphs fade in together);
    /// returns whether it did.
    pub fn show_all(&mut self) -> bool {
        if self.revealed() || self.show_all {
            return false;
        }
        self.show_all = true;
        true
    }

    /// The window is (partly) shown: [`Self::draw`] needs its sheet.
    pub fn visible(&self) -> bool {
        self.window > 0 && self.ui > 0
    }

    /// Draws the window from `sheet` (`meswin.dds`, once loaded), the name and the line.
    pub fn draw(&self, batch: &mut QuadBatch, font: &Font, sheet: Option<(TextureId, u32, u32)>) {
        let opacity = (u32::from(self.window) * u32::from(self.ui)) >> 8;
        if opacity == 0 {
            return;
        }
        if let Some((texture, w, h)) = sheet {
            let (w, h) = (w as f32, h as f32);
            let [_, _, width, height] = WINDOW_DST;
            let uv = |(sx, sy): (f32, f32)| [sx / w, sy / h, width / w, height / h];
            let quad = Quad::rect(WINDOW_DST, uv(WINDOW_SRC), [255; 4]);
            let level = (opacity as i32 * WINDOW_LEVEL) >> 8;
            let fade = Fade::new(level, WINDOW_RANGE, false);
            batch.push_masked(texture, Blend::Masked(texture), quad, uv(WINDOW_MASK), fade);
            let alpha = opacity_u8(opacity);
            if !self.name.is_empty() {
                let half = (self.name_units + 16) / 2;
                let sprite = |src: [f32; 4], x_units: i32| {
                    let [sx, sy, sw, sh] = src;
                    Quad::rect(
                        [x_units as f32 * UNIT, BRACKET_Y, sw, sh],
                        [sx / w, sy / h, sw / w, sh / h],
                        [255, 255, 255, alpha],
                    )
                };
                batch.push(
                    texture,
                    Blend::Alpha,
                    sprite(BRACKET_LEFT_SRC, BRACKET_LEFT_X - half),
                );
                batch.push(
                    texture,
                    Blend::Alpha,
                    sprite(BRACKET_RIGHT_SRC, BRACKET_RIGHT_X + half),
                );
            }
            if self.icon_shown()
                && let Some((end_x, line_y)) = font.end_of(&self.line, TEXT.size)
            {
                let (ox, oy) = if self.icon_alt {
                    ICON_ALT_OFFSET
                } else {
                    (0.0, 0.0)
                };
                let frame = f32::from(self.icon_frame % 10);
                let row = f32::from(self.icon_frame / 10);
                let (sx, sy) = (
                    ICON_SRC.0 + frame * ICON_PITCH + ox,
                    ICON_SRC.1 + row * ICON_PITCH + oy,
                );
                let quad = Quad::rect(
                    [end_x + 8.0 * UNIT - 2.0, line_y - 2.0, ICON_SIZE, ICON_SIZE],
                    [sx / w, sy / h, ICON_SIZE / w, ICON_SIZE / h],
                    [255, 255, 255, alpha],
                );
                batch.push(texture, Blend::Alpha, quad);
            }
        }
        let alpha = opacity_u8(opacity);
        let [r, g, b] = NAME_COLOR;
        font.draw(batch, &self.name, NAME.size, [r, g, b, alpha], None);
        font.draw(
            batch,
            &self.line,
            TEXT.size,
            [255, 255, 255, alpha],
            Some(&self.alphas),
        );
    }
}

/// An opacity of the game (0 to 256, divided by 255 and clamped when drawn) as one of 255.
fn opacity_u8(opacity: u32) -> u8 {
    opacity.min(255) as u8
}

/// The sheet of the window, loading it on first use.
pub fn sheet(
    surfaces: &mut Surfaces,
    blocks: bool,
    request: &mut impl FnMut(Request),
) -> Option<(TextureId, u32, u32)> {
    surfaces.get(MESWIN, blocks, request)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(glyphs: u16) -> Dialogue {
        Dialogue {
            line: (0..glyphs)
                .map(|rank| Placed {
                    glyph: 0,
                    x: 0.0,
                    y: 0.0,
                    rank,
                })
                .collect(),
            alphas: vec![0; usize::from(glyphs)],
            ..Dialogue::default()
        }
    }

    fn frames(dialogue: &mut Dialogue, speed: u32, count: usize) {
        for _ in 0..count {
            dialogue.reveal(speed);
        }
    }

    #[test]
    fn glyphs_start_two_frames_apart_at_the_default_speed() {
        let mut dialogue = line(3);
        frames(&mut dialogue, 0x300, 4);
        assert_eq!(dialogue.alphas, [64, 48, 16]);
        frames(&mut dialogue, 0x300, 12);
        assert_eq!(dialogue.alphas[0], 255);
        assert!(!dialogue.revealed());
    }

    #[test]
    fn show_all_fades_every_glyph_together() {
        let mut dialogue = line(3);
        frames(&mut dialogue, 0x300, 2);
        assert!(dialogue.show_all());
        frames(&mut dialogue, 0x300, 1);
        assert_eq!(dialogue.alphas, [48, 32, 16]);
        frames(&mut dialogue, 0x300, 15);
        assert!(dialogue.revealed());
    }

    #[test]
    fn instant_speed_starts_every_glyph_at_once() {
        let mut dialogue = line(3);
        frames(&mut dialogue, INSTANT_SPEED, 1);
        assert_eq!(dialogue.alphas, [16, 16, 16]);
    }
}
