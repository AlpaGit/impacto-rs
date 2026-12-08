//! Table of extra voices (`_extra_voices.tsv`, `FileId(19999)` in `Archive::VOICE`) for
//! unvoiced dialogue lines and narration/inner thoughts.
//!
//! Format (UTF-8, LF, sorted by strictly increasing `(script_id, line)`):
//! ```text
//! sg0-extra-voices 1
//! <script_id>\t<line>\t<voice_file_id>\t<speaker_slot>
//! ```
//! - `script_id`: `FileId` (`u32`) of the `.scx` script in `script.mpk` (`Line.script.0`).
//! - `line`: string index (`u16`) within the script (`Line.line`).
//! - `voice_file_id`: `FileId` (`u32`) of the `.ogg` in `Archive::VOICE` (`20000+`).
//! - `speaker_slot`: `-1` for narration (controlled by master `voice_volume` alone, ignoring
//!   per-character mute switches), or `0..=31` for a game character slot.

use anyhow::{Context, Result, bail, ensure};

use crate::assets::FileId;

/// Reserved `FileId` of `_extra_voices.tsv` inside `Archive::VOICE`.
pub const EXTRA_VOICES_FILE_ID: FileId = FileId(19_999);
/// Archive entry name of the extra voices table.
#[cfg(any(not(any(target_os = "android", target_arch = "wasm32")), test))]
pub const EXTRA_VOICES_NAME: &str = "_extra_voices.tsv";
const HEADER: &str = "sg0-extra-voices 1";

/// One entry mapping an originally unvoiced script line `(script_id, line)` to an extra
/// voice file in `Archive::VOICE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtraVoice {
    pub script_id: u32,
    pub line: u16,
    pub file_id: FileId,
    /// `-1` for narration, or `0..=31` for a game character slot.
    pub speaker: i32,
}

/// Sorted table of extra voices, searched by binary search with zero allocation on hot paths.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ExtraVoices {
    entries: Vec<ExtraVoice>,
}

impl ExtraVoices {
    /// Parses and strictly validates an `_extra_voices.tsv` table.
    ///
    /// # Errors
    /// Bad header, malformed line, out-of-range speaker slot, reserved file id, or keys not
    /// strictly increasing by `(script_id, line)`.
    pub fn parse(text: &str) -> Result<Self> {
        let mut lines = text.lines();
        ensure!(
            lines.next() == Some(HEADER),
            "not an extra voices table (expected \"{HEADER}\" on the first line)"
        );
        let mut entries: Vec<ExtraVoice> = Vec::new();
        for line in lines.filter(|l| !l.is_empty()) {
            let bad = || format!("malformed extra voices line {line:?}");
            let mut fields = line.split('\t');
            let mut field = || fields.next().with_context(bad);
            let script_id: u32 = field()?.parse().with_context(bad)?;
            let line_id: u16 = field()?.parse().with_context(bad)?;
            let file_id = FileId(field()?.parse().with_context(bad)?);
            let speaker: i32 = field()?.parse().with_context(bad)?;
            ensure!(fields.next().is_none(), "{}", bad());
            ensure!(
                file_id != EXTRA_VOICES_FILE_ID,
                "extra voice line {line:?} references reserved table id {}",
                EXTRA_VOICES_FILE_ID.0
            );
            ensure!(
                speaker == -1 || (0..=31).contains(&speaker),
                "invalid speaker slot {speaker} in {line:?}"
            );
            if let Some(prev) = entries.last()
                && (prev.script_id, prev.line) >= (script_id, line_id)
            {
                bail!("extra voices keys are not strictly increasing at ({script_id}, {line_id})");
            }
            entries.push(ExtraVoice {
                script_id,
                line: line_id,
                file_id,
                speaker,
            });
        }
        Ok(Self { entries })
    }

    /// Looks up an extra voice for `(script_id, line)` in O(log N) without allocating.
    pub fn lookup(&self, script_id: u32, line: u16) -> Option<ExtraVoice> {
        let idx = self
            .entries
            .binary_search_by_key(&(script_id, line), |e| (e.script_id, e.line))
            .ok()?;
        Some(self.entries[idx])
    }

    /// Clears all loaded entries (e.g. when switching to a voice track without extra voices).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    #[cfg(any(not(any(target_os = "android", target_arch = "wasm32")), test))]
    pub fn entries(&self) -> &[ExtraVoice] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sorted_table_and_looks_up_by_script_and_line() {
        let text = "\
sg0-extra-voices 1
16\t4\t20000\t-1
16\t12\t20001\t3
42\t0\t20002\t31
";
        let table = ExtraVoices::parse(text).unwrap();
        assert_eq!(table.len(), 3);
        assert_eq!(
            table.lookup(16, 4),
            Some(ExtraVoice {
                script_id: 16,
                line: 4,
                file_id: FileId(20_000),
                speaker: -1,
            })
        );
        assert_eq!(
            table.lookup(16, 12),
            Some(ExtraVoice {
                script_id: 16,
                line: 12,
                file_id: FileId(20_001),
                speaker: 3,
            })
        );
        assert_eq!(
            table.lookup(42, 0),
            Some(ExtraVoice {
                script_id: 42,
                line: 0,
                file_id: FileId(20_002),
                speaker: 31,
            })
        );
        assert_eq!(table.lookup(16, 5), None);
        assert_eq!(table.lookup(99, 0), None);
    }

    #[test]
    fn rejects_bad_header_unsorted_duplicates_extra_fields_and_invalid_speaker() {
        assert!(ExtraVoices::parse("bad-header\n").is_err());
        // Duplicate (script_id, line).
        assert!(
            ExtraVoices::parse("sg0-extra-voices 1\n10\t1\t20000\t-1\n10\t1\t20001\t-1\n").is_err()
        );
        // Unsorted keys.
        assert!(
            ExtraVoices::parse("sg0-extra-voices 1\n10\t2\t20000\t-1\n10\t1\t20001\t-1\n").is_err()
        );
        // Too few or too many columns.
        assert!(ExtraVoices::parse("sg0-extra-voices 1\n10\t1\t20000\n").is_err());
        assert!(ExtraVoices::parse("sg0-extra-voices 1\n10\t1\t20000\t-1\textra\n").is_err());
        // Invalid speaker slot.
        assert!(ExtraVoices::parse("sg0-extra-voices 1\n10\t1\t20000\t-2\n").is_err());
        assert!(ExtraVoices::parse("sg0-extra-voices 1\n10\t1\t20000\t32\n").is_err());
        // Reserved table file id.
        assert!(ExtraVoices::parse("sg0-extra-voices 1\n10\t1\t19999\t-1\n").is_err());
    }
}
