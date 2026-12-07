//! A built-in 8x8 bitmap font (public domain IBM PC glyphs from `font8x8`), for messages
//! shown before the game's own fonts are loaded, such as "game data not found".
//!
//! The atlas is white on transparent black, which premultiplied alpha leaves unchanged. It
//! also holds one white cell, so plain rectangles share the font's texture and draw
//! in the same batch as the text.

use font8x8::legacy::{BASIC_LEGACY, LATIN_LEGACY};

use crate::render::{Blend, Quad, QuadBatch, TextureId};

const CELL: u32 = 8;
const COLUMNS: u32 = 16;
/// Cells 0..96 are U+0020..U+007F, cells 96..192 are U+00A0..U+00FF.
const ROWS: u32 = 12;
pub const ATLAS_WIDTH: u32 = COLUMNS * CELL;
pub const ATLAS_HEIGHT: u32 = ROWS * CELL;
/// U+007F (DELETE) has no glyph; its cell is filled white for rectangles.
const WHITE_CELL: u32 = 0x7F - 0x20;
const REPLACEMENT_CELL: u32 = b'?' as u32 - 0x20;

/// The atlas as RGBA8: white glyphs on transparent, to be tinted by the quad colour.
pub fn atlas_rgba() -> Vec<u8> {
    // Built once at startup, uploaded to the GPU, then dropped.
    let mut rgba = vec![0u8; (ATLAS_WIDTH * ATLAS_HEIGHT * 4) as usize];
    let glyphs = BASIC_LEGACY[0x20..0x80].iter().chain(LATIN_LEGACY.iter());
    for (cell, glyph) in (0u32..).zip(glyphs) {
        let (cx, cy) = ((cell % COLUMNS) * CELL, (cell / COLUMNS) * CELL);
        for (y, row) in (0u32..).zip(glyph) {
            for x in 0..CELL {
                // Bit 0 is the leftmost pixel.
                let lit = cell == WHITE_CELL || row & (1 << x) != 0;
                if lit {
                    let i = (((cy + y) * ATLAS_WIDTH + cx + x) * 4) as usize;
                    rgba[i..i + 4].copy_from_slice(&[255; 4]);
                }
            }
        }
    }
    rgba
}

fn cell_of(c: char) -> u32 {
    match u32::from(c) {
        code @ 0x20..=0x7E => code - 0x20,
        code @ 0xA0..=0xFF => code - 0xA0 + 96,
        _ => REPLACEMENT_CELL,
    }
}

fn cell_uv(cell: u32) -> [f32; 4] {
    let (w, h) = (ATLAS_WIDTH as f32, ATLAS_HEIGHT as f32);
    let (x, y) = ((cell % COLUMNS) * CELL, (cell / COLUMNS) * CELL);
    // Half a texel inside the cell edges, so that linear sampling never bleeds a neighbour in
    // and the white cell stays uniformly white when stretched.
    let pad = if cell == WHITE_CELL { 0.5 } else { 0.0 };
    [
        (x as f32 + pad) / w,
        (y as f32 + pad) / h,
        (CELL as f32 - 2.0 * pad) / w,
        (CELL as f32 - 2.0 * pad) / h,
    ]
}

/// The font texture once uploaded.
#[derive(Clone, Copy)]
pub struct Font {
    pub texture: TextureId,
}

impl Font {
    /// A solid rectangle in design pixels.
    pub fn rect(&self, batch: &mut QuadBatch, dst: [f32; 4], color: [u8; 4]) {
        batch.push(
            self.texture,
            Blend::Alpha,
            Quad {
                dst,
                uv: cell_uv(WHITE_CELL),
                color,
            },
        );
    }

