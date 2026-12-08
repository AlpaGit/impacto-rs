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

mod dds;
#[cfg(not(target_arch = "wasm32"))]
pub mod file;
#[cfg(target_arch = "wasm32")]
pub mod http;
pub mod pack;
#[cfg(not(target_arch = "wasm32"))]
pub mod pack_http;
#[cfg(any(target_arch = "wasm32", test))]
pub mod range;
#[cfg(not(target_arch = "wasm32"))]
pub mod thread;

use std::future::Future;

use anyhow::{Context, Result};
use impacto_assets::CharaLayout;
pub use impacto_assets::RgbaImage;

use crate::font;
pub use impacto_io::FileId;

/// An archive of the game, named as its `.mpk` file without the extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Archive(pub &'static str);

impl Archive {
    pub const BG: Self = Self("bg");
    pub const BGM: Self = Self("bgm");
    pub const CHARA: Self = Self("chara");
    pub const MANUAL: Self = Self("manual");
    pub const MASK: Self = Self("mask");
    pub const MOVIE: Self = Self("movie");
    pub const SCRIPT: Self = Self("script");
    pub const SE: Self = Self("se");
    pub const SYSTEM: Self = Self("system");
    pub const VOICE: Self = Self("voice");

    /// Archives the engine knows; a source maps other names to nothing.
    pub const KNOWN: [Self; 9] = [
        Self::BG,
        Self::BGM,
        Self::CHARA,
        Self::MANUAL,
        Self::MASK,
        Self::SCRIPT,
        Self::SE,
        Self::SYSTEM,
        Self::VOICE,
    ];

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

/// One language overlay offered by a data source (web pack manifest or local `lang/` folder).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageInfo {
    /// Short plain code (`"en"`, `"fr"`...).
    pub code: String,
    /// Display label shown in Options (`"ENGLISH"`, `"FRANÇAIS"`...).
    pub label: String,
}

/// Where the game files come from. Every source answers asynchronously, even a local one,
/// so that the engine is written once for all of them.
pub trait Source {
    /// Languages offered by this source; empty when there are no language overlays.
    fn languages(&self) -> impl Future<Output = Result<Vec<LanguageInfo>>> {
        async { Ok(Vec::new()) }
    }

    /// Selects the active language overlay (`None` for the base archives) and clears cached
    /// indexes/handles so subsequent reads come from the new language.
    fn set_language(&self, code: Option<&str>) {
        let _ = code;
    }

    /// Voice languages offered by this source; empty when there are no voice overlays.
    fn voice_languages(&self) -> impl Future<Output = Result<Vec<LanguageInfo>>> {
        async { Ok(Vec::new()) }
    }

    /// Selects the active voice language overlay (`None` for the base `voice` archive) and
    /// clears cached `Archive::VOICE` indexes/handles.
    fn set_voice_language(&self, code: Option<&str>) {
        let _ = code;
    }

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

impl<S: Source> Source for std::sync::Arc<S> {
    fn languages(&self) -> impl Future<Output = Result<Vec<LanguageInfo>>> {
        (**self).languages()
    }

    fn set_language(&self, code: Option<&str>) {
        (**self).set_language(code);
    }

    fn voice_languages(&self) -> impl Future<Output = Result<Vec<LanguageInfo>>> {
        (**self).voice_languages()
    }

    fn set_voice_language(&self, code: Option<&str>) {
        (**self).set_voice_language(code);
    }

    fn index(&self, archive: Archive) -> impl Future<Output = Result<Vec<EntryInfo>>> {
        (**self).index(archive)
    }

    fn read(
        &self,
        archive: Archive,
        id: FileId,
        buf: Vec<u8>,
    ) -> impl Future<Output = Result<Vec<u8>>> {
        (**self).read(archive, id, buf)
    }
}

/// A rectangle of pixels: x, y, width, height.
pub type Rect = [u32; 4];

/// What the engine asks a [`Loader`] for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// Available language overlays of the source.
    Languages,
    /// Available voice language overlays of the source.
    VoiceLanguages,
    Index(Archive),
    /// An entry as it is (scripts).
    Bytes(Archive, FileId),
    /// A PNG entry, decoded.
    Png(Archive, FileId),
    /// The part `Rect` of a DDS entry (an interface sheet), decoded.
    DdsCrop(Archive, FileId, Rect),
    /// A sheet of the game font (a DDS entry) whose first pixel row is that row of the font's
    /// grid of glyphs: its coverage and the ink bounds of its glyphs.
    FontSheet(Archive, FileId, u32),
    /// A whole DDS sheet (the menus' pictures): its GPU blocks as they are when the flag is
    /// set (the GPU samples BC), else decoded.
    Sheet(Archive, FileId, bool),
    /// Character sprite `FileId` of `chara.mpk`: its tile sheet (that PNG entry) and its
    /// layout (the next entry, the `.lay`), as impacto's `Character2D::LoadSync` pairs them.
    Chara(FileId),
}

/// What a request gives.
#[derive(Debug)]
pub enum Asset {
    Languages(Vec<LanguageInfo>),
    VoiceLanguages(Vec<LanguageInfo>),
    Index(Vec<EntryInfo>),
    Bytes(Vec<u8>),
    Image(Image),
    FontSheet(font::Sheet),
    Chara(Chara),
    Blocks(Blocks),
}

/// A picture as GPU blocks: `file[range]`, the first level of a DDS file kept whole.
#[derive(Debug)]
pub struct Blocks {
    pub format: impacto_assets::BcFormat,
    pub width: u32,
    pub height: u32,
    pub range: std::ops::Range<usize>,
    pub file: Vec<u8>,
}

