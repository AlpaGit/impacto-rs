//! The game's own font: `font_a.dds` then `font_b.dds` of `system.mpk`, one grid of 64 x 125
//! cells of 48 px whose index is the glyph number of SC3 strings (see `impacto_vm::charset`).
//!
//! Spacing and drawing are the game's. A glyph advances by `width * size >> 5` units of the
//! 1280x720 screen, its width from `Game.exe`'s table (with the French patch's widths, see
//! [`Font::units`]). It is drawn from 1 unit inside its cell, `width - 2` units wide and 30
//! units high, stretched over its advance and the text size (0x467223, 0x469340); its
//! outline is the glyph again in the outline colour, 1 unit up-left and 1 unit down-right,
//! under every fill of the text.

use std::ops::RangeInclusive;

use impacto_vm::Text;
use impacto_vm::charset::{self, Glyph};
use impacto_vm::text::Token;

use crate::render::{Blend, Quad, QuadBatch, TextureId};

/// Side of a cell, in pixels of the sheets.
pub const CELL: u32 = 48;
pub const COLUMNS: u32 = 64;
pub const GLYPHS: usize = charset::GLYPH_COUNT;
/// Width of the font texture: both sheets have it.
pub const WIDTH: u32 = CELL * COLUMNS;
/// Sheet pixels per unit of the game's 32-unit cells, and design pixels per unit of its
/// 1280x720 screen.
const PX: f32 = CELL as f32 / 32.0;
/// Glyphs from here on are full width: Japanese, which wraps anywhere.
const FULL_WIDTH: u16 = 0x15F;
/// Cells the French patch fills with letters (à, ç, é...). Without it they hold the game's
/// placeholder, ink over the whole cell, and keep `Game.exe`'s own width 32.
const PATCH_CELLS: RangeInclusive<u16> = 0x118..=0x138;
const PLACEHOLDER_INK: [u8; 2] = [0, CELL as u8];
const PLACEHOLDER_WIDTH: u32 = 32;
/// Ink bounds of a glyph with none.
const NO_INK: [u8; 2] = [CELL as u8, 0];
/// The outline colour of the game's default text colour (entry 0 of 0x5CB3E0).
const OUTLINE: [u8; 3] = [0, 0, 0];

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
    /// Rank of the glyph in its text, spaces included: the game reveals glyphs in this order.
    pub rank: u16,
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

