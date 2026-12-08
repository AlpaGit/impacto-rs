//! The message engine's text layout, ported from `Game.exe`: a string is read into a row
//! of entries, glyphs and control codes (0x4673E0), each entry gets a line-break class
//! (0x467E30), lines wrap at the format's width (0x467CD0), and a placement pass puts the
//! glyphs on their lines (0x4663C0 for the backlog).
//!
//! The game keeps one global row of 2000 entries, in the units of its 1280x720 screen: a
//! glyph `w` wide in the font's table (of 32) advances `w * size / 32000` at text size
//! `size`, the format's size in thousandths. Message formats are the 24 words
//! `SetMesModeFormat` sets (`Game.exe` 0x467190); the line-break lists are `SetNGmoji`'s
//! (0x468130).

use impacto_vm::expr;
use sg0_menus::backlog::BacklogGlyph;
use sg0_menus::text::{Font, glyph_width_in};

/// Entries the game's row holds; past them `Game.exe` stops with a range check. Here the
/// rest of the string is left out.
pub const MAX_ENTRIES: usize = 2000;
/// Control codes are stored as entries with this bit; an entry of it alone ends a line, and
/// one ends the row (`Game.exe` 0x4673E0's 0x8000).
const CONTROL: u16 = 0x8000;
/// Glyphs from here to 0x1EBF are full width: the game's width tables stop before.
const FULL_WIDTH: u16 = 0x15F;
const LAST_FULL_WIDTH: u16 = 0x1EBF;
/// The colour names take while read (`Game.exe` 0x46752D).
const NAME_COLOR: u8 = 0x3E;
/// The marks around a choice in the backlog, and its colour (`Game.exe` 0x467488, 0x46753C,
/// 0x468625).
const CHOICE_OPEN: u16 = 0xE0;
const CHOICE_CLOSE: u16 = 0xE1;
const CHOICE_COLOR: u8 = 0x1D;
/// The colour the backlog gives names (0x468268).
const BACKLOG_NAME_COLOR: u8 = 0x3D;
/// What codes 0x13 and 0x14 spell a number with: a character's place in the string is its
/// glyph, from 0 and from 0x40 (`Game.exe` 0x5CB158, 0x5CB1B0).
const DIGITS_13: &[u8] =
    b"_0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz /:-;!?'.@#%~*&`()\xdf^>+";
const DIGITS_14: &[u8] = b" 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_";
/// The widest a ruby's base may hold glyphs, and its glyphs (`Game.exe` 0x466800's array of
/// 101 positions).
const RUBY_POSITIONS: usize = 101;

/// Break classes (`Game.exe` 0x1780ED8): bit 0, no break before; bit 1, no break after;
/// bit 3, inside a word; bit 4, no width; 7, the line ends after.
const NO_BREAK_BEFORE: u8 = 1;
const NO_BREAK_AFTER: u8 = 2;
const IN_WORD: u8 = 8;
const NO_WIDTH: u8 = 0x10;
const LINE_END: u8 = 7;

/// A message format: the 24 words `SetMesModeFormat` copies (`Game.exe` 0x17710D8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format(pub [u16; 24]);

impl Format {
    fn word(&self, n: usize) -> u32 {
        u32::from(self.0[n])
    }

    fn signed(&self, n: usize) -> i32 {
        i32::from(self.0[n] as i16)
    }

    /// How names lay out (word 4): 0 in the name box, 1 with the text, 2 on a line of their
    /// own, 3 in a box placed by the format.
    fn name_mode(&self) -> u32 {
        self.word(4)
    }

    /// The text size (word 14), in the units of the screen.
    fn size(&self) -> u32 {
        self.word(14)
    }
}

/// Why a string is laid out (`Game.exe` 0x4673E0's second argument): what its control
/// codes may change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// The message window and TIPS (0): colours, sizes and spacing codes apply.
    Message,
    /// The backlog (1): colours and sizes stay the line's.
    Backlog,
    /// A choice picked, for the backlog (3): centred between the choice marks 0xE0 and
    /// 0xE1, its colours kept.
    Choice,
}

/// One entry of the row: a glyph or a control code.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// A glyph of the font, or a control code with [`CONTROL`] set.
    pub code: u16,
    /// Width in the font's table, of 32 (`Game.exe` 0x17743B8).
    pub width: u32,
    /// How far it moves the pen, and its height (0x17743C0, 0x17743C4).
    pub advance: u32,
    pub height: u32,
    /// Colour index and font (0x177FF38, 0x1780708).
    pub color: u8,
    pub font: u8,
    /// Its top left once placed (0x177C0B8).
    pub x: i32,
    pub y: i32,
}

impl Entry {
    /// The entry as the backlog and TIPS draw it. The game copies its numbers into bytes
    /// and halves (0x465F00, 0x468230): they are truncated the same way. A control code is
    /// a marker; names start at 1 and end at 2.
    pub fn screen_glyph(&self) -> BacklogGlyph {
        if !self.is_glyph() {
            return BacklogGlyph::Marker(self.code & !CONTROL);
        }
        BacklogGlyph::Glyph {
            code: self.code,
            x: self.x as i16,
            y: self.y as i16,
            src: [self.width as u8, 32],
            size: [self.advance as u8, self.height as u8],
            color: self.color,
        }
    }

    fn control(&self) -> Option<u8> {
        (self.code & CONTROL != 0).then_some(self.code as u8)
    }

    fn is_glyph(&self) -> bool {
        self.code & CONTROL == 0
    }
}

/// What the scripts' memory answers while a string is read.
pub trait TextVars {
    /// The value of the colour expression at byte `at` of `text`.
    fn eval(&mut self, text: &[u8], at: usize) -> i32;
    /// `$W[index]`, for the codes that spell a number.
    fn global(&self, index: usize) -> i32;
}

