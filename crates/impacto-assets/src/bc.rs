//! BC1 (DXT1) and BC3 (DXT5) decoding, block by block, straight into the output rows.
//!
//! Same arithmetic as squish, which impacto uses: 5- and 6-bit endpoints widened by bit
//! replication, thirds and sevenths rounded down.

use crate::dds::BcFormat;

/// Decodes `width`-pixel-wide rows of `format` blocks into `out` (RGBA8, packed rows).
///
/// `out` is `width * height * 4` bytes, `height` being its row count, and `blocks` holds at
/// least `ceil(width / 4) * ceil(height / 4)` blocks, which [`crate::dds::Dds::parse`] and the caller guarantee.
pub(crate) fn decode(format: BcFormat, width: usize, blocks: &[u8], out: &mut [u8]) {
    let block_bytes = format.block_bytes();
    let blocks_wide = width.div_ceil(4);
    let row_bytes = width * 4;
    let block_row_bytes = blocks_wide * block_bytes;
    // Four rows of output per row of blocks; the last may have fewer than four.
    for (band, block_row) in out
        .chunks_mut(row_bytes * 4)
        .zip(blocks.chunks_exact(block_row_bytes))
    {
        let rows = band.len() / row_bytes;
        for (bx, block) in block_row.chunks_exact(block_bytes).enumerate() {
            let pixels = match format {
                BcFormat::Bc1 => decode_bc1(block),
                BcFormat::Bc3 => decode_bc3(block),
            };
            let x = bx * 4;
            let cols = (width - x).min(4);
            for (y, line) in pixels.chunks_exact(16).take(rows).enumerate() {
                let start = y * row_bytes + x * 4;
                band[start..start + cols * 4].copy_from_slice(&line[..cols * 4]);
            }
        }
    }
}

/// The 16 pixels of a BC1 block, row by row, as RGBA.
fn decode_bc1(block: &[u8]) -> [u8; 64] {
    let palette = color_palette(block, true);
    expand_indices(
        u32::from_le_bytes([block[4], block[5], block[6], block[7]]),
        &palette,
    )
}

/// The 16 pixels of a BC3 block: an alpha block then a 4-color BC1-style color block.
fn decode_bc3(block: &[u8]) -> [u8; 64] {
    let palette = color_palette(&block[8..16], false);
    let mut pixels = expand_indices(
        u32::from_le_bytes([block[12], block[13], block[14], block[15]]),
        &palette,
    );

    let (a0, a1) = (u32::from(block[0]), u32::from(block[1]));
    let mut alphas = [0u8; 8];
    alphas[0] = block[0];
    alphas[1] = block[1];
    if a0 > a1 {
        for (i, alpha) in (1u32..).zip(&mut alphas[2..]) {
            // Both weights sum to 7 and the endpoints are at most 255: the result fits u8.
            *alpha = (((7 - i) * a0 + i * a1) / 7) as u8;
        }
    } else {
        for (i, alpha) in (1u32..).zip(&mut alphas[2..6]) {
            *alpha = (((5 - i) * a0 + i * a1) / 5) as u8;
        }
        alphas[6] = 0;
        alphas[7] = 255;
    }
    let mut bits = [0u8; 8];
    bits[..6].copy_from_slice(&block[2..8]);
    let indices = u64::from_le_bytes(bits);
    for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
        pixel[3] = alphas[((indices >> (3 * i)) & 7) as usize];
    }
    pixels
}

/// The four colors of a BC1 color block. With `allow_transparent`, endpoints in
/// non-decreasing order select the 3-color mode whose fourth entry is transparent black.
fn color_palette(block: &[u8], allow_transparent: bool) -> [[u8; 4]; 4] {
    let c0 = u16::from_le_bytes([block[0], block[1]]);
    let c1 = u16::from_le_bytes([block[2], block[3]]);
    let (p0, p1) = (rgb565(c0), rgb565(c1));
    let mix = |w0: u16, w1: u16, div: u16| -> [u8; 4] {
        let channel = |i: usize| ((w0 * u16::from(p0[i]) + w1 * u16::from(p1[i])) / div) as u8;
        [channel(0), channel(1), channel(2), 255]
    };
    if c0 > c1 || !allow_transparent {
        [p0, p1, mix(2, 1, 3), mix(1, 2, 3)]
    } else {
        [p0, p1, mix(1, 1, 2), [0, 0, 0, 0]]
    }
}

