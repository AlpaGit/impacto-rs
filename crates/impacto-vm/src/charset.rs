//! Glyph table of STEINS;GATE 0: glyph index (as stored in SC3 strings) to readable text.
//!
//! The font (`font_a.dds` then `font_b.dds` in `system.mpk`) is a grid of 64 x 125 cells of
//! 48 px. `charset_sg0.txt` gives one character per cell. It starts from impacto's
//! CHAOS;CHILD LOVE CHU CHU table (`profiles/cclcc/charset.lua`), whose Japanese part matches
//! SG0 exactly, and was corrected cell by cell against the font of the Steam version: SG0
//! draws other symbols in the 0x64-0x7F, 0xE0-0xE3, 0x100-0x172 and 0x1D00-0x1D10 ranges
//! (é ü ë ö at 0x10A, 0x10E, 0x10F, 0x131). A French fan patch replaces the filler cells
//! 0x118-0x138 with French letters (à â ç... « »), which the table also gives: the original
//! scripts never use those cells, so one table reads both.
//!
//! The text is meant to be read, not to identify glyphs: fullwidth ASCII forms, which the
//! English and French text use for every Latin letter, are given as ASCII, and the ideographic
//! space used between words as a plain space. Blank or filler cells are U+FFFD. A few cells
//! hold two half-width katakana; the file stores them as private-use characters that
//! [`LIGATURES`] spells out.

use std::fmt;

/// Cells in the font.
pub const GLYPH_COUNT: usize = 8000;

static TABLE: [char; GLYPH_COUNT] = decode_table(include_str!("charset_sg0.txt"));

/// Cells drawn as two characters, stored in the table as U+E000 + index.
const LIGATURES: [&str; 14] = [
    "18", "ｷﾀ", "ｷﾞ", "ｮｴ", "ｶｴ", "ﾚ", "ﾊﾊ", "ｱｯ", "ﾏﾀ", "ﾞｰ", "ﾁﾝ", "ｵﾜ", "ｷﾘ", "ｯ",
];

const LIGATURE_BASE: u32 = 0xE000;

/// Text of one glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Char(char),
    Str(&'static str),
}

impl fmt::Display for Glyph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Glyph::Char(c) => fmt::Write::write_char(f, *c),
            Glyph::Str(s) => f.write_str(s),
        }
    }
}

/// The text of glyph `index`, or `None` past the end of the font.
pub fn glyph(index: u16) -> Option<Glyph> {
    let c = *TABLE.get(usize::from(index))?;
    let ligature = (c as u32)
        .checked_sub(LIGATURE_BASE)
        .and_then(|i| LIGATURES.get(i as usize));
    Some(match ligature {
        Some(s) => Glyph::Str(s),
        None => Glyph::Char(c),
    })
}

/// Decodes the UTF-8 table at compile time: a malformed file or a wrong length fails the build.
const fn decode_table(text: &str) -> [char; GLYPH_COUNT] {
    let b = text.as_bytes();
    let mut out = ['\u{FFFD}'; GLYPH_COUNT];
    let mut i = 0;
    let mut n = 0;
    while i < b.len() {
        let lead = b[i] as u32;
        let (len, init) = if lead < 0x80 {
            (1, lead)
        } else if lead >> 5 == 0b110 {
            (2, lead & 0x1F)
        } else if lead >> 4 == 0b1110 {
            (3, lead & 0x0F)
        } else {
            (4, lead & 0x07)
        };
        let mut cp = init;
        let mut k = 1;
        while k < len {
            cp = cp << 6 | (b[i + k] as u32 & 0x3F);
            k += 1;
        }
        out[n] = match char::from_u32(cp) {
            Some(c) => c,
            None => panic!("charset_sg0.txt is not valid UTF-8"),
        };
        n += 1;
        i += len;
    }
    assert!(
        n == GLYPH_COUNT,
        "charset_sg0.txt must hold exactly one character per cell"
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(indices: &[u16]) -> String {
        indices
            .iter()
            .map(|&i| glyph(i).unwrap().to_string())
            .collect()
    }

    #[test]
    fn reads_latin_text_as_ascii() {
        // "Okarin?" as the English script stores it: fullwidth letters, then a fullwidth "?".
        assert_eq!(text(&[0x98, 0xAE, 0xA4, 0xB5, 0xAC, 0xB1, 0xC4]), "Okarin?");
        assert_eq!(text(&[0x3F, 0x00]), "  ");
    }

    #[test]
    fn reads_the_french_patch_letters() {
        assert_eq!(
            text(&[0x10A, 0x118, 0x11A, 0x125, 0x126, 0x134, 0x135]),
            "éàçÇÉ«»"
        );
    }

    #[test]
    fn reads_japanese_and_ligatures() {
        // セーブ, then the "(ｷﾘｯ" of the phone mails.
        assert_eq!(text(&[0x23B, 0xE5, 0x255]), "セーブ");
        assert_eq!(text(&[0x1D0E, 0x1D0F]), "ｷﾘｯ");
        assert_eq!(glyph(GLYPH_COUNT as u16), None);
    }
}
