//! Character sprites: a sheet of 30x30 tiles (`.png`) and their layout (`.lay`).
//!
//! Port of the LAY branch of impacto's `Character2D` with the Chaos;Child settings
//! (little-endian, texture coordinates in pixels), which STEINS;GATE 0 shares.
//!
//! Layout of a `.lay` file, all little-endian:
//! - `u32` state count `S`, `u32` tile count `T`;
//! - `S` states of 12 bytes: id (`u32`, see [`StateId`]), first tile, tile count;
//! - `T` tiles of 16 bytes: screen x, y and sheet x, y, as `f32` (whole numbers in SG0);
//! - in 267 of SG0's 769 files, `T` more bytes, one per tile: 1 when the tile has no
//!   transparent pixel, 0 otherwise. impacto ignores them; they are kept in [`Tile::opaque`].
//!
//! A tile is drawn at its screen position, relative to the character's anchor point, from the
//! 30x30 square at its sheet position. Tiles sit 32 pixels apart in the sheet, so each one has
//! a one-pixel margin that keeps bilinear filtering from bleeding between neighbours.

use std::ops::Range;

use crate::image::{ImageError, RgbaImage};

/// Width and height of a tile, on screen and in the sheet.
pub const TILE_SIZE: u32 = 30;
const TILE: usize = TILE_SIZE as usize;

#[derive(Debug, thiserror::Error)]
pub enum LayError {
    #[error("LAY: the file ends before {0}")]
    Truncated(&'static str),
    #[error("LAY: {extra} unexpected bytes after the tiles")]
    TrailingBytes { extra: usize },
    #[error("LAY: state {id:#x} uses tiles {start}..{end}, past the {total} tiles of the file")]
    StateOutOfRange {
        id: u32,
        start: u32,
        end: u64,
        total: u32,
    },
    #[error("LAY: state id {0:#x} appears twice")]
    DuplicateState(u32),
    #[error("LAY: tile {index} has a coordinate that is not a whole number in range: {value}")]
    BadCoordinate { index: usize, value: f32 },
    #[error("LAY: tile {index} has opacity flag {value}, expected 0 or 1")]
    BadOpacityFlag { index: usize, value: u8 },
    #[error("character has no state for face {face}")]
    NoSuchFace { face: u16 },
    #[error(
        "tile at {x},{y} in the sheet goes past the sheet's {sheet_width}x{sheet_height} pixels"
    )]
    TileOutsideSheet {
        x: u32,
        y: u32,
        sheet_width: u32,
        sheet_height: u32,
    },
    #[error(transparent)]
    Image(#[from] ImageError),
}

/// Identifies a state, a group of tiles drawn together. The high byte gives the kind:
/// `0x00000001` is the body, `0x2000_00FF` the face `FF` (eyes, eyebrows, nose), and
/// `0x4000_FFMM` the mouth frame `MM` of face `FF` (frames 0 to 2, closed to open).
/// SG0 also has `0x5010_00NN` states, only in Daru's 18 files (`DAR_*`), that impacto never
/// draws; their use is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StateId(pub u32);

impl StateId {
    pub const BASE: Self = Self(1);

    pub const fn face(face: u16) -> Self {
        Self(0x2000_0000 | face as u32)
    }

    pub const fn mouth(face: u16, frame: u8) -> Self {
        Self(0x4000_0000 | ((face as u32) << 8) | frame as u32)
    }

    /// The face number of a face state.
    pub fn as_face(self) -> Option<u16> {
        // Lossless: the mask keeps 16 bits.
        (self.0 & 0xffff_0000 == 0x2000_0000).then_some((self.0 & 0xffff) as u16)
    }
}

/// What the game script asks for: a face (`SW_CHA1FACE`) and a mouth frame, 0 when silent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Expression {
    pub face: u16,
    pub mouth: u8,
}

