//! System text: the game's own routine for menu strings (`Game.exe` 0x462F30 to draw,
//! 0x4644A0 to measure). It lays glyphs out in a 1280x720 space and scales everything by
//! 1.5 to the 1920x1080 screen, with advance widths from a table of the executable rather
//! than from the glyphs' ink.

use impacto_vm::Text;
use impacto_vm::text::Token;

use crate::draw::{Alpha, DrawList, Rect, Surface};

/// A string of a loaded script: what `SystemMes(3, ..., string n)` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StrRef {
    /// The script buffer of the thread that named it.
    pub buffer: u8,
    pub index: u16,
}

/// Where strings come from: the VM's loaded scripts.
pub trait Strings {
    /// The string, or `None` if `s` names none.
    fn text(&self, s: StrRef) -> Option<Text<'_>>;
    /// The value of the expression at byte `at` of the string (colour codes).
    fn eval(&self, s: StrRef, at: usize) -> i32;
}

/// The 1280x720 layout space to the 1920x1080 screen.
const SCALE: f32 = 1.5;
/// Glyph rows of `font_a` end here; later rows are in `font_b` (`Game.exe` 0x54A4BC).
const FONT_A_HEIGHT: f32 = 4080.0;
/// At most this many glyphs, as the game's default limit (0x462F44).
const MAX_GLYPHS: u32 = 255;
/// The widest a string is drawn when no width is given (0x462F5F); wider strings are
/// squeezed.
const DEFAULT_MAX_WIDTH: u32 = 0x500;

/// Advance widths of glyphs below 0x15F, in 1/32 of the font size: [`EXE_WIDTHS`] with the
/// French patch's [`FRENCH_WIDTHS`] applied.
const GLYPH_WIDTHS: [u8; 351] = patched(EXE_WIDTHS, &FRENCH_WIDTHS);

/// Widths the French patch gives the accented letters it draws into free cells of the font
/// (project `sg0-fr-patch`, `dll/src/widths.rs`). `Game.exe` leaves 32 there, a full cell; the
/// patch's DLL rewrites the table in memory at startup, so the patched game spaces them so.
/// Without the patch those cells are empty and never used.
const FRENCH_WIDTHS: [(u16, u8); 30] = [
    (0x118, 18),
    (0x119, 18),
    (0x11A, 19),
    (0x11B, 20),
    (0x11C, 20),
    (0x11D, 10),
    (0x11E, 10),
    (0x11F, 20),
    (0x120, 18),
    (0x121, 18),
    (0x122, 33),
    (0x123, 25),
    (0x124, 25),
    (0x125, 22),
    (0x126, 19),
    (0x127, 19),
    (0x128, 19),
    (0x129, 19),
    (0x12A, 10),
    (0x12B, 10),
    (0x12C, 25),
    (0x12D, 23),
    (0x12E, 23),
    (0x12F, 23),
    (0x133, 34),
    (0x134, 16),
    (0x135, 15),
    (0x136, 18),
    (0x137, 21),
    (0x138, 6),
];

const fn patched(mut table: [u8; 351], patch: &[(u16, u8)]) -> [u8; 351] {
    let mut i = 0;
    while i < patch.len() {
        table[patch[i].0 as usize] = patch[i].1;
        i += 1;
    }
    table
}

/// The game's table (`Game.exe` 0x5C9B58, for `font_a`).
const EXE_WIDTHS: [u8; 351] = [
    32, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 22, 14, 20, 20, 21, 20, 20, 20, 21, 20, 25, 21, 22, 23, 19, 18,
    23, 21, 8, 17, 21, 19, 28, 22, 25, 20, 27, 21, 20, 22, 23, 24, 32, 24, 25, 20, 18, 19, 19, 19,
    20, 15, 19, 18, 8, 11, 18, 8, 30, 18, 20, 20, 19, 13, 18, 15, 18, 20, 31, 21, 21, 17, 20, 20,
    7, 7, 9, 9, 20, 9, 9, 10, 8, 8, 12, 12, 13, 13, 12, 12, 12, 13, 12, 12, 15, 15, 16, 16, 13, 13,
    14, 14, 12, 12, 26, 26, 12, 12, 16, 32, 32, 32, 32, 32, 24, 24, 20, 25, 25, 24, 27, 24, 24, 26,
    25, 23, 23, 25, 25, 25, 26, 26, 21, 22, 23, 26, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    20, 14, 17, 11, 18, 20, 32, 17, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 20, 20, 20, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
];