/// The game's row and what its passes leave behind, reused from one string to the next.
pub struct Layout {
    /// The row, then the end mark the passes read one entry past it.
    entries: Vec<Entry>,
    len: usize,
    /// Break classes. The game leaves the classes of codes 7 and 0x17 to 0x1A unwritten, so
    /// they keep the previous string's: kept here across strings too.
    classes: Box<[u8; MAX_ENTRIES + 1]>,
    /// The string has ruby before any code 0x1F (0x4673E0's last argument).
    has_ruby: bool,
    /// Text is centred (0x17714C8), switched by codes 0x0F and 0x10.
    centered: bool,
    /// Height of the string laid out (0x17816A8), its widest line (0x17714D4), and whether
    /// a ruby ends on its first line (0x17816AC).
    pub height: u32,
    pub widest: u32,
    pub ruby_on_first_line: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            // The game's row, built once and reused for every string.
            entries: Vec::with_capacity(MAX_ENTRIES + 1),
            len: 0,
            classes: Box::new([0; MAX_ENTRIES + 1]),
            has_ruby: false,
            centered: false,
            height: 0,
            widest: 0,
            ruby_on_first_line: false,
        }
    }
}

impl Layout {
    /// The entries of the last string.
    pub fn entries(&self) -> &[Entry] {
        &self.entries[..self.len]
    }

    /// `Game.exe` 0x468230's layout of a line for the backlog, in its `format` (9), its
    /// names in the backlog's name colour. `ng` are `SetNGmoji`'s lists.
    pub fn backlog_line(
        &mut self,
        text: &[u8],
        format: &Format,
        ng: (&[u16], &[u16]),
        vars: &mut impl TextVars,
    ) {
        self.read(text, Pass::Backlog, format, 0, vars);
        self.classify(format.name_mode() != 1, ng);
        self.wrap(format.word(10));
        self.place_lines(format);
        self.color_names(BACKLOG_NAME_COLOR);
    }

    /// `Game.exe` 0x468620's layout of a choice picked, for the backlog in its `format` (9).
    pub fn backlog_choice(
        &mut self,
        text: &[u8],
        format: &Format,
        ng: (&[u16], &[u16]),
        vars: &mut impl TextVars,
    ) {
        self.read(text, Pass::Choice, format, CHOICE_COLOR, vars);
        self.classify(format.name_mode() != 1, ng);
        self.wrap(format.word(10));
        // Placed as if it had no ruby (0x468651).
        self.has_ruby = false;
        self.place_lines(format);
    }

    /// `Game.exe` 0x4673E0: `text` into the row, in `color`.
    fn read(
        &mut self,
        text: &[u8],
        pass: Pass,
        format: &Format,
        color: u8,
        vars: &mut impl TextVars,
    ) {
        self.entries.clear();
        self.has_ruby = false;
        // Only choices start centred (0x46745E).
        self.centered = pass == Pass::Choice;
        let base = format.size();
        let mut size = base * 1000;
        if pass == Pass::Choice {
            self.push_glyph(
                CHOICE_OPEN,
                glyph_width_in(Font::Main, CHOICE_OPEN),
                size,
                color,
                0,
            );
        }
        let line_color = color;
        let mut color = color;
        let mut font = 0u8;
        // Ruby counts for the line only before a code 0x1F.
        let mut after_break_code = false;
        let mut at = 0;
        while let Some(&b) = text.get(at) {
            if b == 0xFF || self.entries.len() >= MAX_ENTRIES {
                break;
            }
            if b & 0x80 != 0 {
                let Some(&low) = text.get(at + 1) else { break };
                let glyph = u16::from(b & 0x7F) << 8 | u16::from(low);
                let width = match glyph {
                    ..FULL_WIDTH => glyph_width_in(font_of(font), glyph),
                    // The main table's second entry, whatever the font.
                    g if g > LAST_FULL_WIDTH => glyph_width_in(Font::Main, 1),
                    _ => 32,
                };
                self.push_glyph(glyph, width, size, color, font);
                at += 2;
                continue;
            }
            let word = |at: usize| -> Option<u32> {
                let (high, low) = (*text.get(at)?, *text.get(at + 1)?);
                Some(u32::from(u16::from_be_bytes([high, low])))
            };
            let control = Entry {
                code: CONTROL | u16::from(b),
                color,
                font,
                ..Entry::default()
            };
            match b {
                0x00 | 0x03 | 0x05 | 0x06 | 0x08 | 0x0D | 0x0E | 0x17 | 0x18 | 0x1E => {
                    self.entries.push(control);
                    at += 1;
                }
                // A name starts: in the name colour until it ends.
                0x01 => {
                    self.entries.push(control);
                    color = NAME_COLOR;
                    at += 1;
                }
                // The name ends: back to the string's colour.
                0x02 => {
                    self.entries.push(control);
                    color = line_color;
                    at += 1;
                }
                0x04 => {
                    let Ok(end) = expr::skip(text, at + 1) else {
                        break;
                    };
                    // The backlog keeps the line's colour (0x46750B).
                    if pass == Pass::Message {
                        color = vars.eval(text, at + 1) as u8;
                    }
                    at = end;
                }
                0x07 => {
                    let Some(&n) = text.get(at + 1) else { break };
                    if pass == Pass::Message {
                        self.entries.push(Entry {
                            width: u32::from(n),
                            ..control
                        });
                    }
                    at += 2;
                }
                0x09 => {
                    if !after_break_code {
                        self.has_ruby = true;
                    }
                    self.entries.push(control);
                    at += 1;
                }
                0x0A | 0x0B => {
                    self.entries.push(control);
                    at += 1;
                }
                0x0C => {
                    let Some(n) = word(at + 1) else { break };
                    if pass != Pass::Backlog {
                        size = n * base;
                    }
                    at += 3;
                }
                0x0F | 0x10 => {
                    self.centered = b == 0x0F;
                    at += 1;
                }
                // Room before a line (0x11) and spacing that moves the pen (0x12).
                0x11 | 0x12 => {
                    let Some(n) = word(at + 1) else { break };
                    if pass == Pass::Message {
                        let advance = if b == 0x12 { n } else { 0 };
                        self.entries.push(Entry {
                            width: n,
                            advance,
                            ..control
                        });
                    }
                    at += 3;
                }
                0x13 | 0x14 => {
                    let Some(n) = word(at + 1) else { break };
                    let value = vars.global(n as usize);
                    self.push_number(b, value, size, color, font);
                    at += 3;
                }
                0x15 => {
                    let Ok(end) = expr::skip(text, at + 1) else {
                        break;
                    };
                    self.entries.push(control);
                    at = end;
                }
                0x16 => {
                    self.entries.push(control);
                    at += 3;
                }
                0x19 | 0x1A => {
                    let Some(n) = word(at + 1) else { break };
                    self.entries.push(Entry {
                        width: n,
                        ..control
                    });
                    at += 3;
                }
                0x1B => {
                    let Some(&n) = text.get(at + 1) else { break };
                    font = n;
                    at += 2;
                }
                0x1F => {
                    if pass == Pass::Message {
                        self.entries.push(Entry {
                            code: CONTROL,
                            ..control
                        });
                    }
                    after_break_code = true;
                    at += 1;
                }
                // `Game.exe` loops for ever on any other code; it is skipped here.
                _ => at += 1,
            }
        }
        if pass == Pass::Choice && self.entries.len() < MAX_ENTRIES {
            let width = glyph_width_in(Font::Main, CHOICE_CLOSE);
            self.push_glyph(CHOICE_CLOSE, width, size, color, 0);
        }
        self.len = self.entries.len();
        self.entries.push(Entry {
            code: CONTROL,
            ..Entry::default()
        });
    }
}

