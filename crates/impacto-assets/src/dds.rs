//! DDS textures with BC1 (DXT1) or BC3 (DXT5) compression, the only kinds STEINS;GATE 0 has.
//!
//! [`Dds::parse`] borrows the file's bytes and gives each mipmap level's raw blocks, ready
//! for a GPU that samples BC textures; [`Dds::decode_into`] decodes the full-size level to
//! RGBA8 for one that cannot (Mali on Android, WebGL).

use crate::bc;
use crate::image::{ImageError, RgbaImage};

const MAGIC: &[u8; 4] = b"DDS ";
const HEADER_LEN: usize = 4 + 124;
const FLAG_MIPMAP_COUNT: u32 = 0x2_0000;
const FLAG_DEPTH: u32 = 0x80_0000;
const PF_FOURCC: u32 = 0x4;
const CAPS2_CUBEMAP: u32 = 0x200;
const CAPS2_VOLUME: u32 = 0x20_0000;

/// Block compression of a texture; a block covers 4 by 4 pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BcFormat {
    /// DXT1: RGB with an optional 1-bit alpha, 8 bytes per block.
    Bc1,
    /// DXT5: RGB plus interpolated alpha, 16 bytes per block.
    Bc3,
}

impl BcFormat {
    pub const fn block_bytes(self) -> usize {
        match self {
            Self::Bc1 => 8,
            Self::Bc3 => 16,
        }
    }
}

/// A parsed DDS file, borrowing its bytes.
#[derive(Debug, Clone, Copy)]
pub struct Dds<'a> {
    width: u32,
    height: u32,
    format: BcFormat,
    mip_count: u32,
    /// Texture data of every level, starting right after the header.
    data: &'a [u8],
}

/// One mipmap level: its size in pixels and its blocks, row by row.
#[derive(Debug, Clone, Copy)]
pub struct MipLevel<'a> {
    pub width: u32,
    pub height: u32,
    /// `ceil(width / 4)` blocks per row.
    pub blocks_wide: u32,
    /// `ceil(height / 4)` rows of blocks.
    pub blocks_high: u32,
    /// `blocks_wide * blocks_high * block_bytes` bytes.
    pub data: &'a [u8],
}

impl MipLevel<'_> {
    /// Bytes from one row of blocks to the next, as a texture upload asks for it.
    pub fn bytes_per_row(&self, format: BcFormat) -> usize {
        self.blocks_wide as usize * format.block_bytes()
    }
}

