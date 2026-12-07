//! `wavtable.dat` (`system.mpk`, file 29): the mouth shapes of every voice file.
//!
//! The name suggests a sound table; it is the lip-sync data of the 14 847 files of
//! `voice.mpk`. `VoiceTableLoad` loads it whole (`Game.exe` 0x4819f0) and the character
//! renderer reads it while a voice plays (0x486fe0). Layout, big-endian as on the consoles:
//!
//! - `u16` file count, `u16` padding;
//! - per file, `u16` offset of its data in 4-byte words and `u16` length in levels;
//! - the data: one mouth level (0 closed to 3 wide open) per sixth of a second, 2 bits each,
//!   the first level in the low bits of the first byte.
//!
//! The levels follow the console voices: the PC files run at the same pace (5.85 levels per
//! second of `voice.mpk` audio, median over 394 files) but a few were trimmed differently.

use std::sync::Arc;

/// Lip-sync levels per second of voice (`Game.exe` 0x486fe0: `played * 6 / rate`).
pub const LEVELS_PER_SECOND: u64 = 6;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WavTableError {
    #[error("wavtable.dat: {len} bytes, too short for its header and {files} entries")]
    Truncated { len: usize, files: usize },
    #[error("wavtable.dat: the levels of voice {file} run past the end of the file")]
    OutOfBounds { file: u32 },
}

/// The parsed table. Holds the file as read (171 520 bytes for SG0): the levels are looked
/// up in place.
#[derive(Debug, Clone)]
pub struct LipSyncTable {
    // Shared so that the host can keep its copy of the file without a second buffer.
    data: Arc<[u8]>,
    files: usize,
}

impl LipSyncTable {
    /// Checks the header and that every entry's levels lie inside the file.
    ///
    /// # Errors
    /// [`WavTableError`] for a file too short for its entries, or an entry out of it.
    pub fn new(data: Arc<[u8]>) -> Result<Self, WavTableError> {
        let files = data
            .get(..2)
            .map_or(0, |b| usize::from(u16::from_be_bytes([b[0], b[1]])));
        let header = 4 + 4 * files;
        if data.len() < header {
            return Err(WavTableError::Truncated {
                len: data.len(),
                files,
            });
        }
        let table = Self { data, files };
        for file in 0..files {
            let (start, len) = table.entry(file);
            let end = header + 4 * start + len.div_ceil(4);
            if end > table.data.len() {
                // Lossless: below 65536 files.
                return Err(WavTableError::OutOfBounds { file: file as u32 });
            }
        }
        Ok(table)
    }

    /// Number of voice files the table covers.
    pub fn len(&self) -> usize {
        self.files
    }

    pub fn is_empty(&self) -> bool {
        self.files == 0
    }

    /// Number of levels of voice `file`, `None` past the table.
    pub fn levels(&self, file: u32) -> Option<usize> {
        let file = usize::try_from(file).ok().filter(|&f| f < self.files)?;
        Some(self.entry(file).1)
    }

    /// The mouth level (0..=3) of voice `file` after `played` frames at `rate` Hz.
    ///
    /// `Game.exe` reads without bounds: past the last level of a file it reads the next
    /// file's levels, and past the table whatever follows in memory. Here the mouth stays
    /// closed (0) instead.
    pub fn level(&self, file: u32, played: u64, rate: u32) -> u8 {
        let Some(file) = usize::try_from(file).ok().filter(|&f| f < self.files) else {
            return 0;
        };
        if rate == 0 {
            return 0;
        }
        let (start, len) = self.entry(file);
        let index = played.saturating_mul(LEVELS_PER_SECOND) / u64::from(rate);
        let Some(index) = usize::try_from(index).ok().filter(|&i| i < len) else {
            return 0;
        };
        let byte = self.data[4 + 4 * self.files + 4 * start + index / 4];
        (byte >> ((index % 4) * 2)) & 3
    }

    /// `(offset in words, length in levels)` of entry `file < self.files`.
    fn entry(&self, file: usize) -> (usize, usize) {
        let at = 4 + 4 * file;
        let d = &self.data;
        (
            usize::from(u16::from_be_bytes([d[at], d[at + 1]])),
            usize::from(u16::from_be_bytes([d[at + 2], d[at + 3]])),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two files: file 0 has 5 levels at word 0, file 1 has 2 levels at word 1.
    fn table() -> LipSyncTable {
        let mut d = vec![0, 2, 0, 0, 0, 0, 0, 5, 0, 1, 0, 2];
        // File 0: levels 1, 2, 3, 0 | 2, then padding to the word.
        d.extend_from_slice(&[0b00_11_10_01, 0b10, 0, 0]);
        // File 1: levels 3, 3.
        d.extend_from_slice(&[0b1111, 0, 0, 0]);
        LipSyncTable::new(d.into()).unwrap()
    }

    #[test]
    fn reads_two_bit_levels_low_bits_first_at_six_per_second() {
        let t = table();
        assert_eq!(t.len(), 2);
        assert_eq!(t.levels(0), Some(5));
        let at = |file, sixth: u64| t.level(file, sixth * 8000, 48_000);
        assert_eq!([0, 1, 2, 3, 4].map(|i| at(0, i)), [1, 2, 3, 0, 2]);
        // A frame before the next sixth still reads the previous level.
        assert_eq!(t.level(0, 7999, 48_000), 1);
        assert_eq!([at(1, 0), at(1, 1)], [3, 3]);
    }

    #[test]
    fn the_mouth_closes_past_a_files_levels_or_the_table() {
        let t = table();
        assert_eq!(t.level(0, 5 * 8000, 48_000), 0);
        assert_eq!(t.level(1, 2 * 8000, 48_000), 0);
        assert_eq!(t.level(2, 0, 48_000), 0);
        assert_eq!(t.level(0, 0, 0), 0);
    }

    #[test]
    fn rejects_entries_outside_the_file() {
        let d = vec![0, 1, 0, 0, 0, 0, 0, 9, 0];
        assert_eq!(
            LipSyncTable::new(d.into()).unwrap_err(),
            WavTableError::OutOfBounds { file: 0 }
        );
        assert!(matches!(
            LipSyncTable::new(vec![0, 3, 0, 0].into()),
            Err(WavTableError::Truncated { .. })
        ));
    }
}
