//! PNG decoding to RGBA8.
//!
//! Stopgap until `impacto-assets` provides the engine's image decoding; only the signature
//! matters to the rest of the app.

use std::io::Cursor;

use anyhow::{Context, Result, bail};
use png::{BitDepth, ColorType, Transformations};

/// Decodes `data` into `rgba` (resized to `width * height * 4`, its capacity reused) and
/// returns the image size.
///
/// # Errors
/// Invalid or truncated PNG data, or an image too large for memory.
pub fn decode_png(data: &[u8], rgba: &mut Vec<u8>) -> Result<(u32, u32)> {
    let mut decoder = png::Decoder::new(Cursor::new(data));
    // Palettes and low bit depths become 8-bit gray or RGB, tRNS becomes alpha.
    decoder.set_transformations(Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().context("invalid PNG header")?;
    let (color, depth) = reader.output_color_type();
    if depth != BitDepth::Eight {
        bail!("unexpected PNG output depth {depth:?}");
    }
    let channels = match color {
        ColorType::Grayscale => 1,
        ColorType::GrayscaleAlpha => 2,
        ColorType::Rgb => 3,
        ColorType::Rgba => 4,
        ColorType::Indexed => bail!("PNG palette left unexpanded"),
    };
    let info = reader.info();
    let (width, height) = (info.width, info.height);
    let pixels = usize::try_from(u64::from(width) * u64::from(height))
        .ok()
        .filter(|p| p.checked_mul(4).is_some())
        .context("PNG too large")?;
    rgba.resize(pixels * 4, 0);
    // Decoded at the front of the buffer, then widened to RGBA in place.
    reader
        .next_frame(&mut rgba[..pixels * channels])
        .context("corrupt PNG data")?;
    expand_to_rgba(rgba, channels);
    Ok((width, height))
}

/// Widens pixels of `channels` bytes packed at the front of `buf` to RGBA, filling the whole
/// buffer. Walks backwards so that no pixel is overwritten before it is read.
fn expand_to_rgba(buf: &mut [u8], channels: usize) {
    if channels == 4 {
        return;
    }
    let pixels = buf.len() / 4;
    for i in (0..pixels).rev() {
        let src = i * channels;
        let rgba = match channels {
            1 => [buf[src], buf[src], buf[src], 255],
            2 => [buf[src], buf[src], buf[src], buf[src + 1]],
            _ => [buf[src], buf[src + 1], buf[src + 2], 255],
        };
        buf[i * 4..i * 4 + 4].copy_from_slice(&rgba);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(color: ColorType, width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(color);
        encoder.set_depth(BitDepth::Eight);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(pixels)
            .unwrap();
        out
    }

    #[test]
    fn rgb_gets_opaque_alpha() {
        let png = encode(ColorType::Rgb, 2, 1, &[1, 2, 3, 4, 5, 6]);
        let mut rgba = vec![9; 3];
        assert_eq!(decode_png(&png, &mut rgba).unwrap(), (2, 1));
        assert_eq!(rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn gray_alpha_is_spread_to_rgb() {
        let png = encode(ColorType::GrayscaleAlpha, 1, 2, &[10, 20, 30, 40]);
        let mut rgba = Vec::new();
        assert_eq!(decode_png(&png, &mut rgba).unwrap(), (1, 2));
        assert_eq!(rgba, [10, 10, 10, 20, 30, 30, 30, 40]);
    }

    #[test]
    fn rgba_is_kept_and_a_larger_buffer_shrinks() {
        let png = encode(ColorType::Rgba, 1, 1, &[1, 2, 3, 4]);
        let mut rgba = vec![0; 64];
        decode_png(&png, &mut rgba).unwrap();
        assert_eq!(rgba, [1, 2, 3, 4]);
    }

    #[test]
    fn truncated_data_is_an_error() {
        let png = encode(ColorType::Rgb, 4, 4, &[7; 48]);
        assert!(decode_png(&png[..png.len() - 20], &mut Vec::new()).is_err());
    }
}
