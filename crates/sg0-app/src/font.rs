//! The game's own font: `font_a.dds` then `font_b.dds` of `system.mpk`, one grid of 64 x 125
//! cells of 48 px whose index is the glyph number of SC3 strings (see `impacto_vm::charset`).
//!
//! Spacing and source rectangles are the game's (`Game.exe` 0x462F30): glyphs below
//! [`WIDTHS`]`.len()` advance by their width in that table, in 32-unit cells, the others by a
//! whole cell; each glyph is drawn from 1 unit inside its cell, `width - 2` units wide and 30
//! units (45 px) high.

use std::ops::RangeInclusive;

use impacto_vm::Text;
use impacto_vm::charset::{self, Glyph};
use impacto_vm::text::Token;

use crate::render::{Blend, Quad, QuadBatch, TEXT_OUTLINE as OUTLINE, TextureId};

/// Side of a cell, in pixels of the sheets.
pub const CELL: u32 = 48;
pub const COLUMNS: u32 = 64;
pub const GLYPHS: usize = charset::GLYPH_COUNT;
/// Width of the font texture: both sheets have it.
pub const WIDTH: u32 = CELL * COLUMNS;
/// Sheet pixels per unit of the game's 32-unit cells.
const PX: f32 = CELL as f32 / 32.0;

/// Advance widths of glyphs 0x000-0x15E in 32-unit cells: the table `Game.exe` (Steam, as
/// installed with the French patch) holds at 0x5C9B58 for `font_a`.
#[rustfmt::skip]
const WIDTHS: [u8; 351] = [
    32, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 17,
    22, 14, 20, 20, 21, 20, 20, 20, 21, 20, 25, 21, 22, 23, 19, 18,
    23, 21, 8, 17, 21, 19, 28, 22, 25, 20, 27, 21, 20, 22, 23, 24,
    32, 24, 25, 20, 18, 19, 19, 19, 20, 15, 19, 18, 8, 11, 18, 8,
    30, 18, 20, 20, 19, 13, 18, 15, 18, 20, 31, 21, 21, 17, 20, 20,
    7, 7, 9, 9, 20, 9, 9, 10, 8, 8, 12, 12, 13, 13, 12, 12,
    12, 13, 12, 12, 15, 15, 16, 16, 13, 13, 14, 14, 12, 12, 26, 26,
    12, 12, 16, 32, 32, 32, 32, 32, 24, 24, 20, 25, 25, 24, 27, 24,
    24, 26, 25, 23, 23, 25, 25, 25, 26, 26, 21, 22, 23, 26, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 20, 14, 17, 11, 18, 20,
    32, 17, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    20, 20, 20, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
    32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32, 32,
];
/// Cells the French patch fills with letters (à, ç, é...); this `Game.exe` still gives them
/// the filler width 32, so they are spaced by their ink until the patch's own table exists.
const PATCH_CELLS: RangeInclusive<u16> = 0x118..=0x138;
const FILLER: u8 = 32;
/// Ink bounds of a glyph with none.
const NO_INK: [u8; 2] = [CELL as u8, 0];