/// The font code 0x1B picks: the main font for 0, the phone's for any other.
fn font_of(font: u8) -> Font {
    if font == 0 { Font::Main } else { Font::Phone }
}

/// No line start yet (`Game.exe` 0x4663C0's 0xFFFF).
const NONE: usize = 0xFFFF;

/// Glyphs that make words of Latin letters, digits and their marks (`Game.exe` 0x467E30).
fn latin(glyph: u16) -> bool {
    (glyph != 0 && glyph < 0x3F) || glyph == 0x4A
}

/// The second family of glyphs that join into words (0x467E30): the scripts' full-width
/// letters and their marks, and the accented letters.
fn joining(glyph: u16) -> bool {
    (0x80..0xBE).contains(&glyph)
        || matches!(glyph, 0xC9 | 0xC2 | 0xC1 | 0x47 | 0x42)
        || accented(glyph)
}

/// The accented letters (é ü ë ö at 0x10A, 0x10E, 0x10F, 0x131; those the French patch
/// draws into 0x118 to 0x137), but its « », its narrow space and the blank cell 0x130.
/// Deliberate improvement: `Game.exe` leaves them out of words, so the patched game ends
/// lines inside words at them ("théâ / tre"); here they join their words.
fn accented(glyph: u16) -> bool {
    matches!(glyph, 0x10A | 0x10E | 0x10F | 0x118..=0x12F | 0x131..=0x133 | 0x136 | 0x137)
}

impl Layout {
    fn push_glyph(&mut self, glyph: u16, width: u32, size: u32, color: u8, font: u8) {
        self.entries.push(Entry {
            code: glyph,
            width,
            advance: width * size / 32000,
            height: size / 1000,
            color,
            font,
            ..Entry::default()
        });
    }