/// Text colours chosen by a colour code: the colour, and the one used when drawing a shadow
/// (a string drawn in black) (`Game.exe` 0x5CB3E0).
const COLORS: [[u32; 2]; 70] = [
    [0xFFFFFF, 0x000000],
    [0x5080FF, 0x000000],
    [0xFF7080, 0x000000],
    [0xFFA0F8, 0x000000],
    [0x46FF80, 0x000000],
    [0x90FFFF, 0x000000],
    [0xFFFF70, 0x000000],
    [0x80FFC0, 0x000000],
    [0xFFB080, 0x000000],
    [0xB080FF, 0x000000],
    [0x000000, 0x808080],
    [0x000000, 0x5080FF],
    [0x000000, 0xFF7080],
    [0x000000, 0xFFA0F8],
    [0x000000, 0x268840],
    [0x000000, 0x409999],
    [0x000000, 0x888830],
    [0x000000, 0x80FFC0],
    [0x000000, 0xFFB080],
    [0x000000, 0xB080FF],
    [0xD0D0D0, 0x000000],
    [0xD0D0FF, 0x000000],
    [0xFFD0D0, 0x000000],
    [0xFFD0FF, 0x000000],
    [0xD0FFD0, 0x000000],
    [0xD0FFFF, 0x000000],
    [0xFFFFD0, 0x000000],
    [0xE8FFD0, 0x000000],
    [0xFFE8D0, 0x000000],
    [0xD0E8FF, 0x000000],
    [0xFFFFFF, 0x808080],
    [0xFFFFFF, 0x5080FF],
    [0xFFFFFF, 0xFF7080],
    [0xFFFFFF, 0xFFA0F8],
    [0xFFFFFF, 0x46FF80],
    [0xFFFFFF, 0x90FFFF],
    [0xFFFFFF, 0xFFFF70],
    [0xFFFFFF, 0x80FFC0],
    [0xFFFFFF, 0xFFB080],
    [0xFFFFFF, 0xB080FF],
    [0xFFEEEE, 0x000000],
    [0xFFCCCC, 0x000000],
    [0xFFAAAA, 0x000000],
    [0xFF9999, 0x000000],
    [0xFF8888, 0x000000],
    [0xFFFF00, 0x000000],
    [0xFEF000, 0x000000],
    [0xFF7777, 0x000000],
    [0xFF6666, 0x000000],
    [0xFF5555, 0x000000],
    [0xFF4444, 0x000000],
    [0xFF3333, 0x000000],
    [0xFF2222, 0x000000],
    [0xFF0000, 0x000000],
    [0xDD0000, 0x000000],
    [0xBB0000, 0x000000],
    [0xB00000, 0x000000],
    [0xAA0000, 0x000000],
    [0x950000, 0x000000],
    [0x808080, 0x000000],
    [0xAAAAAA, 0x000000],
    [0xFF3D00, 0x000000],
    [0xFF9010, 0x000000],
    [0x000000, 0x000000],
    [0x000000, 0x000000],
    [0x000000, 0x000000],
    [0x000000, 0x000000],
    [0xF80B0B, 0x000000],
    [0xF8910B, 0x000000],
    [0x33F12A, 0x000000],
];