/// One decoded sheet of the font.
#[derive(Debug)]
pub struct Sheet {
    /// Alpha of each pixel, row by row.
    pub coverage: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Pixel row of the whole font where this sheet starts (`font_b` follows `font_a`, and
    /// a row of cells straddles them).
    pub first_row: u32,
    /// Ink bounds of the cells this sheet holds, whole or in part, from cell `first_cell`:
    /// columns `[left, right)` with ink, or [`NO_INK`].
    pub first_cell: u32,
    pub ink: Vec<[u8; 2]>,
}

/// Ink bounds of every cell a sheet holds, whole or in part (see [`Sheet::ink`]).
pub fn measure(coverage: &[u8], width: u32, height: u32, first_row: u32) -> (u32, Vec<[u8; 2]>) {
    let first_cell_row = first_row / CELL;
    let last_cell_row = (first_row + height).div_ceil(CELL);
    let columns = (width / CELL).min(COLUMNS);
    let cells = ((last_cell_row - first_cell_row) * COLUMNS) as usize;
    // Built once per sheet.
    let mut ink = vec![NO_INK; cells];
    for y in 0..height {
        let cell_row = (first_row + y) / CELL - first_cell_row;
        let line = &coverage[(y * width) as usize..((y + 1) * width) as usize];
        for column in 0..columns {
            let cell = &line[(column * CELL) as usize..((column + 1) * CELL) as usize];
            let Some(left) = cell.iter().position(|&a| a != 0) else {
                continue;
            };
            // INVARIANT: some byte is non-zero (found above), so rposition finds one too.
            let right = cell.iter().rposition(|&a| a != 0).unwrap_or(left) + 1;
            let bounds = &mut ink[(cell_row * COLUMNS + column) as usize];
            // Positions are below CELL (48): they fit a u8.
            bounds[0] = bounds[0].min(left as u8);
            bounds[1] = bounds[1].max(right as u8);
        }
    }
    (first_cell_row * COLUMNS, ink)
}

/// A glyph placed by [`Font::layout`]: its cell and where its cell's top left goes, in design
/// pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub glyph: u16,
    pub x: f32,
    pub y: f32,
}

/// How a block of text is laid out, in design pixels.
#[derive(Debug, Clone, Copy)]
pub struct Style {
    /// Drawn size of a cell (48 is the sheets' own size).
    pub size: f32,
    /// Extra space between lines.
    pub line_spacing: f32,
    /// Lines wrap past this width.
    pub max_width: f32,
}

/// The font once uploaded: its texture, and the ink bounds of the glyphs [`WIDTHS`] lacks.
pub struct Font {
    texture: TextureId,
    /// Size of the texture: both sheets, one under the other.
    height: u32,
    /// `[left, right)` ink columns of each glyph, or [`NO_INK`].
    ink: Box<[[u8; 2]]>,
}

impl Font {
    /// `ink` holds every glyph's bounds, merged from the sheets.
    pub fn new(texture: TextureId, height: u32, ink: Box<[[u8; 2]]>) -> Self {
        Self {
            texture,
            height,
            ink,
        }
    }

    /// Merges the bounds of a sheet into `ink` (all glyphs, [`NO_INK`] at first).
    pub fn merge_ink(ink: &mut [[u8; 2]], sheet: &Sheet) {
        for (bounds, part) in ink[sheet.first_cell as usize..].iter_mut().zip(&sheet.ink) {
            bounds[0] = bounds[0].min(part[0]);
            bounds[1] = bounds[1].max(part[1]);
        }
    }

    /// Bounds of every glyph before any sheet is merged.
    pub fn empty_ink() -> Box<[[u8; 2]]> {
        vec![NO_INK; GLYPHS].into_boxed_slice()
    }

    /// Width of a glyph in 32-unit cells: how far the pen moves, and what is drawn of it.
    fn units(&self, glyph: u16) -> f32 {
        match WIDTHS.get(usize::from(glyph)) {
            Some(&FILLER) if PATCH_CELLS.contains(&glyph) => {
                let [left, right] = self.ink.get(usize::from(glyph)).copied().unwrap_or(NO_INK);
                if left < right {
                    // Ink from the cell's edge, plus a unit on each side as the table has.
                    f32::from(right) / PX + 2.0
                } else {
                    f32::from(FILLER)
                }
            }
            Some(&width) => f32::from(width),
            None => 32.0,
        }
    }