    /// Codes 0x13 and 0x14: `value` in decimal, a glyph per character.
    fn push_number(&mut self, code: u8, value: i32, size: u32, color: u8, font: u8) {
        // `_itoa_s` into 20 bytes: a sign and ten digits at most.
        let mut digits = [0u8; 11];
        let mut n = value.unsigned_abs();
        let mut start = digits.len();
        loop {
            start -= 1;
            digits[start] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        if value < 0 {
            start -= 1;
            digits[start] = b'-';
        }
        for &c in &digits[start..] {
            if self.entries.len() >= MAX_ENTRIES {
                return;
            }
            let (table, first) = if code == 0x13 {
                (DIGITS_13, 0)
            } else {
                (DIGITS_14, 0x40)
            };
            // A character the string lacks takes the place past its end, as the game's
            // search does.
            let place = table.iter().position(|&d| d == c).unwrap_or(table.len());
            // INVARIANT: the strings are shorter than 0x100 characters.
            let glyph = place as u16 + first;
            let width = if code == 0x13 {
                glyph_width_in(Font::Main, glyph)
            } else {
                glyph_width_in(font_of(font), glyph)
            };
            self.push_glyph(glyph, width, size, color, font);
        }
    }

    /// `Game.exe` 0x467E30: each entry's break class. With `name_ends_line`, the line ends
    /// after a name. `ng` are the glyphs no line starts with and no line ends with.
    fn classify(&mut self, name_ends_line: bool, (no_start, no_end): (&[u16], &[u16])) {
        let (mut ruby_text, mut ruby_text_next) = (false, false);
        let (mut ruby_base, mut ruby_base_next) = (false, false);
        let mut in_name = false;
        for i in 0..self.len {
            let entry = self.entries[i];
            let class = &mut self.classes[i];
            if let Some(code) = entry.control() {
                match code {
                    0x00 => *class = LINE_END,
                    0x01 => {
                        *class = NO_BREAK_AFTER;
                        in_name = true;
                    }
                    0x02 => {
                        in_name = false;
                        *class = if name_ends_line {
                            LINE_END
                        } else {
                            NO_BREAK_BEFORE
                        };
                    }
                    0x03 | 0x05 | 0x06 | 0x08 | 0x0D | 0x0E | 0x11 | 0x15 | 0x16 => *class = 0,
                    0x09 => {
                        ruby_base = true;
                        ruby_base_next = true;
                        *class = NO_BREAK_AFTER;
                    }
                    0x12 => *class = NO_BREAK_AFTER,
                    0x0A => {
                        ruby_text = true;
                        ruby_text_next = true;
                        *class = NO_BREAK_BEFORE | NO_BREAK_AFTER | IN_WORD;
                    }
                    0x1E => *class = NO_BREAK_BEFORE | NO_BREAK_AFTER | IN_WORD,
                    0x0B => {
                        *class = NO_BREAK_BEFORE;
                        (ruby_text, ruby_text_next, ruby_base, ruby_base_next) =
                            (false, false, false, false);
                    }
                    // Left as the last string had it.
                    _ => {}
                }
            } else if ruby_text {
                *class = NO_BREAK_BEFORE | NO_BREAK_AFTER | IN_WORD | NO_WIDTH;
            } else if ruby_base || in_name {
                *class = NO_BREAK_BEFORE | NO_BREAK_AFTER | IN_WORD;
            } else {
                let glyph = entry.code;
                let before = if i == 0 { 0 } else { self.entries[i - 1].code };
                // The end mark follows the last entry.
                let after = self.entries[i + 1].code;
                let mut k = 0;
                if latin(glyph) {
                    if latin(before) {
                        k = NO_BREAK_BEFORE | IN_WORD;
                    }
                    if latin(after) {
                        k |= NO_BREAK_AFTER | IN_WORD;
                    }
                }
                // The game tests glyph 0x10D on the glyph itself, not its neighbours.
                if joining(glyph) || glyph == 0x10D {
                    if joining(before) || glyph == 0x10D {
                        k |= NO_BREAK_BEFORE | IN_WORD;
                    }
                    if joining(after) || glyph == 0x10D {
                        k |= NO_BREAK_AFTER | IN_WORD;
                    }
                }
                (ruby_text, ruby_base) = (ruby_text_next, ruby_base_next);
                if k == 0 {
                    if no_start.contains(&glyph) {
                        k = NO_BREAK_BEFORE;
                    }
                    if no_end.contains(&glyph) {
                        k |= NO_BREAK_AFTER;
                    }
                }
                *class = k;
            }
        }
    }

    /// A line may end before entry `i`.
    fn breaks_before(&self, i: usize) -> bool {
        let before = if i == 0 { 0 } else { self.classes[i - 1] };
        (before & NO_BREAK_AFTER == 0 || before == LINE_END)
            && self.classes[i] & NO_BREAK_BEFORE == 0
    }

    /// The line ends before entry `i`.
    fn end_line_before(&mut self, i: usize) {
        if let Some(before) = i.checked_sub(1) {
            self.classes[before] = LINE_END;
        }
    }

    /// `Game.exe` 0x467CD0: lines end where the next glyph would pass `width`, at the last
    /// place a line may end within 300 units back, else after the word.
    fn wrap(&mut self, width: u32) {
        let n = self.len;
        let mut x = 0u32;
        let mut i = 0;
        while i < n {
            let class = self.classes[i];
            let advance = if class & NO_WIDTH == 0 {
                self.entries[i].advance
            } else {
                0
            };
            if advance + x <= width {
                x = if class == LINE_END { 0 } else { x + advance };
                i += 1;
                continue;
            }
            let line_start = x == 0;
            x = 0;
            i = if self.breaks_before(i) {
                self.end_line_before(i);
                // A glyph wider than the line: the game would try it again for ever.
                if line_start { i + 1 } else { i }
            } else if let Some(j) = self.break_back(i) {
                self.end_line_before(j);
                j
            } else if i == 0 || self.classes[i - 1] & IN_WORD == 0 {
                self.end_line_before(i);
                i + 1
            } else {
                // Inside a word: the line ends after it.
                match (i + 1..n).find(|&k| self.breaks_before(k)) {
                    Some(k) => {
                        self.end_line_before(k);
                        k
                    }
                    None => n,
                }
            };
        }
        if n != 0 && self.classes[n - 1] == LINE_END && self.entries[n - 1].code != CONTROL {
            self.classes[n - 1] = 0;
        }
    }

    /// The place before `i` where a line may end, looking back over 300 units at most.
    fn break_back(&self, i: usize) -> Option<usize> {
        let mut j = i.checked_sub(1)?;
        let mut back = if self.classes[j] & NO_WIDTH == 0 {
            self.entries[j].advance
        } else {
            0
        };
        while j != 0 {
            if back > 299 {
                return None;
            }
            if self.breaks_before(j) {
                return Some(j);
            }
            if self.classes[j - 1] & NO_WIDTH == 0 {
                back += self.entries[j - 1].advance;
            }
            j -= 1;
        }
        None
    }
}

/// What a line placement needs of the lines pass (`Game.exe` 0x466800's arguments).
#[derive(Debug, Clone, Copy)]
struct Line {
    /// First and last entry; `first` is [`NONE`] for a line with nothing to place.
    first: usize,
    last: usize,
    has_ruby: bool,
    /// Sum of the glyphs' advances, the tallest glyph, and the height of the ruby above.
    width: u32,
    height: u32,
    ruby_height: u32,
}

impl Layout {
    /// `Game.exe` 0x4663C0: the lines from the top, one under the other, each below its
    /// ruby; the backlog's names on a line of their own.
    fn place_lines(&mut self, f: &Format) {
        let n = self.len;
        self.widest = 0;
        self.ruby_on_first_line = false;
        let mut y = 0u32;
        let mut tallest = 0u32;
        let mut line = Line {
            first: NONE,
            last: 0,
            has_ruby: false,
            width: 0,
            height: 0,
            ruby_height: f.word(17),
        };
        let mut first_line = true;
        let mut in_ruby_text = false;
        // A name in the name box, with a ruby on the first line: its glyphs go under it
        // (`Game.exe` 0x466790).
        let mut name: Option<(u32, usize, usize)> = None;
        for i in 0..n {
            let ruby_height = line.ruby_height;
            let entry = self.entries[i];
            match entry.control() {
                None if !in_ruby_text => {
                    line.width += entry.advance;
                    tallest = tallest.max(entry.height);
                    if line.first == NONE {
                        line.first = i;
                    }
                }
                Some(0x00) => first_line = false,
                Some(0x01) if line.first == NONE => {
                    line.first = i;
                }
                Some(0x02) if f.name_mode() != 1 => {
                    // The name's line is never centred.
                    let centered = std::mem::replace(&mut self.centered, false);
                    self.place_line(
                        f,
                        &mut y,
                        Line {
                            last: i,
                            height: tallest,
                            ..line
                        },
                    );
                    if self.has_ruby && f.name_mode() == 0 {
                        name = Some((ruby_height, line.first, i));
                    }
                    if f.name_mode() != 0 && f.name_mode() != 3 {
                        y += f.word(18) + tallest;
                    }
                    line.ruby_height = f.word(17);
                    line.first = NONE;
                    line.width = 0;
                    self.centered = centered;
                    continue;
                }
                Some(0x09) => {
                    line.has_ruby = true;
                    // The ruby's glyphs set the height of the ruby line.
                    let ruby_start = (i + 1..n)
                        .find(|&k| self.entries[k].code == CONTROL | 0x0A)
                        .unwrap_or(n);
                    for k in ruby_start + 1..n {
                        if self.entries[k].code == CONTROL | 0x0B {
                            break;
                        }
                        line.ruby_height = f.word(17) * self.entries[k].height / f.size();
                    }
                    if line.first == NONE {
                        line.first = i;
                    }
                }
                Some(0x0A) => in_ruby_text = true,
                Some(0x0B) => {
                    in_ruby_text = false;
                    if first_line {
                        self.ruby_on_first_line = true;
                    }
                }
                Some(0x12) => line.width += entry.advance,
                _ => {}
            }
            if self.classes[i] == LINE_END {
                first_line = false;
                self.place_line(
                    f,
                    &mut y,
                    Line {
                        last: i,
                        height: tallest,
                        ..line
                    },
                );
                y += f.word(18) + tallest;
                line = Line {
                    first: NONE,
                    last: 0,
                    has_ruby: false,
                    width: 0,
                    height: 0,
                    ruby_height: f.word(17),
                };
                in_ruby_text = false;
            }
        }
        if line.first != NONE {
            let last = n.saturating_sub(1);
            self.place_line(
                f,
                &mut y,
                Line {
                    last,
                    height: tallest,
                    ..line
                },
            );
        }
        if let (true, Some((ruby_height, first, last))) = (self.ruby_on_first_line, name) {
            self.move_name(f.word(19) + ruby_height, first, last);
        }
        self.height = y + tallest;
    }

