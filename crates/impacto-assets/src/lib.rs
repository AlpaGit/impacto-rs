//! Decoding the resources of MAGES. engine titles: images, character sprites and audio.
//!
//! Port of the parts of impacto (Committee of Zero) that STEINS;GATE 0 (Steam) needs:
//! `texture/` (PNG, DDS), `character2d.cpp` (`.lay` sprites) and `audio/` (Ogg Vorbis).
//!
//! Everything decodes from memory (`&[u8]`) or from a reader: no file system, no threads, so
//! the crate builds for `wasm32-unknown-unknown` and Android alike. Output buffers are passed
//! in by the caller so that a loop over many files reuses them.

pub mod audio;
mod bc;
pub mod dds;
pub mod image;
pub mod lay;

pub use audio::{AudioError, AudioInfo, MAX_CHUNK_FRAMES, VorbisStream};
pub use dds::{BcFormat, Dds, MipLevel};
pub use image::{ImageError, RgbaImage, decode_png, decode_png_into};
pub use lay::{CharaLayout, Composed, Expression, LayError, StateId, TILE_SIZE, Tile, TileBounds};
