//! The DDS (DXT1/DXT5) sheets of `system.mpk`: interface pictures and the game font.

use anyhow::{Result, ensure};
use impacto_assets::{BcFormat, Dds, RgbaImage};

use super::{Asset, Blocks, Image, Rect, premultiply};
use crate::font;

/// Decodes the part `rect` of a sheet, premultiplied. The sheet is decoded whole by
/// `impacto-assets` into `image`, whose buffer then holds the part at its start: no other
/// allocation once the buffer is large enough.
pub fn crop(bytes: &[u8], [x, y, width, height]: Rect, mut image: RgbaImage) -> Result<Image> {
    let dds = Dds::parse(bytes)?;
    ensure!(
        x.checked_add(width).is_some_and(|r| r <= dds.width())
            && y.checked_add(height).is_some_and(|b| b <= dds.height()),
        "{width}x{height} at ({x}, {y}) is outside the {}x{} sheet",
        dds.width(),
        dds.height()
    );
    dds.decode_into(&mut image)?;
    let stride = dds.width() as usize * 4;
    let row = width as usize * 4;
    let pixels = image.pixels_mut();
    for line in 0..height as usize {
        let from = (y as usize + line) * stride + x as usize * 4;
        // Rows move towards the start, never over a row still to be read.
        pixels.copy_within(from..from + row, line * row);
    }
    let opaque = premultiply(&mut pixels[..row * height as usize]);
    Ok(Image {
        rgba: image,
        width,
        height,
        opaque,
    })
}

/// A whole sheet: its first level's GPU blocks as they are in the file when `raw` (the GPU
/// samples BC itself), else decoded and premultiplied. Gives the file's buffer back when it
/// is not kept.
pub fn sheet(bytes: Vec<u8>, raw: bool, image: RgbaImage) -> Result<(Asset, Option<Vec<u8>>)> {
    if !raw {
        let dds = Dds::parse(&bytes)?;
        let rect = [0, 0, dds.width(), dds.height()];
        let image = crop(&bytes, rect, image)?;
        return Ok((Asset::Image(image), Some(bytes)));
    }
    let (format, width, height, range) = {
        let dds = Dds::parse(&bytes)?;
        let level = dds
            .level(0)
            .ok_or_else(|| anyhow::anyhow!("the sheet has no image"))?;
        // Where the level lies in the file, kept whole: no copy of its few megabytes.
        let start = level.data.as_ptr() as usize - bytes.as_ptr() as usize;
        (
            dds.format(),
            level.width,
            level.height,
            start..start + level.data.len(),
        )
    };
    let blocks = Blocks {
        format,
        width,
        height,
        range,
        file: bytes,
    };
    Ok((Asset::Blocks(blocks), None))
}

/// Decodes a sheet of the font. Its glyphs are white: only their alpha matters, which this
/// decodes alone, one byte per pixel, straight from the DXT5 alpha blocks. Decoding to RGBA
/// first would take 4 times the memory (50 MB for `font_a.dds`) to throw 3 bytes in 4 away.
pub fn font_sheet(bytes: &[u8], first_row: u32) -> Result<font::Sheet> {
    let dds = Dds::parse(bytes)?;
    ensure!(
        dds.format() == BcFormat::Bc3,
        "the font is expected in DXT5, not {:?}",
        dds.format()
    );
    let level = dds
        .level(0)
        .ok_or_else(|| anyhow::anyhow!("the font sheet has no image"))?;
    let (width, height) = (level.width as usize, level.height as usize);
    // Built once per sheet, then uploaded and dropped.
    let mut coverage = vec![0u8; width * height];
    for (b, block) in level.data.chunks_exact(16).enumerate() {
        let (bx, by) = (
            b % level.blocks_wide as usize * 4,
            b / level.blocks_wide as usize * 4,
        );
        let alphas = alpha_block(block);
        for (dy, row) in alphas.chunks_exact(4).enumerate() {
            let y = by + dy;
            if y >= height {
                break;
            }
            let n = 4.min(width - bx);
            let at = y * width + bx;
            coverage[at..at + n].copy_from_slice(&row[..n]);
        }
    }
    let (first_cell, ink) = font::measure(&coverage, level.width, level.height, first_row);
    Ok(font::Sheet {
        coverage,
        width: level.width,
        height: level.height,
        first_row,
        first_cell,
        ink,
    })
}

/// The 16 alphas of a DXT5 block (its first 8 bytes), row by row; the same interpolation as
/// `impacto-assets`.
fn alpha_block(block: &[u8]) -> [u8; 16] {
    let (a0, a1) = (u32::from(block[0]), u32::from(block[1]));
    let mut palette = [0u8; 8];
    palette[0] = block[0];
    palette[1] = block[1];
    if a0 > a1 {
        for (i, alpha) in (1u32..).zip(&mut palette[2..]) {
            // Weights sum to 7, endpoints are at most 255: the result fits a u8.
            *alpha = (((7 - i) * a0 + i * a1) / 7) as u8;
        }
    } else {
        for (i, alpha) in (1u32..).zip(&mut palette[2..6]) {
            *alpha = (((5 - i) * a0 + i * a1) / 5) as u8;
        }
        palette[7] = 255;
    }
    let mut bits = [0u8; 8];
    bits[..6].copy_from_slice(&block[2..8]);
    let indices = u64::from_le_bytes(bits);
    std::array::from_fn(|i| palette[((indices >> (3 * i)) & 7) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A DXT5 block whose 16 pixels use alpha indices `index(i)`.
    fn block(a0: u8, a1: u8, index: impl Fn(usize) -> u64) -> [u8; 16] {
        let bits = (0..16).fold(0u64, |acc, i| acc | index(i) << (3 * i));
        let mut b = [0u8; 16];
        b[0] = a0;
        b[1] = a1;
        b[2..8].copy_from_slice(&bits.to_le_bytes()[..6]);
        b
    }

    #[test]
    fn eight_alpha_mode_interpolates_between_endpoints() {
        let alphas = alpha_block(&block(255, 0, |i| (i % 8) as u64));
        assert_eq!(alphas[..8], [255, 0, 218, 182, 145, 109, 72, 36]);
    }

    #[test]
    fn six_alpha_mode_has_transparent_and_opaque_entries() {
        let alphas = alpha_block(&block(0, 255, |i| (i % 8) as u64));
        assert_eq!(alphas[..8], [0, 255, 51, 102, 153, 204, 0, 255]);
    }

    #[test]
    fn alphas_match_impacto_assets_rgba_decoding() {
        // A 4x4 DXT5 DDS: header then one block with varied indices.
        let data = block(200, 30, |i| (i * 5 % 8) as u64);
        let mut file = vec![0u8; 128];
        file[..4].copy_from_slice(b"DDS ");
        let put = |file: &mut Vec<u8>, at: usize, v: u32| {
            file[at..at + 4].copy_from_slice(&v.to_le_bytes());
        };
        put(&mut file, 4, 124);
        put(&mut file, 8, 0x1007);
        put(&mut file, 12, 4);
        put(&mut file, 16, 4);
        put(&mut file, 76, 32);
        put(&mut file, 80, 4);
        file[84..88].copy_from_slice(b"DXT5");
        file.extend_from_slice(&data);
        let rgba = Dds::parse(&file).unwrap().decode().unwrap();
        let expected: Vec<u8> = rgba.pixels().chunks_exact(4).map(|p| p[3]).collect();
        assert_eq!(alpha_block(&data).to_vec(), expected);
    }
}