    /// `Game.exe` 0x466800: places one line at `y`, which a ruby line above moves down.
    fn place_line(&mut self, f: &Format, y: &mut u32, line: Line) {
        let size = f.size();
        let max = f.word(10);
        let width = line.width;
        let mut pen = if self.centered && width <= max {
            (max - width) >> 1
        } else {
            0
        };
        // A line too wide is squeezed to the format's width, in 1/65536.
        let squeeze = if max < width {
            self.widest = max;
            // INVARIANT: below 0x10000, as `max < width`.
            ((u64::from(max) << 16) / u64::from(width)) as u32
        } else {
            self.widest = self.widest.max(width);
            0x10000
        };
        if (line.has_ruby && f.word(20) == 0) || f.word(20) == 1 {
            *y += f.word(19) + line.ruby_height;
        }
        let top = *y;
        let ruby_gap = f.word(19);
        let (mut in_name, mut in_base, mut in_ruby) = (false, false, false);
        // The name's pen and scale (of 128).
        let (mut name_x, mut name_y, mut name_scale) = (0i32, 0i32, 0u32);
        // A ruby: its base's start, its pen and the gap between its glyphs, or with code
        // 0x1E a glyph over each of the base's, whose centres `centres` keeps.
        let (mut base_x, mut ruby_x, mut ruby_gap_x) = (0u32, 0u32, 0u32);
        let mut per_glyph = false;
        let mut centres = [0u32; RUBY_POSITIONS];
        let (mut base_count, mut ruby_i) = (0usize, 0usize);
        if line.first == NONE {
            return;
        }
        for i in line.first..=line.last.min(self.len.saturating_sub(1)) {
            let entry = self.entries[i];
            match entry.control() {
                Some(0x01) if f.name_mode() != 1 => {
                    in_name = true;
                    let sum = self.run_width(i, 0x02, f.word(8), size).0;
                    let mut box_width = f.word(5) * 0x80;
                    let fits = sum <= box_width;
                    if fits {
                        name_scale = f.word(8) << 2;
                        if f.word(22) & 8 != 0 {
                            box_width = sum.max(f.word(23) * 0x80);
                        }
                    } else {
                        name_scale = ((u64::from(f.word(5)) << 14) / u64::from(sum)) as u32;
                    }
                    let align = f.word(22) & 7;
                    let sum = sum as i32;
                    match f.name_mode() {
                        0 => {
                            name_x = f.signed(6) + f.signed(2);
                            name_y = f.signed(3) + f.signed(7);
                            if fits && align == 1 {
                                name_x -= sum >> 8;
                            } else if fits && align == 2 {
                                name_x += (box_width as i32 - sum) / 128;
                            }
                        }
                        3 => {
                            name_x = (box_width >> 8) as i32 + f.signed(6);
                            name_y = f.signed(7);
                            if fits {
                                match align {
                                    0 => name_x = f.signed(6),
                                    1 => name_x -= sum >> 8,
                                    2 => name_x += sum >> 7,
                                    _ => {}
                                }
                            }
                        }
                        _ => {
                            name_x = pen as i32;
                            name_y = top as i32;
                        }
                    }
                }
                Some(0x02) => in_name = false,
                Some(0x09) => {
                    in_base = true;
                    per_glyph = false;
                    base_count = 0;
                    ruby_i = 0;
                    base_x = pen;
                }
                Some(0x0A) => {
                    let (ruby_width, count) = self.run_width(i, 0x0B, f.word(16), size);
                    let span = pen.wrapping_sub(base_x).wrapping_mul(0x80);
                    if span < ruby_width {
                        // Wider than its base: centred over it.
                        ruby_x = base_x.wrapping_sub((ruby_width - span) >> 8);
                        ruby_gap_x = 0;
                    } else {
                        // Spread over its base. The game divides by zero on an empty ruby.
                        let free = (span - ruby_width) >> 7;
                        ruby_gap_x = free.checked_div(count).unwrap_or(0);
                        let gaps = count.saturating_sub(1) * ruby_gap_x;
                        ruby_x = (free.wrapping_sub(gaps) >> 1) + base_x;
                    }
                    in_ruby = true;
                }
                Some(0x0B) => {
                    in_base = false;
                    in_ruby = false;
                }
                Some(0x12) => pen += entry.advance.wrapping_mul(squeeze) >> 16,
                Some(0x1E) => per_glyph = true,
                Some(_) => {}
                None if in_ruby => {
                    let advance = entry.advance * f.word(16) / size;
                    let height = f.word(17) * entry.height / size;
                    let x = if per_glyph {
                        let centre = centres.get(ruby_i + 1).copied().unwrap_or(0);
                        let x = if ruby_i < base_count {
                            centre.wrapping_sub(advance >> 1)
                        } else {
                            centre
                        };
                        let next = ruby_i + 1;
                        if next >= base_count {
                            let end = centres.get(next).copied().unwrap_or(0) + advance;
                            if let Some(slot) = centres.get_mut(ruby_i + 2) {
                                *slot = end;
                            }
                        }
                        ruby_i = next;
                        x
                    } else {
                        let x = ruby_x;
                        // Unsigned in the game: a ruby wider than its base starts left of 0.
                        ruby_x = ruby_x.wrapping_add(ruby_gap_x).wrapping_add(advance);
                        x
                    };
                    let e = &mut self.entries[i];
                    e.advance = advance;
                    e.height = height;
                    e.x = x as i32;
                    e.y = top as i32 - ruby_gap as i32 - height as i32;
                }
                None if in_name => {
                    let advance = (entry.advance * name_scale) >> 7;
                    let e = &mut self.entries[i];
                    e.x = name_x;
                    e.y = name_y;
                    e.advance = advance;
                    e.height = f.word(9) * entry.height / size;
                    name_x += advance as i32;
                }
                None => {
                    if in_base {
                        if let Some(slot) = centres.get_mut(base_count + 1) {
                            *slot = (entry.advance >> 1) + pen;
                        }
                        base_count += 1;
                    }
                    let e = &mut self.entries[i];
                    if squeeze != 0x10000 {
                        e.advance = (e.advance * squeeze) >> 16;
                    }
                    e.x = pen as i32;
                    e.y = top as i32 - e.height as i32 + line.height as i32;
                    pen += e.advance;
                }
            }
        }
    }