fn rgb565(c: u16) -> [u8; 4] {
    let r = ((c >> 11) & 0x1f) as u8;
    let g = ((c >> 5) & 0x3f) as u8;
    let b = (c & 0x1f) as u8;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
        255,
    ]
}

fn expand_indices(indices: u32, palette: &[[u8; 4]; 4]) -> [u8; 64] {
    let mut pixels = [0u8; 64];
    for (i, pixel) in pixels.chunks_exact_mut(4).enumerate() {
        pixel.copy_from_slice(&palette[((indices >> (2 * i)) & 3) as usize]);
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: u16 = 0xf800;
    const BLUE: u16 = 0x001f;

    fn bc1_block(c0: u16, c1: u16, indices: u32) -> [u8; 8] {
        let mut block = [0u8; 8];
        block[..2].copy_from_slice(&c0.to_le_bytes());
        block[2..4].copy_from_slice(&c1.to_le_bytes());
        block[4..].copy_from_slice(&indices.to_le_bytes());
        block
    }

    fn pixel(pixels: &[u8; 64], i: usize) -> [u8; 4] {
        pixels[i * 4..i * 4 + 4].try_into().unwrap()
    }

    #[test]
    fn bc1_four_color_mode_interpolates_thirds() {
        // Pixels 0..4 use indices 0, 1, 2, 3.
        let pixels = decode_bc1(&bc1_block(RED, BLUE, 0b11_10_01_00));
        assert_eq!(pixel(&pixels, 0), [255, 0, 0, 255]);
        assert_eq!(pixel(&pixels, 1), [0, 0, 255, 255]);
        assert_eq!(pixel(&pixels, 2), [170, 0, 85, 255]);
        assert_eq!(pixel(&pixels, 3), [85, 0, 170, 255]);
        assert_eq!(pixel(&pixels, 15), [255, 0, 0, 255]);
    }

    #[test]
    fn bc1_three_color_mode_has_transparent_black() {
        let pixels = decode_bc1(&bc1_block(BLUE, RED, 0b11_10_00));
        assert_eq!(pixel(&pixels, 1), [127, 0, 127, 255]);
        assert_eq!(pixel(&pixels, 2), [0, 0, 0, 0]);
    }

    #[test]
    fn bc3_decodes_both_alpha_modes_and_ignores_color_order() {
        let mut block = [0u8; 16];
        // Alpha 255 down to 0 in 7 steps; pixel 1 takes index 2 (6/7 * 255).
        block[0] = 255;
        block[1] = 0;
        block[2] = 0b0001_0000;
        // Color endpoints in "3-color" order still give 4 colors in BC3.
        block[8..].copy_from_slice(&bc1_block(BLUE, RED, 0b11_00_00));
        let pixels = decode_bc3(&block);
        assert_eq!(pixel(&pixels, 0), [0, 0, 255, 255]);
        assert_eq!(pixel(&pixels, 1), [0, 0, 255, 218]);
        assert_eq!(pixel(&pixels, 2), [170, 0, 85, 255]);

        // Alpha 0..100 in 5 steps, index 6 is 0 and 7 is 255.
        block[0] = 0;
        block[1] = 100;
        block[2..8].copy_from_slice(&[0b11_110_010, 0b1, 0, 0, 0, 0]);
        let pixels = decode_bc3(&block);
        assert_eq!(pixel(&pixels, 0)[3], 20);
        assert_eq!(pixel(&pixels, 1)[3], 0);
        assert_eq!(pixel(&pixels, 2)[3], 255);
    }

    #[test]
    fn decode_places_blocks_and_clips_partial_ones() {
        // 5x5 image: 2x2 blocks; block (1, 0) is blue, the others red.
        let mut blocks = Vec::new();
        for color in [RED, BLUE, RED, RED] {
            blocks.extend_from_slice(&bc1_block(color, 0, 0));
        }
        let mut out = vec![0u8; 5 * 5 * 4];
        decode(BcFormat::Bc1, 5, &blocks, &mut out);
        let at = |x: usize, y: usize| &out[(y * 5 + x) * 4..(y * 5 + x) * 4 + 4];
        assert_eq!(at(3, 3), [255, 0, 0, 255]);
        assert_eq!(at(4, 0), [0, 0, 255, 255]);
        assert_eq!(at(4, 3), [0, 0, 255, 255]);
        assert_eq!(at(4, 4), [255, 0, 0, 255]);
        assert_eq!(at(0, 4), [255, 0, 0, 255]);
    }
}