    /// Draws `text` from (`x`, `y`) with glyphs of `scale` x 8 design pixels, wrapped on
    /// spaces to `columns` characters per line. Returns the y below the last line.
    pub fn text(
        &self,
        batch: &mut QuadBatch,
        (x, y): (f32, f32),
        scale: f32,
        columns: usize,
        color: [u8; 4],
        text: &str,
    ) -> f32 {
        let size = CELL as f32 * scale;
        let line_height = size * 1.5;
        let mut top = y;
        for line in wrap(text, columns) {
            for (column, c) in (0u16..).zip(line.chars()) {
                if c != ' ' {
                    let dst = [x + f32::from(column) * size, top, size, size];
                    batch.push(
                        self.texture,
                        Blend::Alpha,
                        Quad {
                            dst,
                            uv: cell_uv(cell_of(c)),
                            color,
                        },
                    );
                }
            }
            top += line_height;
        }
        top
    }
}

/// Splits `text` into lines of at most `columns` characters: at each `\n`, else at the last
/// space that fits, else in the middle of a word too long for a line.
fn wrap(text: &str, columns: usize) -> impl Iterator<Item = &str> {
    let columns = columns.max(1);
    text.split('\n').flat_map(move |paragraph| {
        let mut rest = paragraph;
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            // Byte offset of the first character past the limit, if the line is too long.
            let Some((limit, _)) = rest.char_indices().nth(columns) else {
                done = true;
                return Some(rest);
            };
            let (line, next) = if rest[limit..].starts_with(' ') {
                (&rest[..limit], &rest[limit + 1..])
            } else {
                match rest[..limit].rfind(' ') {
                    Some(space) => (&rest[..space], &rest[space + 1..]),
                    None => (&rest[..limit], &rest[limit..]),
                }
            };
            rest = next;
            Some(line)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str, columns: usize) -> Vec<&str> {
        wrap(text, columns).collect()
    }

    #[test]
    fn wraps_at_the_last_space_that_fits() {
        assert_eq!(
            lines("copy the USRDIR folder", 10),
            ["copy the", "USRDIR", "folder"]
        );
        assert_eq!(lines("exactly 10", 10), ["exactly 10"]);
    }

    #[test]
    fn keeps_explicit_line_breaks_and_empty_lines() {
        assert_eq!(lines("a\n\nb", 10), ["a", "", "b"]);
    }

    #[test]
    fn cuts_a_word_longer_than_a_line() {
        assert_eq!(
            lines("/sdcard/Android/data", 8),
            ["/sdcard/", "Android/", "data"]
        );
    }

    #[test]
    fn counts_accented_letters_as_one_column() {
        assert_eq!(lines("données éé", 7), ["données", "éé"]);
    }

    #[test]
    fn glyphs_cover_ascii_and_latin_1() {
        assert_eq!(cell_of('A'), 33);
        assert_eq!(cell_of('é'), 96 + 0xE9 - 0xA0);
        assert_eq!(cell_of('日'), cell_of('?'));
    }

    #[test]
    fn text_skips_spaces_and_moves_down_per_line() {
        let font = Font {
            texture: TextureId(0),
        };
        let mut batch = QuadBatch::with_capacity(8);
        let bottom = font.text(&mut batch, (10.0, 20.0), 2.0, 80, [255; 4], "A B\nC");
        let positions: Vec<[f32; 2]> = batch.quads().iter().map(|q| [q.dst[0], q.dst[1]]).collect();
        assert_eq!(positions, [[10.0, 20.0], [42.0, 20.0], [10.0, 44.0]]);
        assert_eq!(bottom, 68.0);
        assert_eq!(batch.draws().len(), 1);
    }

    #[test]
    fn atlas_has_a_white_cell_and_lit_glyph_pixels() {
        let rgba = atlas_rgba();
        let pixel = |x: u32, y: u32| {
            let i = ((y * ATLAS_WIDTH + x) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        let (wx, wy) = ((WHITE_CELL % COLUMNS) * CELL, (WHITE_CELL / COLUMNS) * CELL);
        assert!((0..CELL).all(|d| pixel(wx + d, wy + d) == [255; 4]));
        // Space is empty, 'I' has lit pixels.
        assert!((0..CELL).all(|d| pixel(d, d)[3] == 0));
        let i = cell_of('I');
        let (ix, iy) = ((i % COLUMNS) * CELL, (i / COLUMNS) * CELL);
        assert!((0..CELL * CELL).any(|p| pixel(ix + p % CELL, iy + p / CELL)[3] == 255));
    }
}