    /// The glyphs from entry `from` to the code `end`: their width at `scale` (of the
    /// size), in 1/128, and how many.
    fn run_width(&self, from: usize, end: u8, scale: u32, size: u32) -> (u32, u32) {
        let (mut width, mut count) = (0u32, 0u32);
        for entry in &self.entries[from + 1..] {
            if entry.code == CONTROL | u16::from(end) {
                break;
            }
            if entry.is_glyph() {
                width += entry.advance * scale * 0x80 / size;
                count += 1;
            }
        }
        (width, count)
    }

    /// `Game.exe` 0x466790: the name's glyphs from `first` to `last` move to `y`.
    fn move_name(&mut self, y: u32, first: usize, last: usize) {
        let mut in_name = false;
        for entry in self.entries.iter_mut().take(last + 1).skip(first) {
            match entry.control() {
                Some(0x01) => in_name = true,
                Some(0x02) => in_name = false,
                Some(_) => {}
                None if in_name => entry.y = y as i32,
                None => {}
            }
        }
    }

    /// `Game.exe` 0x4681D0: the names' glyphs take `color`.
    fn color_names(&mut self, color: u8) {
        let mut in_name = false;
        for entry in &mut self.entries[..self.len] {
            match entry.control() {
                Some(0x01) => in_name = true,
                Some(0x02) => in_name = false,
                Some(_) => {}
                None if in_name => entry.color = color,
                None => {}
            }
        }
    }
}

/// The TIPS' text (`Game.exe` 0x1781F30 and on): the glyphs of a TIP's bodies, one under
/// the other, and how tall they are (0x16DC43C).
#[derive(Debug, Default)]
pub struct TipText {
    pub glyphs: Vec<Entry>,
    pub height: u32,
}

impl TipText {
    /// `Game.exe` 0x45E2B0: before a TIP's bodies.
    pub fn clear(&mut self) {
        self.glyphs.clear();
        self.height = 0;
    }
}

impl Layout {
    /// `Game.exe` 0x45DCB0: lays a TIP's body out in its `format` (7) under what `out`
    /// holds. Returns the height of the text so far.
    pub fn tip_body(
        &mut self,
        text: &[u8],
        format: &Format,
        ng: (&[u16], &[u16]),
        vars: &mut impl TextVars,
        out: &mut TipText,
    ) -> u32 {
        self.read(text, Pass::Message, format, 0, vars);
        self.classify(format.name_mode() != 1, ng);
        self.wrap(format.word(10));
        self.place_under(format, out);
        out.height
    }