impl<'a> Dds<'a> {
    /// Reads the header and checks that the data holds every mipmap level it announces.
    ///
    /// # Errors
    /// [`ImageError::NotDds`] without the `DDS ` magic, [`ImageError::BadDdsHeader`] for an
    /// inconsistent header, [`ImageError::UnsupportedDds`] for anything but a plain 2D DXT1 or
    /// DXT5 texture, and [`ImageError::DdsTruncated`] when data is missing.
    pub fn parse(file: &'a [u8]) -> Result<Self, ImageError> {
        if file.len() < 4 || &file[..4] != MAGIC {
            return Err(ImageError::NotDds);
        }
        if file.len() < HEADER_LEN {
            return Err(ImageError::BadDdsHeader("shorter than the 128-byte header"));
        }
        let field = |offset: usize| u32_at(file, 4 + offset);
        if field(0) != 124 {
            return Err(ImageError::BadDdsHeader("header size is not 124"));
        }
        let flags = field(4);
        let (height, width) = (field(8), field(12));
        if width == 0 || height == 0 {
            return Err(ImageError::BadDdsHeader("zero width or height"));
        }
        let pf_flags = field(76);
        let fourcc = [file[84], file[85], file[86], file[87]];
        let rgb_bits = field(84);
        let caps2 = field(108);
        let format = match (pf_flags & PF_FOURCC != 0, &fourcc) {
            (true, b"DXT1") => BcFormat::Bc1,
            (true, b"DXT5") => BcFormat::Bc3,
            _ => {
                return Err(ImageError::UnsupportedDds {
                    flags: pf_flags,
                    fourcc,
                    rgb_bits,
                });
            }
        };
        if flags & FLAG_DEPTH != 0 || caps2 & (CAPS2_CUBEMAP | CAPS2_VOLUME) != 0 {
            return Err(ImageError::BadDdsHeader(
                "cube maps and volume textures are not supported",
            ));
        }
        let max_levels = 32 - width.max(height).leading_zeros();
        let mip_count = match field(24) {
            count if flags & FLAG_MIPMAP_COUNT != 0 && count > 0 => count,
            _ => 1,
        };
        if mip_count > max_levels {
            return Err(ImageError::BadDdsHeader(
                "more mipmap levels than the size allows",
            ));
        }

        let dds = Self {
            width,
            height,
            format,
            mip_count,
            data: &file[HEADER_LEN..],
        };
        // Each level is at most a quarter of the one before, so the total fits in usize
        // whenever the full-size level does: checked arithmetic on that one is enough.
        let needed = (0..mip_count).try_fold(0usize, |total, level| {
            total.checked_add(dds.level_len(level)?)
        });
        match needed {
            Some(needed) if needed <= dds.data.len() => Ok(dds),
            Some(needed) => Err(ImageError::DdsTruncated {
                needed,
                available: dds.data.len(),
            }),
            None => Err(ImageError::TooLarge { width, height }),
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn format(&self) -> BcFormat {
        self.format
    }

    /// Number of mipmap levels, at least 1.
    pub fn mip_count(&self) -> u32 {
        self.mip_count
    }

    /// The mipmap level `index` (0 is full size), or `None` past the last one.
    pub fn level(&self, index: u32) -> Option<MipLevel<'a>> {
        self.levels().nth(index as usize)
    }

    /// Every mipmap level, from full size down.
    pub fn levels(&self) -> impl Iterator<Item = MipLevel<'a>> + use<'a> {
        let this = *self;
        let mut offset = 0;
        (0..this.mip_count).map(move |level| {
            let (width, height) = this.level_size(level);
            // INVARIANT: `parse` checked that every level fits in `data`, so neither the
            // length nor the slice can fail.
            let len = this.level_len(level).unwrap_or(0);
            let data = &this.data[offset..offset + len];
            offset += len;
            MipLevel {
                width,
                height,
                blocks_wide: width.div_ceil(4),
                blocks_high: height.div_ceil(4),
                data,
            }
        })
    }

    /// Decodes the full-size level into `out` as RGBA8.
    ///
    /// # Errors
    /// [`ImageError::TooLarge`] when the image does not fit in memory.
    pub fn decode_into(&self, out: &mut RgbaImage) -> Result<(), ImageError> {
        let pixels = out.resize(self.width, self.height)?;
        bc::decode(self.format, self.width as usize, self.data, pixels);
        Ok(())
    }

    /// Decodes the full-size level into a new RGBA8 image.
    ///
    /// # Errors
    /// As [`Self::decode_into`].
    pub fn decode(&self) -> Result<RgbaImage, ImageError> {
        let mut image = RgbaImage::new();
        self.decode_into(&mut image)?;
        Ok(image)
    }

    fn level_size(&self, level: u32) -> (u32, u32) {
        ((self.width >> level).max(1), (self.height >> level).max(1))
    }

    fn level_len(&self, level: u32) -> Option<usize> {
        let (width, height) = self.level_size(level);
        (width.div_ceil(4) as usize)
            .checked_mul(height.div_ceil(4) as usize)?
            .checked_mul(self.format.block_bytes())
    }
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let mut le = [0u8; 4];
    le.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(le)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A DDS file the way SG0's are written, with `data` after the header.
    pub(crate) fn build(
        width: u32,
        height: u32,
        fourcc: &[u8; 4],
        mips: u32,
        data: &[u8],
    ) -> Vec<u8> {
        let mut out = vec![0u8; HEADER_LEN];
        out[..4].copy_from_slice(MAGIC);
        let mut put = |offset: usize, value: u32| {
            out[4 + offset..8 + offset].copy_from_slice(&value.to_le_bytes());
        };
        put(0, 124);
        put(4, 0x1007 | if mips > 0 { FLAG_MIPMAP_COUNT } else { 0 });
        put(8, height);
        put(12, width);
        put(24, mips);
        put(72, 32);
        put(76, PF_FOURCC);
        out[84..88].copy_from_slice(fourcc);
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn lists_mipmap_levels_with_their_blocks() {
        // 8x4 BC3: levels of 8x4 (2 blocks), 4x2 (1), 2x1 (1), 1x1 would be a fourth.
        let data: Vec<u8> = (0..4 * 16).map(|i| i as u8).collect();
        let file = build(8, 4, b"DXT5", 3, &data);
        let dds = Dds::parse(&file).unwrap();
        assert_eq!(dds.format(), BcFormat::Bc3);
        let levels: Vec<_> = dds
            .levels()
            .map(|l| (l.width, l.height, l.blocks_wide, l.data.len(), l.data[0]))
            .collect();
        assert_eq!(
            levels,
            [(8, 4, 2, 32, 0), (4, 2, 1, 16, 32), (2, 1, 1, 16, 48)]
        );
        assert_eq!(dds.level(1).unwrap().bytes_per_row(dds.format()), 16);
        assert!(dds.level(3).is_none());
    }

    #[test]
    fn rejects_missing_data_and_other_formats() {
        let short = build(8, 8, b"DXT1", 0, &[0; 31]);
        assert!(matches!(
            Dds::parse(&short),
            Err(ImageError::DdsTruncated {
                needed: 32,
                available: 31
            })
        ));
        let dxt3 = build(4, 4, b"DXT3", 0, &[0; 16]);
        assert!(matches!(
            Dds::parse(&dxt3),
            Err(ImageError::UnsupportedDds { fourcc, .. }) if &fourcc == b"DXT3"
        ));
        let too_many_levels = build(4, 4, b"DXT1", 4, &[0; 64]);
        assert!(matches!(
            Dds::parse(&too_many_levels),
            Err(ImageError::BadDdsHeader(_))
        ));
        assert!(matches!(Dds::parse(b"\x89PNG"), Err(ImageError::NotDds)));
    }
}