/// The font once uploaded: its texture, and the ink bounds that tell the French patch's
/// letters from the game's placeholders.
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

    /// The GPU coverage texture holding both font sheets.
    pub fn texture(&self) -> TextureId {
        self.texture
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

    /// Width of a glyph in 32-unit cells: `Game.exe`'s table with the widths the French
    /// patch's DLL writes into it at startup (`sg0_menus::text::glyph_width`), except in the
    /// patch's cells while they still hold the unpatched font's placeholder.
    fn units(&self, glyph: u16) -> u32 {
        let placeholder = PATCH_CELLS.contains(&glyph)
            && self.ink.get(usize::from(glyph)) == Some(&PLACEHOLDER_INK);
        if placeholder {
            PLACEHOLDER_WIDTH
        } else {
            sg0_menus::text::glyph_width(glyph)
        }
    }

    /// How far a glyph moves the pen at `size` design pixels: `width * size >> 5` units of
    /// the 1280x720 screen, as the game truncates them.
    fn advance(&self, glyph: u16, size: f32) -> f32 {
        // Text sizes are whole units (32 for lines, 20 for names).
        let size_units = (size / PX).round() as u32;
        ((self.units(glyph) * size_units) >> 5) as f32 * PX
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
        let line_height = style.size + style.line_spacing;
        let (mut x, mut y) = (0.0f32, origin.1);
        let mut widest = 0.0f32;
        let mut line_start = 0;
        // Index in `out` and pen position just after the last space of the line.
        let mut wrap: Option<(usize, f32)> = None;
        let mut in_ruby = false;
        let mut rank = 0u16;
        for token in text.tokens() {
            let Ok(token) = token else { break };
            match token {
                Token::Glyph(glyph) if !in_ruby => {
                    let advance = self.advance(glyph, style.size);
                    let this = rank;
                    rank = rank.saturating_add(1);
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
                    out.push(Placed {
                        glyph,
                        x,
                        y,
                        rank: this,
                    });
                    x += advance;
                    if glyph >= FULL_WIDTH {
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

    /// Draws `placed` at `size`, filled with `color` and outlined in black: every outline
    /// first, then every fill, as `Game.exe` 0x469340 does. With `alphas`, each glyph's
    /// opacity is also scaled by its own (of 255).
    pub fn draw(
        &self,
        batch: &mut QuadBatch,
        placed: &[Placed],
        size: f32,
        color: [u8; 4],
        alphas: Option<&[u8]>,
    ) {
        let [r, g, b, alpha] = color;
        let alpha_of = |i: usize| match alphas.and_then(|a| a.get(i)) {
            // Rounded product of two opacities of 255.
            Some(&a) => ((u16::from(a) * u16::from(alpha) + 127) / 255) as u8,
            None => alpha,
        };
        let [or, og, ob] = OUTLINE;
        for offset in [-PX, PX] {
            for (i, p) in placed.iter().enumerate() {
                let a = alpha_of(i);
                if a != 0 {
                    self.glyph(batch, p, size, offset, [or, og, ob, a]);
                }
            }
        }
        for (i, p) in placed.iter().enumerate() {
            let a = alpha_of(i);
            if a != 0 {
                self.glyph(batch, p, size, 0.0, [r, g, b, a]);
            }
        }
    }

    /// Where the pen stands after `placed`'s last glyph at `size`: its x, and its line's y.
    pub fn end_of(&self, placed: &[Placed], size: f32) -> Option<(f32, f32)> {
        placed
            .last()
            .map(|p| (p.x + self.advance(p.glyph, size), p.y))
    }

    fn glyph(&self, batch: &mut QuadBatch, p: &Placed, size: f32, offset: f32, color: [u8; 4]) {
        let (w, h) = (WIDTH as f32, self.height as f32);
        let column = u32::from(p.glyph) % COLUMNS;
        let row = u32::from(p.glyph) / COLUMNS;
        let (cx, cy) = ((column * CELL) as f32, (row * CELL) as f32);
        // Inside the cell with a margin of 1.5 px: filtering never reaches the next cell.
        let src_width = self.units(p.glyph).saturating_sub(2) as f32 * PX;
        let src_height = 30.0 * PX;
        batch.push(
            self.texture,
            Blend::Text,
            Quad::rect(
                [
                    p.x + offset,
                    p.y + offset,
                    self.advance(p.glyph, size),
                    size,
                ],
                [(cx + PX) / w, (cy + PX) / h, src_width / w, src_height / h],
                color,
            ),
        );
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
    fn french_patch_letters_take_the_patch_widths_and_placeholders_a_whole_cell() {
        // Cell 0x11B is "é" in the patched font: the patch's DLL gives it 20 units; the
        // unpatched font's placeholder there fills the cell and keeps the game's 32.
        let bytes = sc3(&[0x11B, L]);
        let mut out = Vec::new();
        let style = Style {
            max_width: 1000.0,
            ..STYLE
        };
        font(&[(0x11B, [3, 27])]).layout(Text::new(&bytes), (0.0, 0.0), style, &mut out);
        assert_eq!(positions(&out), [(0.0, 0.0), (30.0, 0.0)]);
        font(&[(0x11B, PLACEHOLDER_INK)]).layout(Text::new(&bytes), (0.0, 0.0), style, &mut out);
        assert_eq!(positions(&out), [(0.0, 0.0), (48.0, 0.0)]);
    }

    #[test]
    fn small_text_advances_by_whole_units_as_the_game_truncates() {
        // "L" is 19 units: at 20 units, 19 * 20 >> 5 = 11 units, 16.5 px.
        let bytes = sc3(&[L, L]);
        let mut out = Vec::new();
        let style = Style {
            size: 30.0,
            ..STYLE
        };
        font(&[]).layout(Text::new(&bytes), (0.0, 0.0), style, &mut out);
        assert_eq!(positions(&out), [(0.0, 0.0), (16.5, 0.0)]);
    }

    #[test]
    fn glyphs_draw_outline_copies_before_fills_from_inside_their_cells() {
        let bytes = sc3(&[L]);
        let mut placed = Vec::new();
        let font = font(&[]);
        font.layout(Text::new(&bytes), (100.0, 200.0), STYLE, &mut placed);
        let mut batch = QuadBatch::with_capacity(3);
        font.draw(&mut batch, &placed, 48.0, [255; 4], None);
        let quads = batch.quads();
        let origins: Vec<[f32; 2]> = quads.iter().map(|q| q.origin).collect();
        assert_eq!(origins, [[98.5, 198.5], [101.5, 201.5], [100.0, 200.0]]);
        let colors: Vec<[u8; 4]> = quads.iter().map(|q| q.color).collect();
        assert_eq!(colors, [[0, 0, 0, 255], [0, 0, 0, 255], [255; 4]]);
        // 19 units wide, 32 high on screen, from 17 x 30 units of the cell (glyph 149 is in
        // column 21, row 2).
        assert_eq!(quads[2].x_axis, [28.5, 0.0]);
        assert_eq!(quads[2].y_axis, [0.0, 48.0]);
        let uv = quads[2].uv;
        let (w, h) = (WIDTH as f32, 6016.0);
        assert_eq!(
            uv,
            [
                (21.0 * 48.0 + 1.5) / w,
                (2.0 * 48.0 + 1.5) / h,
                25.5 / w,
                45.0 / h
            ]
        );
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