    /// `Game.exe` 0x465F00: the lines from `out`'s height down, then their glyphs into
    /// `out`.
    fn place_under(&mut self, f: &Format, out: &mut TipText) {
        let n = self.len;
        self.widest = 0;
        let mut y = out.height;
        let mut line_top = out.height;
        let mut tallest = 0u32;
        let new_line = || Line {
            first: NONE,
            last: 0,
            has_ruby: false,
            width: 0,
            height: 0,
            ruby_height: f.word(17),
        };
        let mut line = new_line();
        let mut in_ruby_text = false;
        for i in 0..n {
            let entry = self.entries[i];
            match entry.control() {
                None if !in_ruby_text => {
                    line.width += entry.advance;
                    tallest = tallest.max(entry.height);
                    if line.first == NONE {
                        line.first = i;
                    }
                }
                Some(0x01) if line.first == NONE => {
                    line.first = i;
                }
                Some(0x02) if f.name_mode() != 1 => {
                    self.place_line(
                        f,
                        &mut y,
                        Line {
                            last: i,
                            height: tallest,
                            ..line
                        },
                    );
                    if f.name_mode() != 0 && f.name_mode() != 3 {
                        y += f.word(18) + tallest;
                    }
                    // The ruby stays counted for the next line, as in the game.
                    line = Line {
                        has_ruby: line.has_ruby,
                        ..new_line()
                    };
                    line_top = y;
                    continue;
                }
                Some(0x09) => {
                    line.has_ruby = true;
                    let ruby_start = (i + 1..n)
                        .find(|&k| self.entries[k].code == CONTROL | 0x0A)
                        .unwrap_or(n);
                    for k in ruby_start + 1..n {
                        if self.entries[k].code == CONTROL | 0x0B {
                            break;
                        }
                        // Here in 32nds, where the backlog divides by the size.
                        line.ruby_height = (f.word(17) * self.entries[k].height) >> 5;
                    }
                    if line.first == NONE {
                        line.first = i;
                    }
                }
                Some(0x0A) => in_ruby_text = true,
                Some(0x0B) => in_ruby_text = false,
                Some(0x12) => line.width += entry.advance,
                _ => {}
            }
            if self.classes[i] == LINE_END {
                self.place_line(
                    f,
                    &mut y,
                    Line {
                        last: i,
                        height: tallest,
                        ..line
                    },
                );
                y += f.word(18) + tallest;
                line = new_line();
                in_ruby_text = false;
                line_top = y;
            }
        }
        if line.first != NONE {
            let last = n.saturating_sub(1);
            self.place_line(
                f,
                &mut y,
                Line {
                    last,
                    height: tallest,
                    ..line
                },
            );
            line_top = y + f.word(18) + tallest;
        }
        out.glyphs
            .extend(self.entries[..n].iter().filter(|e| e.is_glyph()));
        out.height = line_top;
    }
}

#[cfg(test)]
mod tests {
    use impacto_vm::charset::{self, Glyph};

    use super::*;

    /// `_system.scx`'s format 9, the backlog's (label 102).
    const BACKLOG: Format = Format([
        2,
        1,
        162,
        84,
        2,
        924,
        0,
        -54i16 as u16,
        28,
        28,
        924,
        0,
        924,
        586,
        32,
        32,
        14,
        14,
        2,
        2,
        0,
        20,
        0,
        0,
    ]);

    struct Vars;

    impl TextVars for Vars {
        fn eval(&mut self, _: &[u8], _: usize) -> i32 {
            0
        }

        fn global(&self, index: usize) -> i32 {
            if index == 7 { 42 } else { 0 }
        }
    }

    fn glyph(c: char) -> u16 {
        (0..charset::GLYPH_COUNT as u16)
            .find(|&g| charset::glyph(g) == Some(Glyph::Char(c)))
            .unwrap()
    }

    /// An SC3 string: the text of `parts`, control codes as bytes.
    fn sc3(parts: &[&[u8]]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for part in parts {
            match std::str::from_utf8(part) {
                Ok(s) if !s.is_empty() && s.chars().all(|c| c >= ' ') => {
                    for c in s.chars() {
                        let g = glyph(c);
                        bytes.extend_from_slice(&[0x80 | (g >> 8) as u8, g as u8]);
                    }
                }
                _ => bytes.extend_from_slice(part),
            }
        }
        bytes.push(0xFF);
        bytes
    }

    fn lay_out(text: &[u8]) -> Layout {
        let mut layout = Layout::default();
        layout.backlog_line(text, &BACKLOG, (&[], &[]), &mut Vars);
        layout
    }

    fn glyphs(layout: &Layout) -> Vec<Entry> {
        layout
            .entries()
            .iter()
            .copied()
            .filter(Entry::is_glyph)
            .collect()
    }