impl Blocks {
    pub fn data(&self) -> &[u8] {
        &self.file[self.range.clone()]
    }
}

/// A character sprite: tiles of `sheet` placed by `layout`.
#[derive(Debug)]
pub struct Chara {
    pub sheet: Image,
    pub layout: CharaLayout,
}

/// The answer to a [`Request`].
#[derive(Debug)]
pub struct Loaded {
    pub request: Request,
    pub result: Result<Asset>,
}

/// A decoded picture, ready for the GPU: the first `width * height * 4` bytes of `rgba`.
#[derive(Debug)]
pub struct Image {
    /// Premultiplied alpha: bilinear filtering then never bleeds the colour of transparent
    /// pixels (white or dark in SG0's files) into the edges. Its buffer may be larger than
    /// the picture (a crop keeps the decoded sheet's buffer).
    pub rgba: RgbaImage,
    pub width: u32,
    pub height: u32,
    /// Every pixel is opaque: the picture can be drawn without blending.
    pub opaque: bool,
}

impl Image {
    pub fn pixels(&self) -> &[u8] {
        &self.rgba.pixels()[..self.width as usize * self.height as usize * 4]
    }
}

/// Runs requests off the render loop.
pub trait Loader {
    /// Starts loading; the result comes back later as a [`Loaded`].
    fn request(&mut self, request: Request);

    /// Switches the source's active language overlay for subsequent requests.
    fn set_language(&mut self, code: Option<String>) {
        let _ = code;
    }

    /// Switches the source's active voice language overlay for subsequent requests.
    fn set_voice_language(&mut self, code: Option<String>) {
        let _ = code;
    }

    /// Gives back an image the engine is done with, so its buffer is reused.
    fn recycle(&mut self, image: RgbaImage);
}

/// How an entry is decoded.
enum Decode {
    Png,
    DdsCrop(Rect),
    FontSheet(u32),
}

/// Reads and decodes one request with `source`. `buf` (file bytes) and `image` (pixels) are
/// buffers reused from one request to the next.
pub async fn load<S: Source>(
    source: &S,
    request: Request,
    buf: &mut Vec<u8>,
    image: RgbaImage,
) -> Loaded {
    let (archive, id, decode) = match request {
        Request::Languages => {
            let result = source.languages().await.map(Asset::Languages);
            return Loaded { request, result };
        }
        Request::VoiceLanguages => {
            let result = source.voice_languages().await.map(Asset::VoiceLanguages);
            return Loaded { request, result };
        }
        Request::Index(archive) => {
            let result = source.index(archive).await.map(Asset::Index);
            return Loaded { request, result };
        }
        Request::Bytes(archive, id) => {
            // Kept by the engine: a buffer of its own.
            let result = source.read(archive, id, Vec::new()).await.map(Asset::Bytes);
            return Loaded { request, result };
        }
        Request::Png(archive, id) => (archive, id, Decode::Png),
        Request::DdsCrop(archive, id, rect) => (archive, id, Decode::DdsCrop(rect)),
        Request::FontSheet(archive, id, row) => (archive, id, Decode::FontSheet(row)),
        Request::Sheet(archive, id, raw) => {
            let result = match source.read(archive, id, std::mem::take(buf)).await {
                Ok(bytes) => dds::sheet(bytes, raw, image).map(|(asset, back)| {
                    if let Some(back) = back {
                        *buf = back;
                    }
                    asset
                }),
                Err(error) => Err(error),
            };
            return Loaded { request, result };
        }
        Request::Chara(id) => {
            let result = chara(source, id, buf, image).await.map(Asset::Chara);
            return Loaded { request, result };
        }
    };
    let result = match source.read(archive, id, std::mem::take(buf)).await {
        Ok(bytes) => {
            let decoded = match decode {
                Decode::Png => png(&bytes, image).map(Asset::Image),
                Decode::DdsCrop(rect) => dds::crop(&bytes, rect, image).map(Asset::Image),
                Decode::FontSheet(row) => dds::font_sheet(&bytes, row).map(Asset::FontSheet),
            };
            *buf = bytes;
            decoded
        }
        Err(error) => Err(error),
    };
    Loaded { request, result }
}

async fn chara<S: Source>(
    source: &S,
    id: FileId,
    buf: &mut Vec<u8>,
    image: RgbaImage,
) -> Result<Chara> {
    let layout_id = FileId(id.0 + 1);
    let bytes = source
        .read(Archive::CHARA, layout_id, std::mem::take(buf))
        .await?;
    let layout =
        CharaLayout::parse(&bytes).with_context(|| format!("chara.mpk, entry {}", layout_id.0))?;
    let bytes = source.read(Archive::CHARA, id, bytes).await?;
    let sheet = png(&bytes, image).with_context(|| format!("chara.mpk, entry {}", id.0));
    *buf = bytes;
    Ok(Chara {
        sheet: sheet?,
        layout,
    })
}

fn png(bytes: &[u8], mut image: RgbaImage) -> Result<Image> {
    impacto_assets::decode_png_into(bytes, &mut image)?;
    let (width, height) = (image.width(), image.height());
    let opaque = premultiply(image.pixels_mut());
    Ok(Image {
        rgba: image,
        width,
        height,
        opaque,
    })
}

/// Premultiplies straight-alpha RGBA pixels in place; returns whether all are opaque.
pub(crate) fn premultiply(pixels: &mut [u8]) -> bool {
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
