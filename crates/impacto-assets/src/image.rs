//! RGBA8 images and PNG decoding.

use std::io::Cursor;

use png::{BitDepth, ColorType, Transformations};

#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("PNG: {0}")]
    Png(#[from] png::DecodingError),
    #[error("PNG: unexpected output format {color:?} {depth:?} after expansion")]
    PngOutput { color: ColorType, depth: BitDepth },
    #[error("not a DDS file")]
    NotDds,
    #[error("DDS: invalid header: {0}")]
    BadDdsHeader(&'static str),
    #[error(
        "DDS: unsupported pixel format (flags {flags:#x}, FourCC \"{}\", {rgb_bits} bits per pixel); only DXT1 and DXT5 are supported",
        .fourcc.escape_ascii()
    )]
    UnsupportedDds {
        flags: u32,
        fourcc: [u8; 4],
        rgb_bits: u32,
    },
    #[error("DDS: {needed} bytes of texture data expected, {available} present")]
    DdsTruncated { needed: usize, available: usize },
    #[error("image of {width}x{height} pixels is too large")]
    TooLarge { width: u32, height: u32 },
}

/// An image of 8-bit RGBA pixels with straight (not premultiplied) alpha, rows packed from top
/// to bottom with no padding.
///
/// Decoders write into an existing image and reuse its buffer, so a loop over many files
/// allocates only when an image is larger than every one before it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RgbaImage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl RgbaImage {
    /// An empty image, 0 by 0, that allocates nothing until a decoder writes into it.
    pub const fn new() -> Self {
        Self {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// `width * height * 4` bytes: R, G, B, A for each pixel.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// Gives the pixel buffer away, for an upload that takes ownership.
    pub fn into_pixels(self) -> Vec<u8> {
        self.pixels
    }

    /// Sets the size and returns the pixels, whose content is left as it was (stale data from
    /// a previous image, zeros past it): the caller overwrites or clears all of it.
    pub(crate) fn resize(&mut self, width: u32, height: u32) -> Result<&mut [u8], ImageError> {
        let len = usize::try_from(u64::from(width) * u64::from(height) * 4)
            .ok()
            .filter(|&len| len <= isize::MAX as usize)
            .ok_or(ImageError::TooLarge { width, height })?;
        self.width = width;
        self.height = height;
        // `resize` only writes the bytes past the old length: no full clear of a reused buffer.
        self.pixels.resize(len, 0);
        Ok(&mut self.pixels)
    }
}

/// Decodes a PNG into a new RGBA8 image. See [`decode_png_into`].
///
/// # Errors
/// As [`decode_png_into`].
pub fn decode_png(data: &[u8]) -> Result<RgbaImage, ImageError> {
    let mut image = RgbaImage::new();
    decode_png_into(data, &mut image)?;
    Ok(image)
}

/// Decodes a PNG of any color type and bit depth into `out`, as RGBA8: palettes and
/// transparency chunks are expanded, 16-bit samples are cut to 8 bits, grayscale is copied to
/// R, G and B, and a missing alpha channel becomes opaque.
///
/// The decoder writes straight into `out`; images with fewer than 4 channels are then widened
/// in place, with no intermediate buffer.
///
/// # Errors
/// [`ImageError::Png`] when the data is not a valid PNG.
pub fn decode_png_into(data: &[u8], out: &mut RgbaImage) -> Result<(), ImageError> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let (color, depth) = reader.output_color_type();
    let channels = match (color, depth) {
        (ColorType::Rgba, BitDepth::Eight) => 4,
        (ColorType::Rgb, BitDepth::Eight) => 3,
        (ColorType::GrayscaleAlpha, BitDepth::Eight) => 2,
        (ColorType::Grayscale, BitDepth::Eight) => 1,
        _ => return Err(ImageError::PngOutput { color, depth }),
    };
    let (width, height) = reader.info().size();
    let pixels = out.resize(width, height)?;
    // INVARIANT: `resize` made `pixels` `width * height * 4` bytes long, which is at least the
    // `width * height * channels` bytes that 8-bit output with `channels` <= 4 takes.
    let decoded_len = pixels.len() / 4 * channels;
    reader.next_frame(&mut pixels[..decoded_len])?;
    widen_to_rgba(pixels, channels);
    Ok(())
}

/// Spreads `channels`-byte pixels packed at the start of `pixels` over the whole buffer as
/// RGBA. Walks backwards so that no pixel is overwritten before it is read.
fn widen_to_rgba(pixels: &mut [u8], channels: usize) {
    let count = pixels.len() / 4;
    match channels {
        3 => {
            for i in (0..count).rev() {
                let (r, g, b) = (pixels[i * 3], pixels[i * 3 + 1], pixels[i * 3 + 2]);
                pixels[i * 4..i * 4 + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
        2 => {
            for i in (0..count).rev() {
                let (l, a) = (pixels[i * 2], pixels[i * 2 + 1]);
                pixels[i * 4..i * 4 + 4].copy_from_slice(&[l, l, l, a]);
            }
        }
        1 => {
            for i in (0..count).rev() {
                let l = pixels[i];
                pixels[i * 4..i * 4 + 4].copy_from_slice(&[l, l, l, 255]);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn encode_png(width: u32, height: u32, color: ColorType, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(data).unwrap();
        writer.finish().unwrap();
        out
    }

    #[test]
    fn decodes_rgba_rgb_and_gray_to_rgba() {
        let rgba = encode_png(2, 1, ColorType::Rgba, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            decode_png(&rgba).unwrap().pixels(),
            [1, 2, 3, 4, 5, 6, 7, 8]
        );

        let rgb = encode_png(2, 1, ColorType::Rgb, &[1, 2, 3, 4, 5, 6]);
        assert_eq!(
            decode_png(&rgb).unwrap().pixels(),
            [1, 2, 3, 255, 4, 5, 6, 255]
        );

        let gray_alpha = encode_png(1, 2, ColorType::GrayscaleAlpha, &[9, 100, 10, 200]);
        let image = decode_png(&gray_alpha).unwrap();
        assert_eq!((image.width(), image.height()), (1, 2));
        assert_eq!(image.pixels(), [9, 9, 9, 100, 10, 10, 10, 200]);

        let gray = encode_png(2, 1, ColorType::Grayscale, &[7, 8]);
        assert_eq!(
            decode_png(&gray).unwrap().pixels(),
            [7, 7, 7, 255, 8, 8, 8, 255]
        );
    }

    #[test]
    fn reuses_a_larger_buffer_for_a_smaller_image() {
        let mut image = RgbaImage::new();
        decode_png_into(&encode_png(2, 2, ColorType::Rgb, &[50; 12]), &mut image).unwrap();
        decode_png_into(
            &encode_png(1, 1, ColorType::Rgba, &[1, 2, 3, 4]),
            &mut image,
        )
        .unwrap();
        assert_eq!((image.width(), image.height()), (1, 1));
        assert_eq!(image.pixels(), [1, 2, 3, 4]);
    }

    #[test]
    fn rejects_data_that_is_not_png() {
        assert!(matches!(
            decode_png(b"DDS not a png"),
            Err(ImageError::Png(_))
        ));
    }
}