    #[test]
    fn a_name_takes_its_own_line_and_the_text_wraps_at_a_space() {
        let words = "Tick tock goes the clock on the wall of the lab ".repeat(3);
        let text = sc3(&[&[0x01], b"Okabe", &[0x02], words.trim_end().as_bytes()]);
        let layout = lay_out(&text);
        let all = glyphs(&layout);
        let (name, body) = all.split_at(5);
        // The name in the backlog's colour, 28/32 of the size, on the first line.
        assert!(name.iter().all(|g| g.color == 0x3D && g.y == 0));
        assert_eq!(name[1].x, name[0].x + ((name[0].width * 112) >> 7) as i32);
        // The text starts a line lower: 32 high, 2 apart.
        assert_eq!((body[0].x, body[0].y), (0, 34));
        let mut lines = 1;
        for pair in body.windows(2) {
            if pair[1].y != pair[0].y {
                // A new line 34 lower starts at the left, after a whole word that fits.
                lines += 1;
                assert_eq!((pair[1].x, pair[1].y), (0, pair[0].y + 34));
                assert!(pair[0].x + pair[0].advance as i32 <= 924);
                assert_eq!(charset::glyph(pair[0].code), Some(Glyph::Char(' ')));
            }
        }
        assert!(lines > 2);
        let last = body.last().unwrap();
        assert_eq!(layout.height as i32, last.y + 32);
    }

    #[test]
    fn a_ruby_sits_over_its_base_and_moves_the_line_down() {
        let text = sc3(&[&[0x09], b"Base", &[0x0A], b"ruby text", &[0x0B], b" rest"]);
        let layout = lay_out(&text);
        let all = glyphs(&layout);
        let base = &all[..4];
        let ruby = &all[4..13];
        // The ruby line, 14 high and 2 apart, pushes the text down.
        assert!(base.iter().all(|g| g.y == 16));
        assert!(ruby.iter().all(|g| g.height == 14 && g.y == 0));
        // Wider than its base, the ruby is centred over it.
        let base_mid = (base[0].x + base[3].x + base[3].advance as i32) / 2;
        let ruby_end = ruby[8].x + ruby[8].advance as i32;
        assert!(((ruby[0].x + ruby_end) / 2 - base_mid).abs() <= 1);
    }

    #[test]
    fn a_number_code_spells_the_variable() {
        let text = sc3(&[b"n", &[0x13, 0x00, 0x07]]);
        let codes: Vec<u16> = glyphs(&lay_out(&text)).iter().map(|g| g.code).collect();
        // '4' and '2' in the code's own table: their places after '_'.
        assert_eq!(codes, [glyph('n'), 5, 3]);
    }

    /// `_system.scx`'s format 7, TIPS' (label 100).
    const TIPS: Format = Format([
        2, 4, 540, 232, 0, 0, 0, 0, 28, 28, 640, 0, 1152, 644, 32, 32, 14, 14, 6, 2, 0, 0, 0, 0,
    ]);

    #[test]
    fn a_tips_bodies_stack_one_under_the_other() {
        let mut layout = Layout::default();
        let mut text = TipText::default();
        let body = sc3(&[b"Divergence", &[0x00], b"meter"]);
        let ng: (&[u16], &[u16]) = (&[], &[]);
        // Two lines 32 high, 6 apart, and the spacing after the last.
        assert_eq!(layout.tip_body(&body, &TIPS, ng, &mut Vars, &mut text), 76);
        assert_eq!(layout.tip_body(&body, &TIPS, ng, &mut Vars, &mut text), 152);
        let tops: Vec<i32> = text.glyphs.iter().map(|g| g.y).collect();
        assert_eq!(tops[0], 0);
        assert_eq!(tops[10], 38);
        assert_eq!(tops[15], 76);
        assert!(text.glyphs.iter().all(|g| g.is_glyph()));
        text.clear();
        assert_eq!(layout.tip_body(&body, &TIPS, ng, &mut Vars, &mut text), 76);
    }

    #[test]
    fn accented_letters_stay_in_their_word() {
        // "pièce de théâtre" as the scripts write it: full-width letters from 0xA4 for 'a',
        // 0x3F for a space, the patch's è and â, and é. The line ends inside "théâtre".
        let letter = |c: char| match c {
            ' ' => 0x3F,
            'è' => 0x11B,
            'é' => 0x10A,
            'â' => 0x119,
            _ => 0xA4 + (c as u16 - 'a' as u16),
        };
        let mut text: Vec<u8> = "pièce de théâtre"
            .chars()
            .flat_map(|c| {
                let g = letter(c);
                [0x80 | (g >> 8) as u8, g as u8]
            })
            .collect();
        text.push(0xFF);
        let mut narrow = BACKLOG;
        narrow.0[10] = 230;
        let mut layout = Layout::default();
        layout.backlog_line(&text, &narrow, (&[], &[]), &mut Vars);
        let all = glyphs(&layout);
        // The word moves to the next line whole.
        let word = &all[all.len() - 7..];
        assert!(word.iter().all(|g| g.y == word[0].y));
        assert_eq!(word[0].x, 0);
        assert!(word[0].y > all[0].y);
    }

    #[test]
    fn a_choice_is_centred_between_its_marks() {
        let mut layout = Layout::default();
        layout.backlog_choice(&sc3(&[b"Yes"]), &BACKLOG, (&[], &[]), &mut Vars);
        let all = glyphs(&layout);
        let codes: Vec<u16> = all.iter().map(|g| g.code).collect();
        assert_eq!(codes, [0xE0, glyph('Y'), glyph('e'), glyph('s'), 0xE1]);
        assert!(all.iter().all(|g| g.color == 0x1D));
        let width: u32 = all.iter().map(|g| g.advance).sum();
        assert_eq!(all[0].x, ((924 - width) / 2) as i32);
    }
}
