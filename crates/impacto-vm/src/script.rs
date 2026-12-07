//! SC3 script files (`.scx`).
//!
//! Layout, all integers little-endian: magic `SC3\0`; at 4 the offset of the string table; at
//! 8 the offset of the return table; from 12 the label table, which ends where label 0 starts.
//! Then the code, up to the string table, which holds one `u32` offset per string and ends at
//! the return table. The return table holds one `u32` address per return id and ends where
//! the string data starts (or with the file, in scripts without strings).

use std::fmt;

const MAGIC: [u8; 4] = *b"SC3\0";
const LABEL_TABLE: u32 = 12;

/// Id of a script file in `script.mpk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScriptId(pub u32);

impl fmt::Display for ScriptId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "script {}", self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScriptError {
    #[error("not an SC3 script")]
    BadMagic,
    #[error("{table} table at {offset:#x} is out of the file ({len} bytes) or misaligned")]
    BadTable {
        table: &'static str,
        offset: u32,
        len: usize,
    },
    #[error("file of {0} bytes is too large for 32-bit offsets")]
    TooLarge(usize),
}

/// A validated SC3 script. Owns its bytes, which the VM reads in place.
pub struct Script {
    data: Vec<u8>,
    labels: u32,
    strings: u32,
    returns: u32,
    string_table: u32,
    return_table: u32,
}

impl Script {
    /// Checks the header and the three tables; their entries are checked when used.
    ///
    /// # Errors
    /// [`ScriptError`] if the magic or a table does not fit the file.
    pub fn new(data: Vec<u8>) -> Result<Self, ScriptError> {
        let len = u32::try_from(data.len()).map_err(|_| ScriptError::TooLarge(data.len()))?;
        if data.len() < 16 || data[..4] != MAGIC {
            return Err(ScriptError::BadMagic);
        }
        let string_table = u32_at(&data, 4);
        let return_table = u32_at(&data, 8);
        let first_label = u32_at(&data, 12);
        let bad = |table, offset| ScriptError::BadTable {
            table,
            offset,
            len: data.len(),
        };
        if first_label < LABEL_TABLE + 4 || first_label > len || first_label % 4 != 0 {
            return Err(bad("label", first_label));
        }
        if string_table < first_label
            || string_table > return_table
            || (return_table - string_table) % 4 != 0
        {
            return Err(bad("string", string_table));
        }
        if return_table > len {
            return Err(bad("return", return_table));
        }
        let strings = (return_table - string_table) / 4;
        // The return table ends where the string data starts.
        let returns_end = (0..strings)
            .map(|i| u32_at(&data, (string_table + 4 * i) as usize))
            .filter(|&a| a >= return_table)
            .min()
            .unwrap_or(len);
        if returns_end > len {
            return Err(bad("string", string_table));
        }
        Ok(Self {
            labels: (first_label - LABEL_TABLE) / 4,
            strings,
            returns: (returns_end - return_table) / 4,
            string_table,
            return_table,
            data,
        })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// Gives the bytes back, to reuse their allocation for another script.
    pub fn into_bytes(self) -> Vec<u8> {
        self.data
    }

    pub fn label_count(&self) -> u32 {
        self.labels
    }

    pub fn string_count(&self) -> u32 {
        self.strings
    }

    pub fn return_count(&self) -> u32 {
        self.returns
    }

    /// Address of a label, if the label exists and points inside the file.
    pub fn label(&self, label: u16) -> Option<u32> {
        self.entry(LABEL_TABLE, self.labels, u32::from(label))
    }

    /// Address of a string, if the string exists and starts inside the file.
    pub fn string(&self, string: u16) -> Option<u32> {
        self.entry(self.string_table, self.strings, u32::from(string))
    }

    /// Address a return id goes back to.
    pub fn return_address(&self, id: u16) -> Option<u32> {
        self.entry(self.return_table, self.returns, u32::from(id))
    }

    /// End of the code area, where the string table starts.
    pub fn code_end(&self) -> u32 {
        self.string_table
    }

    fn len(&self) -> u32 {
        // Lossless: checked against u32 in `new`.
        self.data.len() as u32
    }

    fn entry(&self, table: u32, count: u32, index: u32) -> Option<u32> {
        if index >= count {
            return None;
        }
        let address = u32_at(&self.data, (table + index * 4) as usize);
        (address < self.len()).then_some(address)
    }
}

/// Reads a little-endian `u32`; the caller guarantees `at + 4 <= bytes.len()`.
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let mut le = [0u8; 4];
    le.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(le)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a script: `code` starts right after the label table, `labels` are offsets into
    /// `code`, `strings` are raw encoded strings (each must end with 0xFF), `returns` offsets
    /// into `code`.
    pub(crate) fn build(
        code: &[u8],
        labels: &[u32],
        strings: &[&[u8]],
        returns: &[u32],
    ) -> Vec<u8> {
        let code_start = 12 + 4 * labels.len() as u32;
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&[0; 8]);
        for label in labels {
            out.extend_from_slice(&(code_start + label).to_le_bytes());
        }
        out.extend_from_slice(code);
        let string_table = out.len() as u32;
        let return_table = string_table + 4 * strings.len() as u32;
        let mut next_string = return_table + 4 * returns.len() as u32;
        for s in strings {
            out.extend_from_slice(&next_string.to_le_bytes());
            next_string += s.len() as u32;
        }
        for r in returns {
            out.extend_from_slice(&(code_start + r).to_le_bytes());
        }
        for s in strings {
            out.extend_from_slice(s);
        }
        out[4..8].copy_from_slice(&string_table.to_le_bytes());
        out[8..12].copy_from_slice(&return_table.to_le_bytes());
        out
    }

    #[test]
    fn reads_tables() {
        let bytes = build(&[0, 6, 0, 0], &[0, 2], &[b"\x80\x01\xff"], &[2]);
        let script = Script::new(bytes).unwrap();
        assert_eq!(script.label_count(), 2);
        assert_eq!(script.label(0), Some(20));
        assert_eq!(script.label(1), Some(22));
        assert_eq!(script.label(2), None);
        assert_eq!(script.string_count(), 1);
        assert_eq!(
            &script.bytes()[script.string(0).unwrap() as usize..][..3],
            b"\x80\x01\xff"
        );
        assert_eq!(script.return_address(0), Some(22));
        assert_eq!(script.return_address(1), None);
    }

    #[test]
    fn rejects_bad_headers() {
        assert_eq!(
            Script::new(b"SC2\0aaaabbbbcccc".to_vec()).err(),
            Some(ScriptError::BadMagic)
        );
        let mut bytes = build(&[0, 0], &[0], &[], &[]);
        bytes[8] = 0xFF;
        assert!(matches!(
            Script::new(bytes),
            Err(ScriptError::BadTable {
                table: "string" | "return",
                ..
            })
        ));
    }
}
