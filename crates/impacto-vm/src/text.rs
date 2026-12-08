//! SC3 strings: glyphs (two bytes, high bit set) mixed with control codes, ended by `0xFF`
//! (port of impacto's `StringToken`).
//!
//! A dialogue line of STEINS;GATE 0 reads `01 name 02 text 03 FF`: the speaker's name between
//! `NameStart` and `LineStart`, then the text.

use std::fmt;

use crate::charset;
use crate::expr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    /// A glyph of the font, see [`charset::glyph`].
    Glyph(u16),
    LineBreak,
    NameStart,
    LineStart,
    /// Wait for the player, then go on in the same page.
    Present,
    /// Set the color to the value of the expression at this offset of the string.
    Color(usize),
    /// Wait for the player, then clear the page.
    PresentClear,
    RubyBaseStart,
    RubyTextStart,
    RubyTextEnd,
    FontSize(u16),
    PrintInParallel,
    CenterText,
    TopMargin(u16),
    LeftMargin(u16),
    HardcodedValue(u16),
    /// Evaluate the expression at this offset of the string.
    Evaluate(usize),
    UnlockTip(u16),
    Present0x18,
    /// The line goes on by itself once its voice is over, after this wait in the auto
    /// rate's units, or the auto wait for 0 (`MesMain`, 0x47C9C0). `Game.exe`'s layout
    /// (0x4673E0) reads the word big-endian; SG0's lines all give 0.
    AutoForwardSyncVoice(u16),
    AutoForward(u16),
    RubyCenterPerCharacter,
    AltLineBreak,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TextError {
    #[error("string runs past the end of the script")]
    Truncated,
    #[error("unknown control code {code:#04x} at {at} in a string")]
    UnknownCode { code: u8, at: usize },
}

/// A string inside a script. Borrowed: decoding allocates nothing.
#[derive(Clone, Copy)]
pub struct Text<'a> {
    bytes: &'a [u8],
}

impl<'a> Text<'a> {
    /// The string starting at `bytes[0]`; it ends at its `0xFF` or at the end of `bytes`.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    pub fn tokens(&self) -> Tokens<'a> {
        Tokens {
            bytes: self.bytes,
            pos: 0,
        }
    }

    /// The string's bytes, from its first through its `0xFF`, read code by code so that a
    /// `0xFF` inside an operand does not end it; up to the end of `bytes` without one, or up
    /// to a code this reader does not know. `Game.exe`'s layout (0x4673E0) reads these.
    pub fn as_bytes(&self) -> &'a [u8] {
        let mut tokens = self.tokens();
        loop {
            let start = tokens.pos;
            match tokens.read() {
                Ok(Some(_)) => {}
                // Past the 0xFF.
                Ok(None) => return &self.bytes[..tokens.pos],
                Err(TextError::Truncated) => return self.bytes,
                Err(TextError::UnknownCode { .. }) => return &self.bytes[..start],
            }
        }
    }

    /// Splits a dialogue line into the speaker's name, if any, and the text.
    ///
    /// # Errors
    /// A malformed string.
    pub fn split_name(&self) -> Result<(Option<Text<'a>>, Text<'a>), TextError> {
        let mut tokens = self.tokens();
        let mut name_start = None;
        let mut before = 0;
        while let Some(token) = tokens.next() {
            match token? {
                Token::NameStart => name_start = Some(tokens.pos),
                Token::LineStart => {
                    if let Some(start) = name_start {
                        let name = Text::new(&self.bytes[start..before]);
                        return Ok((Some(name), Text::new(&self.bytes[tokens.pos..])));
                    }
                }
                _ => {}
            }
            before = tokens.pos;
        }
        Ok((None, *self))
    }

    /// Readable form: glyphs as text, line breaks as `\n`, ruby as `base(reading)`, other
    /// control codes left out.
    pub fn display(&self) -> Display<'a> {
        Display(*self)
    }
}

impl fmt::Debug for Text<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Text(\"{}\")", self.display())
    }
}

pub struct Display<'a>(Text<'a>);

impl fmt::Display for Display<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for token in self.0.tokens() {
            match token {
                Ok(Token::Glyph(g)) => match charset::glyph(g) {
                    Some(glyph) => write!(f, "{glyph}")?,
                    None => f.write_str("\u{FFFD}")?,
                },
                Ok(Token::LineBreak | Token::AltLineBreak) => f.write_str("\n")?,
                Ok(Token::RubyTextStart) => f.write_str("(")?,
                Ok(Token::RubyTextEnd) => f.write_str(")")?,
                Ok(_) => {}
                Err(_) => return f.write_str("\u{FFFD}"),
            }
        }
        Ok(())
    }
}