/// The width of a glyph in 1/32 of the font size, as the game's text routines take it
/// (`Game.exe` 0x4644FE): from the table below 0x15F, a full cell up to 0x1EBF, then the
/// width of glyph 1. Its advance at `size` is `width * size >> 5`.
pub fn glyph_width(glyph: u16) -> u32 {
    let table = |g: usize| u32::from(GLYPH_WIDTHS[g]);
    match glyph {
        0..0x15F => table(usize::from(glyph)),
        // Full-width glyphs.
        0x15F..0x1EC0 => 32,
        _ => table(1),
    }
}

/// A glyph's table width and its advance at `size`.
fn metrics(glyph: u16, size: u32) -> (u32, u32) {
    let w = glyph_width(glyph);
    (w, (w * size) >> 5)
}

/// `Game.exe` 0x4644A0: the width of `text` at `size`, in the 1280x720 space.
///
/// Deviation: the game loops forever on a control code other than a colour; here it is
/// skipped. Menu strings have none.
pub fn width(text: Text<'_>, size: u32) -> u32 {
    let mut width = 0;
    let mut glyphs = 0;
    for token in text.tokens() {
        if glyphs > MAX_GLYPHS {
            break;
        }
        match token {
            Ok(Token::Glyph(g)) => {
                width += metrics(g, size).1;
                glyphs += 1;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    width
}

/// One string to draw with [`draw`]: position and size in the 1280x720 space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextRun {
    pub x: i32,
    pub y: i32,
    /// Wider strings are squeezed to fit; 0 for the default (1280).
    pub max_width: u32,
    /// 0xRRGGBB. Black draws a shadow: colour codes then pick their shadow colour.
    pub color: u32,
    pub size: u32,
    pub alpha: Alpha,
}

/// `Game.exe` 0x462F30: draws string `s` as glyph sprites of `font_a` (or `font_b` for the
/// last rows). Two passes over the string instead of the game's 4 KB of stack arrays.
pub fn draw(out: &mut DrawList, strings: &impl Strings, s: StrRef, run: TextRun) {
    let Some(text) = strings.text(s) else {
        return;
    };
    let max_width = if run.max_width == 0 {
        DEFAULT_MAX_WIDTH
    } else {
        run.max_width
    };
    // Pass 1: how many glyphs, and the width that decides the squeeze. A line break
    // restarts the width (the game's behaviour, though it draws on one line).
    let (mut total, mut count) = (0, 0);
    for token in text.tokens() {
        if count > MAX_GLYPHS {
            break;
        }
        match token {
            Ok(Token::Glyph(g)) => {
                total += metrics(g, run.size).1;
                count += 1;
            }
            Ok(Token::LineBreak) => total = 0,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let squeeze = total > max_width;
    // Pass 2: the glyphs.
    let shadow = run.color == 0;
    let mut color = run.color;
    let mut x = run.x;
    let mut drawn = 0;
    let top = run.y as f32 * SCALE;
    let bottom = (run.y + run.size as i32) as f32 * SCALE;
    for token in text.tokens() {
        if drawn == count {
            break;
        }
        match token {
            Ok(Token::Glyph(g)) => {
                let (w, mut advance) = metrics(g, run.size);
                if squeeze {
                    advance = advance * max_width / total;
                }
                let (col, row) = (u32::from(g & 63), u32::from(g >> 6));
                let mut src = Rect::new(
                    (col * 32 + 1) as f32 * SCALE,
                    (row * 32 + 1) as f32 * SCALE,
                    (w as f32 - 2.0) * SCALE,
                    45.0,
                );
                let mut surface = Surface::FONT_A;
                if src.y > FONT_A_HEIGHT {
                    src.y -= FONT_A_HEIGHT;
                    surface = Surface::FONT_B;
                }
                // INVARIANT: advances are at most a font size, far below i32::MAX.
                let right = x + advance as i32;
                let dst = Rect::new(
                    x as f32 * SCALE,
                    top,
                    (right - x) as f32 * SCALE,
                    bottom - top,
                );
                out.stretched(surface, src, dst, color, run.alpha);
                x = right;
                drawn += 1;
            }
            Ok(Token::Color(at)) => {
                let code = strings.eval(s, at);
                if let Some(pair) = usize::try_from(code).ok().and_then(|i| COLORS.get(i)) {
                    color = pair[usize::from(shadow)];
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Strings given as glyph lists, each ended by 0xFF.
    pub struct Glyphs(pub Vec<Vec<u8>>);

    impl Glyphs {
        pub fn of(strings: &[&[u16]]) -> Self {
            Self(
                strings
                    .iter()
                    .map(|glyphs| {
                        let mut bytes: Vec<u8> = glyphs
                            .iter()
                            .flat_map(|g| [0x80 | (g >> 8) as u8, *g as u8])
                            .collect();
                        bytes.push(0xFF);
                        bytes
                    })
                    .collect(),
            )
        }
    }

    impl Strings for Glyphs {
        fn text(&self, s: StrRef) -> Option<Text<'_>> {
            self.0.get(usize::from(s.index)).map(|b| Text::new(b))
        }
        fn eval(&self, _: StrRef, _: usize) -> i32 {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Glyphs;
    use super::*;
    use crate::draw::DrawCmd;

    const A: u16 = 0x64; // width 17 in the table
    const W: u16 = 0xA0; // width 32: the table's widest Latin glyph
    const KANJI: u16 = 0x200;

    #[test]
    fn width_follows_the_table_and_full_width_glyphs() {
        let s = Glyphs::of(&[&[A, W, KANJI]]);
        let text = s
            .text(StrRef {
                buffer: 0,
                index: 0,
            })
            .unwrap();
        assert_eq!(width(text, 28), ((17 * 28) >> 5) + ((32 * 28) >> 5) + 28);
    }

    #[test]
    fn french_letters_take_the_patch_widths() {
        assert_eq!(glyph_width(0x11F), 20);
        assert_eq!(
            glyph_width(0x130),
            20,
            "a cell the patch leaves to the game"
        );
    }

    #[test]
    fn glyphs_are_placed_in_the_scaled_layout_space() {
        let s = Glyphs::of(&[&[A, KANJI]]);
        let mut out = DrawList::with_capacity(4);
        let run = TextRun {
            x: 100,
            y: 200,
            max_width: 0,
            color: 0xFF_FFFF,
            size: 28,
            alpha: 256,
        };
        draw(
            &mut out,
            &s,
            StrRef {
                buffer: 0,
                index: 0,
            },
            run,
        );
        let rects: Vec<(Rect, Rect)> = out
            .cmds()
            .iter()
            .map(|c| match *c {
                DrawCmd::Sprite { src, dst, .. } => (src, dst),
                _ => unreachable!(),
            })
            .collect();
        let a_advance = ((17 * 28) >> 5) as f32;
        assert_eq!(rects[0].0, Rect::new(1729.5, 49.5, 22.5, 45.0));
        assert_eq!(rects[0].1, Rect::new(150.0, 300.0, a_advance * 1.5, 42.0));
        assert_eq!(rects[1].1.x, (100.0 + a_advance) * 1.5);
        assert_eq!(rects[1].1.w, 28.0 * 1.5);
    }

    #[test]
    fn wide_strings_are_squeezed_to_their_width() {
        let s = Glyphs::of(&[&[KANJI; 4]]);
        let mut out = DrawList::with_capacity(4);
        let run = TextRun {
            x: 0,
            y: 0,
            max_width: 56,
            color: 0,
            size: 28,
            alpha: 256,
        };
        draw(
            &mut out,
            &s,
            StrRef {
                buffer: 0,
                index: 0,
            },
            run,
        );
        let right = match out.cmds()[3] {
            DrawCmd::Sprite { dst, .. } => dst.x + dst.w,
            _ => unreachable!(),
        };
        assert_eq!(right, 56.0 * 1.5);
    }
}