    /// Lays out `text` from `origin` into `out` (cleared first, its capacity reused),
    /// wrapping at spaces (anywhere in Japanese) past `style.max_width`. Ruby (furigana) is
    /// left out for now. Returns the width of the widest line.
    pub fn layout(
        &self,
        text: Text<'_>,
        origin: (f32, f32),
        style: Style,
        out: &mut Vec<Placed>,
    ) -> f32 {
        out.clear();
        let scale = style.size / CELL as f32;
        let line_height = style.size + style.line_spacing;
        let (mut x, mut y) = (0.0f32, origin.1);
        let mut widest = 0.0f32;
        let mut line_start = 0;
        // Index in `out` and pen position just after the last space of the line.
        let mut wrap: Option<(usize, f32)> = None;
        let mut in_ruby = false;
        for token in text.tokens() {
            let Ok(token) = token else { break };
            match token {
                Token::Glyph(glyph) if !in_ruby => {
                    let advance = self.units(glyph) * scale * PX;
                    let space = is_space(glyph);
                    if x + advance > style.max_width && out.len() > line_start && !space {
                        // Move the end of the line, from the last space, to a new line.
                        let (from, shift) = wrap.unwrap_or((out.len(), x));
                        widest = widest.max(shift);
                        y += line_height;
                        for placed in &mut out[from..] {
                            placed.x -= shift;
                            placed.y = y;
                        }
                        x -= shift;
                        line_start = from;
                        wrap = None;
                    }
                    if space {
                        if out.len() > line_start || x > 0.0 {
                            x += advance;
                            wrap = Some((out.len(), x));
                        }
                        continue;
                    }
                    out.push(Placed { glyph, x, y });
                    x += advance;
                    if usize::from(glyph) >= WIDTHS.len() {
                        // Japanese wraps after any character.
                        wrap = Some((out.len(), x));
                    }
                }
                Token::LineBreak | Token::AltLineBreak => {
                    widest = widest.max(x);
                    x = 0.0;
                    y += line_height;
                    line_start = out.len();
                    wrap = None;
                }
                Token::RubyTextStart => in_ruby = true,
                Token::RubyTextEnd => in_ruby = false,
                _ => {}
            }
        }
        for placed in out.iter_mut() {
            placed.x += origin.0;
        }
        widest.max(x)
    }

    /// Draws `placed` at `size`, filled with `color` and outlined in black.
    pub fn draw(&self, batch: &mut QuadBatch, placed: &[Placed], size: f32, color: [u8; 4]) {
        let scale = size / CELL as f32;
        let (w, h) = (WIDTH as f32, self.height as f32);
        for p in placed {
            let units = self.units(p.glyph);
            let column = u32::from(p.glyph) % COLUMNS;
            let row = u32::from(p.glyph) / COLUMNS;
            let (cx, cy) = ((column * CELL) as f32, (row * CELL) as f32);
            // The game's source rectangle, 1 unit inside the cell, widened by the outline
            // but never into the next cell, whose glyph would show at the edge.
            let left = (PX - OUTLINE).max(0.0);
            let right = ((units - 1.0) * PX + OUTLINE).min(CELL as f32);
            let top = (PX - OUTLINE).max(0.0);
            let bottom = (31.0 * PX + OUTLINE).min(CELL as f32);
            batch.push(
                self.texture,
                Blend::Text,
                Quad {
                    dst: [
                        p.x + left * scale,
                        p.y + top * scale,
                        (right - left) * scale,
                        (bottom - top) * scale,
                    ],
                    uv: [
                        (cx + left) / w,
                        (cy + top) / h,
                        (right - left) / w,
                        (bottom - top) / h,
                    ],
                    color,
                },
            );
        }
    }
}

