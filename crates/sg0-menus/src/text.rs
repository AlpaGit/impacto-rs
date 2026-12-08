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
    /// The bytes of the string from its start (it ends at its 0xFF), or `None` if `s`
    /// names none.
    fn bytes(&self, s: StrRef) -> Option<&[u8]>;
    /// The value of the expression at byte `at` of the string (colour codes).
    fn eval(&self, s: StrRef, at: usize) -> i32;
    /// Entry `index` of text table `table`, as `SetTextTable(table, label)` set it: the
    /// string numbered the label's first word plus `index`, in that script (`Game.exe`
    /// 0x47DB00 sets, 0x4645A0 reads).
    fn table(&self, table: usize, index: u16) -> Option<StrRef>;
}

/// String `s` as SC3 text.
pub fn text_of(strings: &impl Strings, s: StrRef) -> Option<Text<'_>> {
    strings.bytes(s).map(Text::new)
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

/// Glyph widths of the phone's font (`Game.exe` 0x5CB250), in 1/32 of the size.
const PHONE_WIDTHS: [u8; 351] = [
    32, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
];

/// The game's two text fonts: the main one (`font_a`, `font_b`, the routines' font 0x4C)
/// and the phone's (`font2_a`, `font2_b`, font 0x4E), whose glyphs are centred in cells of
/// mostly one width. The routines take the phone's widths for any font but 0x4C
/// (`Game.exe` 0x462FC3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Font {
    #[default]
    Main,
    Phone,
}

impl Font {
    fn widths(self) -> &'static [u8; 351] {
        match self {
            Font::Main => &GLYPH_WIDTHS,
            Font::Phone => &PHONE_WIDTHS,
        }
    }

    fn sheets(self) -> (Surface, Surface) {
        match self {
            Font::Main => (Surface::FONT_A, Surface::FONT_B),
            Font::Phone => (Surface::FONT2_A, Surface::FONT2_B),
        }
    }
}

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
    glyph_width_in(Font::Main, glyph)
}

/// [`glyph_width`] in `font`.
pub fn glyph_width_in(font: Font, glyph: u16) -> u32 {
    let table = |g: usize| u32::from(font.widths()[g]);
    match glyph {
        0..0x15F => table(usize::from(glyph)),
        // Full-width glyphs.
        0x15F..0x1EC0 => 32,
        _ => table(1),
    }
}

/// Colour `index` of the game's text colour table (its colour, not its shadow); white for
/// an index past the table, which the game would read out of bounds.
pub(crate) fn color(index: u8) -> u32 {
    COLORS.get(usize::from(index)).map_or(0xFF_FFFF, |c| c[0])
}

/// A glyph's table width and its advance at `size`.
fn metrics(font: Font, glyph: u16, size: u32) -> (u32, u32) {
    let w = glyph_width_in(font, glyph);
    (w, (w * size) >> 5)
}

/// `Game.exe` 0x4644A0: the width of `text` at `size`, in the 1280x720 space.
///
/// Deviation: the game loops forever on a control code other than a colour; here it is
/// skipped. Menu strings have none.
pub fn width(text: Text<'_>, size: u32) -> u32 {
    width_in(Font::Main, text, size)
}

/// `Game.exe` 0x4643A0: [`width`] in the phone's font, as the phone centres its buttons.
pub fn phone_width(text: Text<'_>, size: u32) -> u32 {
    width_in(Font::Phone, text, size)
}