impl Expression {
    /// The states drawn for this expression, in drawing order (later ones on top), as in
    /// impacto's `UpdateStatesToDraw` for LAY characters. impacto also draws two eye states
    /// (ids starting with `0x3` and `0x6`); SG0's files have none, so they are left out.
    pub const fn states(self) -> [StateId; 3] {
        [
            StateId::BASE,
            StateId::face(self.face),
            StateId::mouth(self.face, self.mouth),
        ]
    }
}

/// One tile: where it goes and where it comes from, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    /// Top-left corner on screen, relative to the character's anchor point.
    pub x: i32,
    pub y: i32,
    /// Top-left corner in the sheet.
    pub u: u32,
    pub v: u32,
    /// True when the file states that the tile has no transparent pixel, so it can be drawn
    /// without blending. False when it has some, or when the file does not say.
    pub opaque: bool,
}

/// A rectangle in screen pixels, relative to the character's anchor point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Where a composed image goes: its top-left corner relative to the anchor point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Composed {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug)]
struct State {
    id: StateId,
    tiles: Range<usize>,
}

/// A parsed `.lay` file.
#[derive(Debug)]
pub struct CharaLayout {
    states: Vec<State>,
    tiles: Vec<Tile>,
    bounds: Option<TileBounds>,
    has_opacity: bool,
}