fn is_space(glyph: u16) -> bool {
    matches!(charset::glyph(glyph), Some(Glyph::Char(' ' | '\u{3000}')))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line break, among glyph numbers.
    const BREAK: u16 = u16::MAX;

    /// An SC3 string of these glyphs and [`BREAK`]s.
    fn sc3(glyphs: &[u16]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for &g in glyphs {
            if g == BREAK {
                bytes.push(0x00);
            } else {
                bytes.extend_from_slice(&[0x80 | (g >> 8) as u8, g as u8]);
            }
        }
        bytes.push(0xFF);
        bytes
    }

    /// The first glyph that reads as `c`.
    fn glyph_of(c: char) -> u16 {
        (0..GLYPHS as u16)
            .find(|&g| charset::glyph(g) == Some(Glyph::Char(c)))
            .unwrap()
    }

    fn font(ink: &[(u16, [u8; 2])]) -> Font {
        let mut all = vec![NO_INK; GLYPHS].into_boxed_slice();
        for &(glyph, bounds) in ink {
            all[usize::from(glyph)] = bounds;
        }
        Font::new(TextureId(0), 6016, all)
    }

    fn positions(placed: &[Placed]) -> Vec<(f32, f32)> {
        placed.iter().map(|p| (p.x, p.y)).collect()
    }

    /// Cells drawn at their own size: a unit of the game's table is 1.5 px.
    const STYLE: Style = Style {
        size: 48.0,
        line_spacing: 12.0,
        max_width: 70.0,
    };
    /// Glyphs of the prologue's first line: "L" (19 units), the apostrophe (8 units) and the
    /// space between words (17 units).
    const L: u16 = 149;
    const QUOTE: u16 = 201;
    const SPACE: u16 = 63;

    #[test]
    fn latin_text_advances_by_the_game_table_and_wraps_at_the_last_space() {
        let bytes = sc3(&[L, QUOTE, SPACE, L, QUOTE]);
        let mut out = Vec::new();
        font(&[]).layout(Text::new(&bytes), (10.0, 100.0), STYLE, &mut out);
        // "L' " ends at 66 px; the next "L" would end at 94.5, past 70: it goes below.
        assert_eq!(
            positions(&out),
            [(10.0, 100.0), (38.5, 100.0), (10.0, 160.0), (38.5, 160.0)]
        );
    }

    #[test]
    fn line_breaks_start_a_new_line_and_width_is_the_widest() {
        let bytes = sc3(&[L, BREAK, L, QUOTE]);
        let mut out = Vec::new();
        let width = font(&[]).layout(Text::new(&bytes), (0.0, 0.0), STYLE, &mut out);
        assert_eq!(positions(&out), [(0.0, 0.0), (0.0, 60.0), (28.5, 60.0)]);
        assert_eq!(width, 40.5);
    }

    #[test]
    fn japanese_takes_whole_cells_and_wraps_anywhere() {
        let bytes = sc3(&[glyph_of('あ'), glyph_of('い'), glyph_of('う')]);
        let mut out = Vec::new();
        let style = Style {
            max_width: 115.0,
            ..STYLE
        };
        font(&[]).layout(Text::new(&bytes), (0.0, 0.0), style, &mut out);
        assert_eq!(positions(&out), [(0.0, 0.0), (48.0, 0.0), (0.0, 60.0)]);
    }

    #[test]
    fn french_patch_letters_are_spaced_by_their_ink() {
        // Cell 0x11B has the filler width in Game.exe; ink up to 30 px makes 22 units.
        let bytes = sc3(&[0x11B, L]);
        let mut out = Vec::new();
        font(&[(0x11B, [2, 30])]).layout(Text::new(&bytes), (0.0, 0.0), STYLE, &mut out);
        assert_eq!(positions(&out), [(0.0, 0.0), (33.0, 0.0)]);
    }

    #[test]
    fn measure_finds_ink_bounds_per_cell_across_a_split_row() {
        // A sheet of 2 cell rows starting 24 px into row 1: rows 1 and 2 (in part) and 3.
        let (width, height) = (WIDTH, CELL * 2);
        let mut coverage = vec![0u8; (width * height) as usize];
        // Cell (row 1, column 2): ink at x 5..9 on its last line (sheet y 23).
        for x in 5..9 {
            coverage[(23 * width + 2 * CELL + x) as usize] = 255;
        }
        // Cell (row 2, column 0): ink at x 0 and 47.
        coverage[(30 * width) as usize] = 9;
        coverage[(30 * width + 47) as usize] = 9;
        let (first, ink) = measure(&coverage, width, height, CELL + 24);
        assert_eq!(first, COLUMNS);
        assert_eq!(ink.len(), 3 * COLUMNS as usize);
        assert_eq!(ink[2], [5, 9]);
        assert_eq!(ink[COLUMNS as usize], [0, 48]);
        assert_eq!(ink[1], NO_INK);
    }
}