fn width_in(font: Font, text: Text<'_>, size: u32) -> u32 {
    let mut width = 0;
    let mut glyphs = 0;
    for token in text.tokens() {
        if glyphs > MAX_GLYPHS {
            break;
        }
        match token {
            Ok(Token::Glyph(g)) => {
                width += metrics(font, g, size).1;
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
    pub font: Font,
}

/// `Game.exe` 0x462F30: draws string `s` as glyph sprites of `font_a` (or `font_b` for the
/// last rows). Two passes over the string instead of the game's 4 KB of stack arrays.
pub fn draw(out: &mut DrawList, strings: &impl Strings, s: StrRef, run: TextRun) {
    draw_from(out, strings, s, 0, run);
}

/// [`draw`] from byte `skip` of the string, as the game passes a string's address plus an
/// offset (the TIPS list skips the first two glyphs of its number label).
pub fn draw_from(out: &mut DrawList, strings: &impl Strings, s: StrRef, skip: usize, run: TextRun) {
    if let Some(text) = strings.bytes(s).and_then(|b| b.get(skip..)).map(Text::new) {
        draw_evaluated(out, text, run, |at| strings.eval(s, at));
    }
}

/// [`draw`] of a string the game builds, such as one [`number_text`] wrote: it has no colour
/// codes, which would keep the colour here.
pub fn draw_text(out: &mut DrawList, text: Text<'_>, run: TextRun) {
    draw_evaluated(out, text, run, |_| -1);
}

/// [`draw`], with `eval` giving the value of the colour code expression at a byte offset.
fn draw_evaluated(out: &mut DrawList, text: Text<'_>, run: TextRun, eval: impl Fn(usize) -> i32) {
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
                total += metrics(run.font, g, run.size).1;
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
                let (w, mut advance) = metrics(run.font, g, run.size);
                if squeeze {
                    advance = advance * max_width / total;
                }
                // INVARIANT: advances are at most a font size, far below i32::MAX.
                let right = x + advance as i32;
                glyph(
                    out,
                    run.font,
                    g,
                    w,
                    ([x, right], [top, bottom]),
                    color,
                    run.alpha,
                );
                x = right;
                drawn += 1;
            }
            Ok(Token::Color(at)) => {
                let code = eval(at);
                if let Some(pair) = usize::try_from(code).ok().and_then(|i| COLORS.get(i)) {
                    color = pair[usize::from(shadow)];
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
}

/// One glyph cell of the font onto columns `x` (layout space) and rows `y` (screen
/// pixels), as the game's routines cut it: one unit inside the cell, `width - 2` wide.
fn glyph(
    out: &mut DrawList,
    font: Font,
    g: u16,
    width: u32,
    (x, y): ([i32; 2], [f32; 2]),
    color: u32,
    alpha: Alpha,
) {
    let (col, row) = (u32::from(g & 63), u32::from(g >> 6));
    let mut src = Rect::new(
        (col * 32 + 1) as f32 * SCALE,
        (row * 32 + 1) as f32 * SCALE,
        (width as f32 - 2.0) * SCALE,
        45.0,
    );
    let (first, second) = font.sheets();
    let mut surface = first;
    if src.y > FONT_A_HEIGHT {
        src.y -= FONT_A_HEIGHT;
        surface = second;
    }
    let dst = Rect::new(
        x[0] as f32 * SCALE,
        y[0],
        (x[1] - x[0]) as f32 * SCALE,
        y[1] - y[0],
    );
    out.stretched(surface, src, dst, color, alpha);
}

/// `Game.exe` 0x460C40: glyph codes drawn one after the other, without squeeze or colour
/// codes, at `size` from `(x, y)` in the layout space. Returns where the run ends.
pub fn draw_glyphs(
    out: &mut DrawList,
    glyphs: &[u16],
    [x, y]: [i32; 2],
    size: u32,
    color: u32,
    alpha: Alpha,
) -> i32 {
    let rows = [y as f32 * SCALE, (y + size as i32) as f32 * SCALE];
    let mut x = x;
    for &g in glyphs {
        let (w, advance) = metrics(Font::Main, g, size);
        // INVARIANT: an advance is at most a font size.
        let right = x + advance as i32;
        glyph(out, Font::Main, g, w, ([x, right], rows), color, alpha);
        x = right;
    }
    x
}

/// A string wrapped at word boundaries, as the phone draws its texts (`Game.exe` 0x461220).
/// Positions and sizes in the 1280x720 space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wrap {
    pub x: i32,
    pub y: i32,
    /// Line width; 0 for the default (1280).
    pub max_width: u32,
    /// Lines skipped before the first drawn, and how many lines are drawn after them
    /// (`Game.exe` 0x461220 counts again from 0 once past the skipped ones).
    pub first_line: u32,
    pub end_line: u32,
    /// 0xRRGGBB; black draws a shadow (colour codes pick their shadow colour).
    pub color: u32,
    /// Font size, also the line height.
    pub size: u32,
    pub alpha: Alpha,
    pub font: Font,
}

/// Glyphs that count as letters for wrapping besides 1 to 0x3E and 0x4A (`Game.exe`
/// 0x5CB108).
const WORD_GLYPHS: [u16; 10] = [71, 92, 68, 66, 69, 70, 202, 203, 216, 217];

/// A glyph that belongs to a word, which a line break does not split (`Game.exe`
/// 0x461220, 0x45D840). Deliberate improvement: the font's accented letters (é ü ë ö at
/// 0x10A, 0x10E, 0x10F) and the French patch's (0x118 to 0x12F, then ö, é, Œ, « », ä, ÿ
/// at 0x131 to 0x137) count too; the game does not count them and breaks French words at
/// them ("théâ" then "tre"). The same set as sg0-app's message layout.
fn is_letter(g: u16) -> bool {
    matches!(
        g,
        1..=0x3E | 0x4A | 0x10A | 0x10E | 0x10F | 0x118..=0x12F | 0x131..=0x137
    ) || WORD_GLYPHS.contains(&g)
}
/// The space glyph, dropped at the start of a line.
const SPACE: u16 = 0x3F;
/// The game's buffers for one string.
const MAX_WRAPPED: usize = 512;

/// One element of a string being wrapped.
#[derive(Debug, Clone, Copy)]
enum Piece {
    Glyph(u16),
    Break,
    Color(u32),
}

/// `Game.exe` 0x461220: draws `s` wrapped at `run.max_width`, breaking a line before the
/// word that overflows it unless that word starts the line. The game decodes as it goes and
/// steps back to the word's start; here the string is decoded once into a buffer of the
/// game's size, then laid out over it the same way.
///
/// The lines skipped first wrap at any glyph, as the game's first pass does. A word longer
/// than a line steps back to its own start each time, as in the game, which leaves empty
/// lines up to `end_line`.
pub fn draw_wrapped(out: &mut DrawList, strings: &impl Strings, s: StrRef, run: Wrap) {
    let mut pieces = [Piece::Break; MAX_WRAPPED];
    let n = decode(strings, s, run.color == 0, &mut pieces);
    let pieces = &pieces[..n];
    wrap_pieces(out, pieces, run);
}

/// Decodes `s` into `pieces`, colour codes resolved (their shadow colour when `shadow`);
/// returns how many.
fn decode(
    strings: &impl Strings,
    s: StrRef,
    shadow: bool,
    pieces: &mut [Piece; MAX_WRAPPED],
) -> usize {
    let Some(text) = text_of(strings, s) else {
        return 0;
    };
    let mut n = 0;
    for token in text.tokens() {
        let piece = match token {
            Ok(Token::Glyph(g)) => Piece::Glyph(g),
            Ok(Token::LineBreak) => Piece::Break,
            Ok(Token::Color(at)) => {
                let code = strings.eval(s, at);
                match usize::try_from(code).ok().and_then(|i| COLORS.get(i)) {
                    Some(pair) => Piece::Color(pair[usize::from(shadow)]),
                    None => continue,
                }
            }
            Ok(_) => continue,
            Err(_) => break,
        };
        if n == MAX_WRAPPED {
            break;
        }
        pieces[n] = piece;
        n += 1;
    }
    n
}

/// `Game.exe` 0x461220's layout over decoded `pieces`.
fn wrap_pieces(out: &mut DrawList, pieces: &[Piece], run: Wrap) {
    let max_width = if run.max_width == 0 {
        DEFAULT_MAX_WIDTH
    } else {
        run.max_width
    };
    let width = |g: u16| {
        let table = match g {
            0..0x15F => u32::from(run.font.widths()[usize::from(g)]),
            0x15F..0x1EC0 => 32,
            // The game takes the main font's second width here, whatever the font.
            _ => u32::from(GLYPH_WIDTHS[1]),
        };
        (table, (table * run.size) >> 5)
    };
    // The lines skipped, wrapped at any glyph.
    let (mut i, mut line, mut acc) = (0, 0, 0);
    while line < run.first_line {
        let Some(piece) = pieces.get(i) else { return };
        match *piece {
            Piece::Glyph(g) => {
                acc += width(g).1;
                if acc > max_width {
                    line += 1;
                    acc = 0;
                } else {
                    i += 1;
                }
            }
            Piece::Break => {
                line += 1;
                acc = 0;
                i += 1;
            }
            Piece::Color(_) => i += 1,
        }
    }
    let (mut line, mut acc, mut pen) = (0, 0, run.x);
    let mut color = run.color;
    // The current word's first piece, where it started and the draws before it, while in
    // one: a word that moves down takes its glyphs drawn so far with it, as the game lays a
    // whole text out before drawing it (`Game.exe` 0x461220 resets its glyph count).
    let mut word: Option<(usize, u32, usize)> = None;
    while i < pieces.len() && line < run.end_line {
        match pieces[i] {
            Piece::Glyph(g) => {
                if acc == 0 && g == SPACE {
                    i += 1;
                    continue;
                }
                let letter = is_letter(g);
                if !letter {
                    word = None;
                } else if word.is_none() {
                    word = Some((i, acc, out.cmds().len()));
                }
                let (table, advance) = width(g);
                acc += advance;
                if acc > max_width {
                    if let Some((start, x, drawn)) = word
                        && x != 0
                    {
                        i = start;
                        out.truncate_cmds(drawn);
                    }
                    line += 1;
                    acc = 0;
                    pen = run.x;
                    continue;
                }
                let top = ((line * run.size) as i32 + run.y) as f32 * SCALE;
                let bottom = (((line + 1) * run.size) as i32 + run.y) as f32 * SCALE;
                // INVARIANT: advances are at most a font size.
                let right = pen + advance as i32;
                glyph(
                    out,
                    run.font,
                    g,
                    table,
                    ([pen, right], [top, bottom]),
                    color,
                    run.alpha,
                );
                pen = right;
                i += 1;
            }
            Piece::Break => {
                line += 1;
                acc = 0;
                pen = run.x;
                word = None;
                i += 1;
            }
            Piece::Color(c) => {
                color = c;
                word = None;
                i += 1;
            }
        }
    }
}

/// `Game.exe` 0x45D840: how many lines `s` takes in the phone's font at `size`, wrapped at
/// `max_width` as [`draw_wrapped`] does (RINE measures its messages so). Glyphs from 0x1EC0
/// advance by the main font's second width unscaled, as in the game. A word wider than a
/// line makes the game step back to its start for ever; here it is cut where it overflows.
pub fn wrapped_lines(strings: &impl Strings, s: StrRef, max_width: u32, size: u32) -> u32 {
    let mut pieces = [Piece::Break; MAX_WRAPPED];
    let n = decode(strings, s, false, &mut pieces);
    let max_width = if max_width == 0 {
        DEFAULT_MAX_WIDTH
    } else {
        max_width
    };
    let (mut lines, mut x, mut overflowed) = (1, 0, false);
    let mut word: Option<(usize, u32)> = None;
    let mut last_rewind = None;
    let mut i = 0;
    while i < n {
        match pieces[i] {
            Piece::Glyph(g) => {
                if x == 0 && g == SPACE {
                    i += 1;
                    continue;
                }
                let letter = is_letter(g);
                if !letter {
                    word = None;
                } else if word.is_none() {
                    word = Some((i, x));
                }
                x += match g {
                    0..0x15F => (u32::from(PHONE_WIDTHS[usize::from(g)]) * size) >> 5,
                    0x15F..0x1EC0 => size,
                    _ => u32::from(GLYPH_WIDTHS[1]),
                };
                if x > max_width {
                    match word {
                        Some((start, wx)) if wx != 0 && last_rewind != Some(start) => {
                            last_rewind = Some(start);
                            i = start;
                        }
                        // The word fills a line on its own: it breaks here.
                        Some((start, _)) => word = Some((start, 0)),
                        None => {}
                    }
                    lines += 1;
                    x = 0;
                    overflowed = true;
                    continue;
                }
                i += 1;
            }
            Piece::Break => {
                lines += 1;
                x = 0;
                overflowed = false;
                word = None;
                i += 1;
            }
            Piece::Color(_) => {
                word = None;
                i += 1;
            }
        }
    }
    if x == 0 && overflowed {
        lines - 1
    } else {
        lines
    }
}

/// `Game.exe` 0x48B6B0: `n` in decimal, right-aligned with spaces in `width` characters, or
/// cut to its first `width` characters. Writes into `out` and returns the text.
pub fn padded(n: i64, width: usize, out: &mut [u8; 20]) -> &[u8] {
    let mut digits = [0u8; 20];
    let mut len = 0;
    let negative = n < 0;
    let mut v = n.unsigned_abs();
    loop {
        // INVARIANT: v % 10 < 10.
        digits[len] = b'0' + (v % 10) as u8;
        len += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    if negative {
        digits[len] = b'-';
        len += 1;
    }
    digits[..len].reverse();
    let width = width.min(out.len());
    if len < width {
        let pad = width - len;
        out[..pad].fill(b' ');
        out[pad..width].copy_from_slice(&digits[..len]);
    } else {
        out[..width].copy_from_slice(&digits[..width]);
    }
    &out[..width]
}

/// `Game.exe` 0x4648D0: `n` as full-width digit glyphs, `digits` long (0: as long as the
/// number), padded with glyph `0` when `zeros`, else with the empty glyph 0.
pub fn number_glyphs(n: i64, digits: usize, zeros: bool, out: &mut [u16; 10]) -> &[u16] {
    let mut text = [0u8; 20];
    let text = padded(n, 10, &mut text);
    let start = if digits == 0 {
        text.iter().take_while(|&&c| c == b' ').count()
    } else {
        10 - digits.min(10)
    };
    let len = text.len() - start;
    for (g, &c) in out.iter_mut().zip(&text[start..]) {
        *g = if c == b' ' {
            if zeros { 0x80 } else { 0 }
        } else {
            u16::from(c) + 0x50
        };
    }
    &out[..len]
}

/// `Game.exe` 0x4648D0 as the game writes it: [`number_glyphs`] as a string (two bytes per
/// glyph, then 0xFF), for [`draw_text`] and [`width`].
pub fn number_text(n: i64, digits: usize, zeros: bool, out: &mut [u8; 21]) -> Text<'_> {
    let mut glyphs = [0; 10];
    let glyphs = number_glyphs(n, digits, zeros, &mut glyphs);
    for (pair, &g) in out.chunks_exact_mut(2).zip(glyphs) {
        pair.copy_from_slice(&(g | 0x8000).to_be_bytes());
    }
    out[glyphs.len() * 2] = 0xFF;
    Text::new(&out[..=glyphs.len() * 2])
}

/// The characters the ASCII routines know, in the order of the font's first cells
/// (`Game.exe` 0x5CB158). Byte 0xDF is how the game spells the degree sign.
const ASCII: &[u8] =
    b"_0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz /:-;!?'.@#%~*&`()\xDF^>+";

/// `Game.exe` 0x45D5C0: the width of an ASCII string, half the size per character; 0 when
/// it has more than `max` characters.
pub fn ascii_width(text: &[u8], max: usize, size: u32) -> i32 {
    if text.len() > max {
        return 0;
    }
    // INVARIANT: the strings drawn are a few characters long.
    (text.len() as u32 * (size >> 1)) as i32
}

/// `Game.exe` 0x463B20: an ASCII string in the font's first cells, half the size apart.
/// `_` is drawn as a lowered `-`; unknown characters as cell 0.
pub fn draw_ascii(
    out: &mut DrawList,
    text: &[u8],
    [x, y]: [i32; 2],
    size: u32,
    color: u32,
    alpha: Alpha,
) {
    let alpha = alpha.min(0xFF);
    let mut x = x;
    for &c in text {
        let (cell, lower) = match ASCII.iter().position(|&a| a == c) {
            Some(0) => (0x42, (size * 15) >> 5),
            Some(i) if i < 0x55 => (i as u32, 0),
            _ => (0, 0),
        };
        let width = u32::from(GLYPH_WIDTHS[cell as usize]);
        let (sx, row) = if cell < 0x40 {
            (cell * 32, 0)
        } else {
            ((cell - 0x40) * 32, 32)
        };
        let src = Rect::new(
            sx as f32 * SCALE,
            (row + 1) as f32 * SCALE,
            width as f32 * SCALE,
            45.0,
        );
        let top = y + lower as i32;
        let dst = Rect::new(
            x as f32 * SCALE,
            top as f32 * SCALE,
            ((width * size) >> 5) as f32 * SCALE,
            size as f32 * SCALE,
        );
        out.stretched(Surface::FONT_A, src, dst, color, alpha);
        x += (size >> 1) as i32;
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
        fn bytes(&self, s: StrRef) -> Option<&[u8]> {
            self.0.get(usize::from(s.index)).map(Vec::as_slice)
        }
        fn eval(&self, _: StrRef, _: usize) -> i32 {
            0
        }
        fn table(&self, table: usize, index: u16) -> Option<StrRef> {
            // Table n starts at string 10 * n.
            Some(StrRef {
                buffer: 0,
                index: table as u16 * 10 + index,
            })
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
        let text = text_of(
            &s,
            StrRef {
                buffer: 0,
                index: 0,
            },
        )
        .unwrap();
        assert_eq!(width(text, 28), ((17 * 28) >> 5) + ((32 * 28) >> 5) + 28);
    }

    #[test]
    fn accented_letters_keep_their_word_whole() {
        // "ab aÉb", the line ending inside the second word's É: the whole word goes down.
        let (a, b, e) = (0x0B, 0x0C, 0x126);
        let w = |g| glyph_width_in(Font::Phone, g);
        let s = Glyphs::of(&[&[a, b, SPACE, a, e, b]]);
        let mut out = DrawList::with_capacity(8);
        let run = Wrap {
            x: 0,
            y: 0,
            max_width: w(a) + w(b) + w(SPACE) + w(a) + w(e),
            first_line: 0,
            end_line: 100,
            color: 0xFF_FFFF,
            size: 32,
            alpha: 256,
            font: Font::Phone,
        };
        let at = StrRef {
            buffer: 0,
            index: 0,
        };
        draw_wrapped(&mut out, &s, at, run);
        let starts: Vec<[f32; 2]> = out
            .cmds()
            .iter()
            .filter_map(|c| match c {
                DrawCmd::Sprite { dst, .. } => Some([dst.x, dst.y]),
                _ => None,
            })
            .collect();
        assert_eq!(
            starts[3],
            [0.0, 48.0],
            "the second word starts the next line"
        );
        assert_eq!(wrapped_lines(&s, at, run.max_width, 32), 2);
    }

    #[test]
    fn wrapping_moves_the_overflowing_word_down_whole() {
        // "ab ab" in the phone's font at size 32, where advances are the table's widths; the
        // line fits "ab " exactly.
        let (a, b) = (0x0B, 0x0C);
        let w = |g| glyph_width_in(Font::Phone, g);
        let s = Glyphs::of(&[&[a, b, SPACE, a, b]]);
        let mut out = DrawList::with_capacity(8);
        let run = Wrap {
            x: 0,
            y: 0,
            max_width: w(a) + w(b) + w(SPACE),
            first_line: 0,
            end_line: 100,
            color: 0xFF_FFFF,
            size: 32,
            alpha: 256,
            font: Font::Phone,
        };
        let at = StrRef {
            buffer: 0,
            index: 0,
        };
        draw_wrapped(&mut out, &s, at, run);
        let placed: Vec<[f32; 2]> = out
            .cmds()
            .iter()
            .filter_map(|c| match c {
                DrawCmd::Sprite { dst, .. } => Some([dst.x, dst.y]),
                _ => None,
            })
            .collect();
        // The space ends the first line; "ab" starts the second at x 0.
        let px = |units: u32| units as f32 * SCALE;
        let second = px(w(a));
        assert_eq!(
            placed,
            [
                [0.0, 0.0],
                [second, 0.0],
                [px(w(a) + w(b)), 0.0],
                [0.0, 48.0],
                [second, 48.0]
            ]
        );
    }

    #[test]
    fn numbers_pad_and_cut_like_the_game() {
        let mut buf = [0; 20];
        assert_eq!(padded(7, 2, &mut buf), b" 7");
        assert_eq!(padded(1234, 2, &mut buf), b"12");
        let mut glyphs = [0; 10];
        assert_eq!(number_glyphs(7, 2, true, &mut glyphs), [0x80, 0x87]);
        assert_eq!(number_glyphs(42, 0, true, &mut glyphs), [0x84, 0x82]);
    }

    #[test]
    fn ascii_is_monospaced_and_underscore_is_a_lowered_dash() {
        let mut out = DrawList::with_capacity(4);
        draw_ascii(&mut out, b"1_", [10, 20], 20, 0xFF_FFFF, 256);
        let dst: Vec<Rect> = out
            .cmds()
            .iter()
            .map(|c| match *c {
                DrawCmd::Sprite { dst, .. } => dst,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(dst[0].x, 15.0);
        assert_eq!(dst[1].x, 30.0);
        assert_eq!(dst[1].y, (20.0 + 9.0) * 1.5);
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
            font: Font::Main,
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
            font: Font::Main,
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
