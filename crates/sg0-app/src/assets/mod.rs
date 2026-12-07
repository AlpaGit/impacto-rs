//! Game files: where their bytes come from, and how they are loaded without blocking the
//! render loop.
//!
//! Two layers:
//! - A [`Source`] gives the entries of an archive and the bytes of one entry, asynchronously.
//!   Sources are interchangeable: local `.mpk` files (`file::FileSource`, PC and Android), a
//!   web pack over HTTP (`http::PackSource`, see `WEBPACK.md`), or `.mpk` files read by byte
//!   ranges (`range::RangeSource`, used for a folder picked in the browser). Another source,
//!   such as `.mpk` files read with HTTP Range requests, is one more `range::RangeRead` or
//!   [`Source`] and changes nothing else.
//! - A [`Loader`] runs a source and decodes off the render loop, then hands [`Loaded`] results
//!   back to the engine: a thread on PC and Android (`thread::ThreadLoader`), futures in the
//!   Web Worker on the web (`platform::web`). The engine only calls [`Loader::request`] and
//!   later receives the result; it never waits.

#[cfg(not(target_arch = "wasm32"))]
pub mod file;
#[cfg(target_arch = "wasm32")]
pub mod http;
#[cfg(not(target_os = "android"))]
pub mod pack;
#[cfg(any(target_arch = "wasm32", test))]
pub mod range;
#[cfg(not(target_arch = "wasm32"))]
pub mod thread;

use std::future::Future;

use anyhow::Result;
pub use impacto_assets::RgbaImage;
pub use impacto_io::FileId;

/// An archive of the game, named as its `.mpk` file without the extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Archive(pub &'static str);

impl Archive {
    pub const BG: Self = Self("bg");

    /// Archives the engine knows; a source maps other names to nothing.
    pub const KNOWN: [Self; 1] = [Self::BG];

    pub fn from_name(name: &str) -> Option<Self> {
        Self::KNOWN.into_iter().find(|a| a.0 == name)
    }
}

/// One file of an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryInfo {
    /// What the game's scripts refer to.
    pub id: FileId,
    pub name: String,
    /// Bytes of its content.
    pub size: u64,
}

/// Where the game files come from. Every source answers asynchronously, even a local one,
/// so that the engine is written once for all of them.
pub trait Source {
    /// The entries of `archive`, sorted by id.
    fn index(&self, archive: Archive) -> impl Future<Output = Result<Vec<EntryInfo>>>;

    /// The content of entry `id` of `archive`, written into `buf` (cleared first, its capacity
    /// reused) which is then returned.
    fn read(
        &self,
        archive: Archive,
        id: FileId,
        buf: Vec<u8>,
    ) -> impl Future<Output = Result<Vec<u8>>>;
}

/// What the engine asks a [`Loader`] for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    Index(Archive),
    /// A PNG entry, decoded.
    Image(Archive, FileId),
}

/// The answer to a [`Request`].
#[derive(Debug)]
pub enum Loaded {
    Index(Archive, Result<Vec<EntryInfo>>),
    Image(Archive, FileId, Result<Image>),
}

/// A decoded image, ready for the GPU.
#[derive(Debug)]
pub struct Image {
    /// Premultiplied alpha: bilinear filtering then never bleeds the colour of transparent
    /// pixels (white or dark in SG0's files) into the edges.
    pub rgba: RgbaImage,
    /// Every pixel is opaque: the image can be drawn without blending.
    pub opaque: bool,
}

/// Runs requests off the render loop.
pub trait Loader {
    /// Starts loading; the result comes back later as a [`Loaded`].
    fn request(&mut self, request: Request);

    /// Gives back an image the engine is done with, so its buffer is reused.
    fn recycle(&mut self, image: RgbaImage);
}

/// Reads and decodes one request with `source`. `buf` (file bytes) and `image` (pixels) are
/// buffers reused from one request to the next.
pub async fn load<S: Source>(
    source: &S,
    request: Request,
    buf: &mut Vec<u8>,
    mut image: RgbaImage,
) -> Loaded {
    match request {
        Request::Index(archive) => Loaded::Index(archive, source.index(archive).await),
        Request::Image(archive, id) => {
            let result = match source.read(archive, id, std::mem::take(buf)).await {
                Ok(bytes) => {
                    let decoded = impacto_assets::decode_png_into(&bytes, &mut image);
                    *buf = bytes;
                    decoded.map_err(anyhow::Error::from).map(|()| {
                        let opaque = premultiply(image.pixels_mut());
                        Image {
                            rgba: image,
                            opaque,
                        }
                    })
                }
                Err(error) => Err(error),
            };
            Loaded::Image(archive, id, result)
        }
    }
}

/// Premultiplies straight-alpha RGBA pixels in place; returns whether all are opaque.
fn premultiply(pixels: &mut [u8]) -> bool {
    let mut opaque = true;
    for pixel in pixels.chunks_exact_mut(4) {
        let a = pixel[3];
        if a != 255 {
            opaque = false;
            for c in &mut pixel[..3] {
                // Rounded c * a / 255, exact for every byte pair.
                let x = u16::from(*c) * u16::from(a) + 128;
                *c = ((x + (x >> 8)) >> 8) as u8;
            }
        }
    }
    opaque
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply_scales_colour_by_alpha_and_reports_opacity() {
        let mut pixels = [200, 100, 255, 255, 255, 255, 255, 0, 255, 128, 0, 128];
        assert!(!premultiply(&mut pixels));
        assert_eq!(pixels, [200, 100, 255, 255, 0, 0, 0, 0, 128, 64, 0, 128]);
        assert!(premultiply(&mut [1, 2, 3, 255]));
    }

    #[test]
    fn premultiply_rounds_like_exact_division() {
        for c in 0..=255u16 {
            for a in 0..=254u16 {
                let mut pixel = [c as u8, 0, 0, a as u8];
                premultiply(&mut pixel);
                let exact = (f64::from(c) * f64::from(a) / 255.0).round() as u8;
                assert_eq!(pixel[0], exact, "{c} * {a}");
            }
        }
    }
}