impl CharaLayout {
    /// Parses a `.lay` file and checks every state and tile.
    ///
    /// # Errors
    /// A [`LayError`] naming what in the file is inconsistent.
    pub fn parse(data: &[u8]) -> Result<Self, LayError> {
        let header = data.get(..8).ok_or(LayError::Truncated("the header"))?;
        let state_count = u32_at(header, 0) as usize;
        let tile_count = u32_at(header, 4);
        let tile_total = tile_count as usize;

        let states_end = state_count
            .checked_mul(12)
            .and_then(|len| len.checked_add(8))
            .filter(|&end| end <= data.len())
            .ok_or(LayError::Truncated("the states"))?;
        let tiles_end = tile_total
            .checked_mul(16)
            .and_then(|len| len.checked_add(states_end))
            .filter(|&end| end <= data.len())
            .ok_or(LayError::Truncated("the tiles"))?;
        let opacity = match data.len() - tiles_end {
            0 => None,
            extra if extra == tile_total => Some(&data[tiles_end..]),
            extra => return Err(LayError::TrailingBytes { extra }),
        };

        // Sized from the header, which was just checked against the file's length.
        let mut states: Vec<State> = Vec::with_capacity(state_count);
        for raw in data[8..states_end].chunks_exact(12) {
            let id = StateId(u32_at(raw, 0));
            let (start, count) = (u32_at(raw, 4), u32_at(raw, 8));
            let end = u64::from(start) + u64::from(count);
            if end > u64::from(tile_count) {
                return Err(LayError::StateOutOfRange {
                    id: id.0,
                    start,
                    end,
                    total: tile_count,
                });
            }
            if states.iter().any(|state| state.id == id) {
                return Err(LayError::DuplicateState(id.0));
            }
            states.push(State {
                id,
                tiles: start as usize..end as usize,
            });
        }

        let mut tiles = Vec::with_capacity(tile_total);
        for (index, raw) in data[states_end..tiles_end].chunks_exact(16).enumerate() {
            let coordinate = |at: usize| {
                let value = f32::from_le_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]);
                // Screen and sheet positions are a few thousand pixels at most.
                let whole = value.fract() == 0.0 && value.abs() <= 1_000_000.0;
                // Exact: a whole number this small is representable in i32.
                whole
                    .then_some(value as i32)
                    .ok_or(LayError::BadCoordinate { index, value })
            };
            let (x, y) = (coordinate(0)?, coordinate(4)?);
            let sheet = |at: usize| {
                let value = coordinate(at)?;
                u32::try_from(value).map_err(|_| LayError::BadCoordinate {
                    index,
                    // Exact: |value| <= 1e6.
                    value: value as f32,
                })
            };
            let opaque = match opacity.map(|flags| flags[index]) {
                None | Some(0) => false,
                Some(1) => true,
                Some(value) => return Err(LayError::BadOpacityFlag { index, value }),
            };
            tiles.push(Tile {
                x,
                y,
                u: sheet(8)?,
                v: sheet(12)?,
                opaque,
            });
        }

        let bounds = bounds_of(&tiles);
        Ok(Self {
            states,
            tiles,
            bounds,
            has_opacity: opacity.is_some(),
        })
    }

    /// The tiles of a state, or `None` when the character has no such state.
    pub fn state(&self, id: StateId) -> Option<&[Tile]> {
        self.states
            .iter()
            .find(|state| state.id == id)
            .map(|state| &self.tiles[state.tiles.clone()])
    }

    /// Every state in file order, with its tiles.
    pub fn states(&self) -> impl Iterator<Item = (StateId, &[Tile])> {
        self.states
            .iter()
            .map(|state| (state.id, &self.tiles[state.tiles.clone()]))
    }

    /// The face numbers this character has, in file order.
    pub fn faces(&self) -> impl Iterator<Item = u16> {
        self.states.iter().filter_map(|state| state.id.as_face())
    }

    /// Every tile of the file.
    pub fn tiles(&self) -> &[Tile] {
        &self.tiles
    }

    /// Whether the file has per-tile opacity flags (see [`Tile::opaque`]).
    pub fn has_opacity_flags(&self) -> bool {
        self.has_opacity
    }

    /// The rectangle covering every tile of every state, so that all expressions of a
    /// character line up in a frame of the same size. `None` for a file without tiles.
    pub fn bounds(&self) -> Option<TileBounds> {
        self.bounds
    }

    /// The tiles of an expression in drawing order: what a GPU renderer draws, each as a
    /// 30x30 quad at anchor + (`x`, `y`) sampling the sheet at (`u`, `v`).
    ///
    /// # Errors
    /// [`LayError::NoSuchFace`] when the character has neither a face nor a mouth state for
    /// the expression's face.
    pub fn expression_tiles(
        &self,
        expression: Expression,
    ) -> Result<impl Iterator<Item = &Tile>, LayError> {
        let [base, face, mouth] = expression.states().map(|id| self.state(id));
        if face.is_none() && mouth.is_none() {
            return Err(LayError::NoSuchFace {
                face: expression.face,
            });
        }
        Ok([base, face, mouth].into_iter().flatten().flatten())
    }

    /// Draws an expression into `out`, sized to [`Self::bounds`] and transparent where no
    /// tile covers it, and returns where the image goes relative to the anchor point. Tiles
    /// are blended over the ones before them, as the game draws them.
    ///
    /// # Errors
    /// [`LayError::NoSuchFace`] as in [`Self::expression_tiles`], and
    /// [`LayError::TileOutsideSheet`] when `sheet` is not the character's sheet.
    pub fn compose(
        &self,
        sheet: &RgbaImage,
        expression: Expression,
        out: &mut RgbaImage,
    ) -> Result<Composed, LayError> {
        let tiles = self.expression_tiles(expression)?;
        let Some(bounds) = self.bounds else {
            out.resize(0, 0)?;
            return Ok(Composed { x: 0, y: 0 });
        };
        let out_width = bounds.width as usize;
        let pixels = out.resize(bounds.width, bounds.height)?;
        pixels.fill(0);
        let sheet_width = sheet.width() as usize;
        for tile in tiles {
            if tile.u + TILE_SIZE > sheet.width() || tile.v + TILE_SIZE > sheet.height() {
                return Err(LayError::TileOutsideSheet {
                    x: tile.u,
                    y: tile.v,
                    sheet_width: sheet.width(),
                    sheet_height: sheet.height(),
                });
            }
            // Non-negative and in range: `bounds` covers every tile.
            let dx = (tile.x - bounds.x) as usize;
            let dy = (tile.y - bounds.y) as usize;
            for row in 0..TILE {
                let src_start = ((tile.v as usize + row) * sheet_width + tile.u as usize) * 4;
                let dst_start = ((dy + row) * out_width + dx) * 4;
                let src = &sheet.pixels()[src_start..src_start + TILE * 4];
                let dst = &mut pixels[dst_start..dst_start + TILE * 4];
                if tile.opaque {
                    dst.copy_from_slice(src);
                } else {
                    blend_over(dst, src);
                }
            }
        }
        Ok(Composed {
            x: bounds.x,
            y: bounds.y,
        })
    }
}