pub struct Tokens<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Tokens<'_> {
    fn byte(&mut self) -> Result<u8, TextError> {
        let b = *self.bytes.get(self.pos).ok_or(TextError::Truncated)?;
        self.pos += 1;
        Ok(b)
    }

    fn word(&mut self) -> Result<u16, TextError> {
        // Big-endian, unlike the rest of the format.
        Ok(u16::from_be_bytes([self.byte()?, self.byte()?]))
    }

    fn expr(&mut self) -> Result<usize, TextError> {
        let at = self.pos;
        self.pos = expr::skip(self.bytes, at).map_err(|_| TextError::Truncated)?;
        Ok(at)
    }

    fn read(&mut self) -> Result<Option<Token>, TextError> {
        let at = self.pos;
        let code = self.byte()?;
        Ok(Some(match code {
            0xFF => return Ok(None),
            0x80.. => Token::Glyph(u16::from(code & 0x7F) << 8 | u16::from(self.byte()?)),
            0x00 => Token::LineBreak,
            0x01 => Token::NameStart,
            0x02 => Token::LineStart,
            0x03 => Token::Present,
            0x04 => Token::Color(self.expr()?),
            0x08 => Token::PresentClear,
            0x09 => Token::RubyBaseStart,
            0x0A => Token::RubyTextStart,
            0x0B => Token::RubyTextEnd,
            0x0C => Token::FontSize(self.word()?),
            0x0E => Token::PrintInParallel,
            0x0F => Token::CenterText,
            0x11 => Token::TopMargin(self.word()?),
            0x12 => Token::LeftMargin(self.word()?),
            0x13 => Token::HardcodedValue(self.word()?),
            0x15 => Token::Evaluate(self.expr()?),
            0x16 => Token::UnlockTip(self.word()?),
            0x18 => Token::Present0x18,
            0x19 => Token::AutoForwardSyncVoice(self.word()?),
            0x1A => Token::AutoForward(self.word()?),
            0x1E => Token::RubyCenterPerCharacter,
            0x1F => Token::AltLineBreak,
            _ => return Err(TextError::UnknownCode { code, at }),
        }))
    }
}

impl Iterator for Tokens<'_> {
    type Item = Result<Token, TextError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.bytes.len() {
            return None;
        }
        match self.read() {
            Ok(Some(token)) => Some(Ok(token)),
            Ok(None) => {
                // Stay at the end: the string is over.
                self.pos = self.bytes.len();
                None
            }
            Err(e) => {
                self.pos = self.bytes.len();
                Some(Err(e))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // "Mayuri" and "Okarin?" in the glyphs of the English script.
    const MAYURI: [u8; 12] = [
        0x80, 0x96, 0x80, 0xA4, 0x80, 0xBC, 0x80, 0xB8, 0x80, 0xB5, 0x80, 0xAC,
    ];
    const OKARIN: [u8; 14] = [
        0x80, 0x98, 0x80, 0xAE, 0x80, 0xA4, 0x80, 0xB5, 0x80, 0xAC, 0x80, 0xB1, 0x80, 0xC4,
    ];

    fn line() -> Vec<u8> {
        let mut s = vec![0x01];
        s.extend_from_slice(&MAYURI);
        s.push(0x02);
        s.extend_from_slice(&OKARIN);
        s.extend_from_slice(&[0x03, 0xFF, 0x80, 0x80]);
        s
    }

    #[test]
    fn splits_name_and_text() {
        let bytes = line();
        let (name, text) = Text::new(&bytes).split_name().unwrap();
        assert_eq!(name.unwrap().display().to_string(), "Mayuri");
        assert_eq!(text.display().to_string(), "Okarin?");
    }

    #[test]
    fn line_without_name() {
        let bytes = [0x80, 0x98, 0x00, 0x80, 0xAE, 0x03, 0xFF];
        let (name, text) = Text::new(&bytes).split_name().unwrap();
        assert!(name.is_none());
        assert_eq!(text.display().to_string(), "O\nk");
    }

    #[test]
    fn its_bytes_end_at_the_terminator_not_at_an_operand() {
        // A color, immediate 0xFF (a 0xFF byte inside the expression), a glyph, the
        // terminator, then the next string.
        let bytes = [0x04, 0xA0, 0xFF, 0x00, 0x00, 0x80, 0x96, 0xFF, 0x80, 0x98];
        assert_eq!(Text::new(&bytes).as_bytes(), &bytes[..8]);
        assert_eq!(Text::new(&bytes[5..7]).as_bytes(), &bytes[5..7]);
    }

    #[test]
    fn reads_operands_and_rejects_unknown_codes() {
        // A color expression (immediate 1), a font size, a forward with its wait, then an
        // unknown code 0x05.
        let bytes = [
            0x04, 0x81, 0x00, 0x00, 0x0C, 0x00, 0x20, 0x19, 0x01, 0x02, 0x05, 0xFF,
        ];
        let tokens: Vec<_> = Text::new(&bytes).tokens().collect();
        assert_eq!(
            tokens,
            [
                Ok(Token::Color(1)),
                Ok(Token::FontSize(32)),
                Ok(Token::AutoForwardSyncVoice(0x102)),
                Err(TextError::UnknownCode { code: 5, at: 10 })
            ]
        );
    }
}