/// Porter-Duff "over" with straight alpha, pixel by pixel.
fn blend_over(dst: &mut [u8], src: &[u8]) {
    for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        let sa = u32::from(s[3]);
        let da = u32::from(d[3]);
        if sa == 255 || da == 0 {
            d.copy_from_slice(s);
        } else if sa != 0 {
            // Alphas scaled to 255 * 255 to keep the arithmetic in integers.
            let da_part = da * (255 - sa);
            let out_a = sa * 255 + da_part;
            for i in 0..3 {
                let c = (u32::from(s[i]) * sa * 255 + u32::from(d[i]) * da_part) / out_a;
                // A weighted mean of two u8 values is a u8.
                d[i] = c as u8;
            }
            // At most 255 * 255 / 255.
            d[3] = ((out_a + 127) / 255) as u8;
        }
    }
}

fn bounds_of(tiles: &[Tile]) -> Option<TileBounds> {
    let first = tiles.first()?;
    let (mut left, mut top, mut right, mut bottom) = (first.x, first.y, first.x, first.y);
    for tile in tiles {
        left = left.min(tile.x);
        top = top.min(tile.y);
        right = right.max(tile.x);
        bottom = bottom.max(tile.y);
    }
    // Coordinates are within +-1e6 (checked in `parse`): no overflow.
    Some(TileBounds {
        x: left,
        y: top,
        width: (right - left) as u32 + TILE_SIZE,
        height: (bottom - top) as u32 + TILE_SIZE,
    })
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `.lay` file; tiles are (screen x, y, sheet x, y).
    fn build(states: &[(u32, u32, u32)], tiles: &[[f32; 4]], opacity: Option<&[u8]>) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(states.len() as u32).to_le_bytes());
        out.extend_from_slice(&(tiles.len() as u32).to_le_bytes());
        for &(id, start, count) in states {
            for value in [id, start, count] {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        for tile in tiles {
            for value in tile {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        out.extend_from_slice(opacity.unwrap_or_default());
        out
    }

    /// A 64x32 sheet: tile slot (1, 1) is opaque red, slot (33, 1) half-transparent blue.
    fn sheet() -> RgbaImage {
        let mut sheet = RgbaImage::new();
        let pixels = sheet.resize(64, 32).unwrap();
        pixels.fill(0);
        for y in 1..31 {
            for x in 1..31 {
                pixels[(y * 64 + x) * 4..][..4].copy_from_slice(&[255, 0, 0, 255]);
                pixels[(y * 64 + x + 32) * 4..][..4].copy_from_slice(&[0, 0, 255, 128]);
            }
        }
        sheet
    }

    fn sample() -> CharaLayout {
        let data = build(
            &[
                (1, 0, 2),
                (StateId::face(1).0, 2, 1),
                (StateId::mouth(1, 0).0, 3, 1),
            ],
            &[
                [-30.0, -60.0, 1.0, 1.0],
                [0.0, -60.0, 1.0, 1.0],
                [-30.0, -60.0, 33.0, 1.0],
                [-15.0, -45.0, 33.0, 1.0],
            ],
            Some(&[1, 1, 0, 0]),
        );
        CharaLayout::parse(&data).unwrap()
    }

    #[test]
    fn parses_states_tiles_and_opacity() {
        let lay = sample();
        assert_eq!(lay.faces().collect::<Vec<_>>(), [1]);
        let face = lay.state(StateId::face(1)).unwrap();
        assert_eq!(
            face,
            [Tile {
                x: -30,
                y: -60,
                u: 33,
                v: 1,
                opaque: false
            }]
        );
        assert!(lay.state(StateId::BASE).unwrap()[0].opaque);
        assert!(lay.state(StateId::face(2)).is_none());
        assert_eq!(
            lay.bounds(),
            Some(TileBounds {
                x: -30,
                y: -60,
                width: 60,
                height: 45
            })
        );
    }

    #[test]
    fn lists_expression_tiles_in_drawing_order() {
        let lay = sample();
        let tiles: Vec<_> = lay
            .expression_tiles(Expression { face: 1, mouth: 0 })
            .unwrap()
            .map(|t| (t.x, t.y, t.u))
            .collect();
        assert_eq!(
            tiles,
            [(-30, -60, 1), (0, -60, 1), (-30, -60, 33), (-15, -45, 33)]
        );
        assert!(matches!(
            lay.expression_tiles(Expression { face: 2, mouth: 0 }),
            Err(LayError::NoSuchFace { face: 2 })
        ));
    }

    #[test]
    fn composes_an_expression_with_blending() {
        let lay = sample();
        let mut out = RgbaImage::new();
        let origin = lay
            .compose(&sheet(), Expression { face: 1, mouth: 0 }, &mut out)
            .unwrap();
        assert_eq!(origin, Composed { x: -30, y: -60 });
        assert_eq!((out.width(), out.height()), (60, 45));
        let at = |x: usize, y: usize| &out.pixels()[(y * 60 + x) * 4..][..4];
        // Body only.
        assert_eq!(at(40, 5), [255, 0, 0, 255]);
        // Half-transparent blue over opaque red.
        assert_eq!(at(5, 5), [127, 0, 128, 255]);
        // The mouth tile alone, below the body: blue at half alpha over nothing.
        assert_eq!(at(20, 40), [0, 0, 255, 128]);
        // Nothing drawn.
        assert_eq!(at(59, 44), [0, 0, 0, 0]);
    }

    #[test]
    fn rejects_inconsistent_files() {
        let out_of_range = build(&[(1, 1, 2)], &[[0.0, 0.0, 1.0, 1.0]; 2], None);
        assert!(matches!(
            CharaLayout::parse(&out_of_range),
            Err(LayError::StateOutOfRange { end: 3, .. })
        ));
        let half_pixel = build(&[(1, 0, 1)], &[[0.5, 0.0, 1.0, 1.0]], None);
        assert!(matches!(
            CharaLayout::parse(&half_pixel),
            Err(LayError::BadCoordinate { index: 0, .. })
        ));
        let mut trailing = build(&[(1, 0, 1)], &[[0.0, 0.0, 1.0, 1.0]], None);
        trailing.extend_from_slice(&[0, 0]);
        assert!(matches!(
            CharaLayout::parse(&trailing),
            Err(LayError::TrailingBytes { extra: 2 })
        ));
        let truncated = build(&[(1, 0, 1)], &[[0.0, 0.0, 1.0, 1.0]], None);
        assert!(matches!(
            CharaLayout::parse(&truncated[..truncated.len() - 1]),
            Err(LayError::Truncated(_))
        ));
    }

    #[test]
    fn rejects_a_sheet_too_small_for_the_tiles() {
        let mut small = RgbaImage::new();
        small.resize(32, 32).unwrap();
        let mut out = RgbaImage::new();
        assert!(matches!(
            sample().compose(&small, Expression { face: 1, mouth: 0 }, &mut out),
            Err(LayError::TileOutsideSheet { x: 33, .. })
        ));
    }
}
