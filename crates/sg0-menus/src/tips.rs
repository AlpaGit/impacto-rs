//! TIPS: the glossary, `Tips`, ported from `Game.exe` (handler 0x486540; table 0x458CB0,
//! open 0x459A90, update 0x459EB0, states 0x45A9B0, draw 0x458D30).
//!
//! `_tips.scx` describes every TIP (`Tips(0, label)`): a category, a title, a subtitle (shown
//! in Japanese only), a reading that sorts them, and its body. Four tabs list them: all TIPS
//! in reading order, the unlocked ones, the unread ones, and the ones unlocked since last
//! looked at, newest first (the screen opens on that tab when it has any). Twenty rows show
//! at a time; a new TIP wears a mark until the screen is opened again after its row was
//! drawn. Picking a TIP shows it on the right, marks it read; its
//! body scrolls.
//!
//! TIP states are three bits each in the system data (`Game.exe` 0x2EE7188): unlocked
//! (3k), seen in a list (3k + 1), read (3k + 2).
//!
//! Rows with numbers from 10000 (section headers in the game's code) never occur in SG0's
//! lists, which only hold TIP numbers (0x459A90); they are not ported.

use crate::Language;
use crate::backlog::BacklogGlyph;
use crate::clearlist::Progress;
use crate::draw::{Alpha, Blend, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::emblem::{Emblem, Which};
use crate::input::{ACCEPT, CANCEL, MenuInput};
use crate::script::{SW_SCREENCT, ScriptVars};
use crate::text::{self, StrRef, Strings, TextRun};
use impacto_vm::pad;

/// One TIP's strings in `_tips.scx`: `first` is the category, then title, subtitle,
/// reading and `bodies` body strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    first: u16,
    bodies: u16,
}

/// The TIPS of `_tips.scx`, read once by `Tips(0, label)` (`Game.exe` 0x458CB0).
#[derive(Debug, Default)]
pub struct TipsTable {
    buffer: u8,
    // Built once when the script loads the table; a few hundred entries.
    entries: Vec<Entry>,
}

impl TipsTable {
    /// The table at `words` (the label's bytes) of script buffer `buffer`: entries of
    /// `[n, first, first + 1, first + 2, first + 3, n bodies]` words, ended by 0xFF.
    pub fn load(buffer: u8, words: &[u8]) -> Self {
        let word = |i: usize| {
            words
                .get(i * 2..i * 2 + 2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
        };
        let mut entries = Vec::new();
        let mut at = 0;
        while let Some(n) = word(at) {
            if n == 0xFF {
                break;
            }
            let Some(first) = word(at + 1) else { break };
            entries.push(Entry { first, bodies: n });
            at += usize::from(n) + 5;
        }
        Self { buffer, entries }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn string(&self, tip: usize, offset: u16) -> StrRef {
        StrRef {
            buffer: self.buffer,
            index: self.entries[tip].first + offset,
        }
    }
}

/// The TIPS read out of all (`Game.exe` 0x458A30), for the clear list.
pub fn read_progress(table: &TipsTable, tips: &impl TipsState) -> Progress {
    let n = table.len();
    Progress {
        done: (0..n).filter(|k| tips.bit(3 * k + 2)).count() as u32,
        total: n as u32,
    }
}

/// The system data the TIPS read and write.
pub trait TipsState {
    /// Bit `n` of the TIPS bitset.
    fn bit(&self, n: usize) -> bool;
    fn set_bit(&mut self, n: usize);
    /// TIPS in the order they were unlocked, oldest first (`Game.exe` 0x16DABB8).
    fn unlock_order(&self) -> &[u16];
}

/// The Steam achievement for reading every TIP (`Game.exe` 0x477B50(4)).
const ALL_READ: u8 = 0x19;

/// The message engine's layout of a TIP's body (message format 7), as the dialogue system
/// lays it out (`Game.exe` 0x45DCB0 measures, 0x45DFC0 draws).
pub trait TipBody {
    /// Empties the text before a TIP's bodies are laid out (`Game.exe` 0x45E2B0: glyph
    /// count, line count and height back to 0).
    fn clear(&mut self);
    /// Lays `body` out under the bodies already there (`Game.exe` 0x45DCB0) and returns
    /// the height of them all.
    fn lay_out(&mut self, body: StrRef) -> i32;
    fn glyph_count(&self) -> usize;
    fn glyph(&self, i: usize) -> BacklogGlyph;
}

const UNLOCKED: u8 = 1;
const READ: u8 = 2;
const SEEN: u8 = 4;
const ROWS: usize = 20;
const TABS: usize = 4;
/// The TIP shown; 99999 when none.
const SW_TIPSHOWN: usize = 2316;
const NONE: usize = 99999;
const SHEET: Surface = Surface::TIPSCHIPS;
/// Logical buttons of the list and the text (pad custom 28 to 35, 41, 42).
const ROW_UP: u32 = pad::CUSTOM[28];
const ROW_DOWN: u32 = pad::CUSTOM[29];
const PAGE_UP: u32 = pad::CUSTOM[30];
const PAGE_DOWN: u32 = pad::CUSTOM[31];
const TEXT_UP: u32 = pad::CUSTOM[32];
const TEXT_DOWN: u32 = pad::CUSTOM[33];
const TEXT_PAGE_UP: u32 = pad::CUSTOM[34];
const TEXT_PAGE_DOWN: u32 = pad::CUSTOM[35];
const TAB_LEFT: u32 = pad::CUSTOM[41];
const TAB_RIGHT: u32 = pad::CUSTOM[42];

/// The TIPS screen's state.
#[derive(Debug)]
pub struct TipsMenu {
    /// State bits per TIP: [`UNLOCKED`], [`READ`], [`SEEN`] (`Game.exe` 0x16D8FA8).
    state: Vec<u8>,
    /// Place of each TIP in reading order (0x16D8FAC).
    position: Vec<u16>,
    /// The four lists (0x16DAE18, 300 each) and their lengths (0x16DC0D8).
    lists: [Vec<u16>; TABS],
    tab: usize,
    scroll: usize,
    row: usize,
    shown: usize,
    text_scroll: i32,
    text_height: i32,
    /// Text keys in use: 1 scrolling, 2 paging (0x16DC100).
    text_keys: u8,
    drag_list: Option<(usize, f32)>,
    drag_text: Option<(i32, f32)>,
    emblem: Emblem,
    language: Language,
}

impl TipsMenu {
    pub fn new(language: Language) -> Self {
        Self {
            state: Vec::new(),
            position: Vec::new(),
            lists: Default::default(),
            tab: 0,
            scroll: 0,
            row: 0,
            shown: NONE,
            text_scroll: 0,
            text_height: 0,
            text_keys: 0,
            drag_list: None,
            drag_text: None,
            emblem: Emblem::default(),
            language,
        }
    }

    /// `Tips(1)` (`Game.exe` 0x459A90): sorts the TIPS, builds the lists, and shows the TIP
    /// in `$W[2316]` at once if it is unlocked. Returns the achievement that unlocks.
    pub fn open(
        &mut self,
        vars: &impl ScriptVars,
        table: &TipsTable,
        strings: &impl Strings,
        tips: &mut impl TipsState,
        body: &mut impl TipBody,
    ) -> Option<u8> {
        let n = table.len();
        // The reading's glyphs, ranked by their place in text table 2 entry 10
        // (`Game.exe` 0x458BB0). Built once per opening, as the game does.
        let order: Vec<u16> = strings
            .table(2, 10)
            .and_then(|s| text::text_of(strings, s))
            .map(|t| t.tokens().filter_map(|t| glyph_of(&t)).collect())
            .unwrap_or_default();
        let keys: Vec<Vec<u16>> = (0..n)
            .map(|tip| {
                let reading = text::text_of(strings, table.string(tip, 3));
                reading
                    .map(|t| {
                        t.tokens()
                            .filter_map(|t| glyph_of(&t))
                            .map(|g| {
                                order.iter().position(|&o| o == g).unwrap_or(order.len()) as u16
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            })
            .collect();
        let mut sorted: Vec<u16> = (0..n as u16).collect();
        // A stable sort, as the game's bubble sort.
        sorted.sort_by(|&a, &b| keys[usize::from(a)].cmp(&keys[usize::from(b)]));
        self.position = vec![0; n];
        for (place, &tip) in sorted.iter().enumerate() {
            self.position[usize::from(tip)] = place as u16;
        }
        self.refresh(tips, n);
        let state = &self.state;
        self.lists[1] = sorted
            .iter()
            .copied()
            .filter(|&t| state[usize::from(t)] & UNLOCKED != 0)
            .collect();
        self.lists[2] = sorted
            .iter()
            .copied()
            .filter(|&t| state[usize::from(t)] & (UNLOCKED | READ) == UNLOCKED)
            .collect();
        self.lists[3] = tips
            .unlock_order()
            .iter()
            .rev()
            .copied()
            .filter(|&t| !tips.bit(usize::from(t) * 3 + 1))
            .collect();
        self.lists[0] = sorted;
        self.tab = if self.lists[3].is_empty() { 0 } else { 3 };
        self.scroll = 0;
        self.row = 0;
        self.shown = NONE;
        self.text_keys = 0;
        let wanted = usize::try_from(vars.work(SW_TIPSHOWN)).unwrap_or(NONE);
        if wanted < n && self.state[wanted] & UNLOCKED != 0 {
            return self.show(wanted, table, tips, body);
        }
        None
    }

    /// `Tips(4)` (`Game.exe` 0x45A9B0): states from the system data again.
    pub fn refresh(&mut self, tips: &impl TipsState, n: usize) {
        self.state.clear();
        self.state.extend((0..n).map(|k| {
            u8::from(tips.bit(3 * k))
                | u8::from(tips.bit(3 * k + 2)) << 1
                | u8::from(tips.bit(3 * k + 1)) << 2
        }));
    }

    /// Shows `tip` and marks it read. Then the game checks its TIPS achievement
    /// (`Game.exe` 0x477B50(4)): every TIP read unlocks it.
    fn show(
        &mut self,
        tip: usize,
        table: &TipsTable,
        tips: &mut impl TipsState,
        body: &mut impl TipBody,
    ) -> Option<u8> {
        self.shown = tip;
        self.text_scroll = 0;
        let e = table.entries[tip];
        // The bodies follow one another; the last height returned is the whole text's
        // (`Game.exe` 0x459D2F assigns it in its loop).
        body.clear();
        for i in 0..e.bodies {
            self.text_height = body.lay_out(table.string(tip, 4 + i)) + 10;
        }
        self.state[tip] |= READ;
        tips.set_bit(tip * 3 + 2);
        let read = read_progress(table, tips);
        (read.done == read.total).then_some(ALL_READ)
    }

    fn list(&self) -> &[u16] {
        &self.lists[self.tab]
    }

    /// `Tips(2)` (`Game.exe` 0x459EB0). `hits` are the rectangles of the last draw.
    /// Returns the achievement that unlocks.
    pub fn update(
        &mut self,
        vars: &mut impl ScriptVars,
        table: &TipsTable,
        tips: &mut impl TipsState,
        body: &mut impl TipBody,
        input: &mut MenuInput,
        hits: &[HitRect],
    ) -> Option<u8> {
        input.tap_footer_back(hits);
        let pointer_y = input.pointer.map_or(0.0, |p| p[1]);
        if self.drag_list.is_none() && self.drag_text.is_none() {
            if input.right_click {
                input.pressed |= CANCEL;
            }
            for tab in 0..TABS {
                // INVARIANT: tab < 4.
                if input.over(hits, 10, tab as u16)
                    && input.click
                    && !self.lists[tab].is_empty()
                    && tab != self.tab
                {
                    self.scroll = 0;
                    self.row = 0;
                    self.tab = tab;
                }
            }
            for r in 0..ROWS {
                // INVARIANT: r < 20.
                if input.over(hits, 11, r as u16) {
                    self.row = r;
                    if input.click {
                        input.pressed |= ACCEPT;
                    }
                }
            }
            if input.over(hits, 13, 0) {
                if input.wheel < 0 {
                    self.scroll += 2;
                }
                if input.wheel > 0 {
                    self.scroll = self.scroll.saturating_sub(2);
                }
            }
            if input.over(hits, 13, 1) {
                if input.wheel < 0 {
                    self.text_scroll += 16;
                }
                if input.wheel > 0 {
                    self.text_scroll -= 16;
                }
            }
        }
        if !input.pointer_held {
            self.drag_list = None;
            self.drag_text = None;
        }
        let n = self.list().len();
        if input.over(hits, 12, 0) && input.pointer_held && self.drag_list.is_none() {
            self.drag_list = Some((self.scroll, pointer_y));
        }
        if let Some((from, y)) = self.drag_list {
            // The thumb travels 774 pixels for the whole list (`Game.exe` 0x45A091).
            let rows = n.saturating_sub(ROWS) as f32;
            let moved = ((pointer_y - y) * rows / 774.0) as i32;
            self.scroll = (from as i32 + moved).max(0) as usize;
        }
        self.scroll = self.scroll.min(n.saturating_sub(ROWS));
        if input.over(hits, 12, 1) && input.pointer_held && self.drag_text.is_none() {
            self.drag_text = Some((self.text_scroll, pointer_y));
        }
        if let Some((from, y)) = self.drag_text {
            let span = (self.text_height - 400) as f32;
            self.text_scroll = from + ((pointer_y - y) * span / 612.0) as i32;
        }
        self.clamp_text();
        if input.pressed & CANCEL != 0 {
            return None;
        }
        if input.pressed & ACCEPT != 0 && n != 0 {
            let tip = usize::from(self.list()[(self.scroll + self.row).min(n - 1)]);
            if self.state[tip] & UNLOCKED != 0 && self.shown != tip {
                vars.set_work(SW_TIPSHOWN, tip as i32);
                return self.show(tip, table, tips, body);
            }
            return None;
        }
        self.text_keys(input);
        if n != 0 {
            self.list_keys(input, n);
        }
        if input.repeated & TAB_LEFT != 0 {
            loop {
                self.tab = (self.tab + TABS - 1) % TABS;
                if !self.list().is_empty() {
                    break;
                }
            }
            self.scroll = 0;
            self.row = 0;
        }
        if input.repeated & TAB_RIGHT != 0 {
            loop {
                self.tab = (self.tab + 1) % TABS;
                if !self.list().is_empty() {
                    break;
                }
            }
            self.scroll = 0;
            self.row = 0;
        }
        None
    }
    fn clamp_text(&mut self) {
        self.text_scroll = self.text_scroll.max(0);
        if self.text_height <= 400 {
            self.text_scroll = 0;
        } else {
            self.text_scroll = self.text_scroll.min(self.text_height - 400);
        }
    }

    /// The body: the right stick scrolls 8 a frame, or pages by 400 (`Game.exe` 0x45A439).
    fn text_keys(&mut self, input: &MenuInput) {
        let scrolling = input.held & (TEXT_UP | TEXT_DOWN) != 0;
        let paging = input.held & (TEXT_PAGE_UP | TEXT_PAGE_DOWN) != 0;
        match self.text_keys {
            1 if !scrolling => self.text_keys = 0,
            2 if !paging => self.text_keys = 0,
            _ => {}
        }
        if self.text_keys == 0 {
            if scrolling {
                self.text_keys = 1;
            } else if paging {
                self.text_keys = 2;
            }
        }
        let h = self.text_height;
        match self.text_keys {
            1 => {
                if input.held & TEXT_UP != 0 {
                    self.text_scroll = (self.text_scroll - 8).max(0);
                }
                if input.held & TEXT_DOWN != 0 {
                    if self.text_scroll < h - 0x198 {
                        self.text_scroll += 8;
                    } else if h > 400 {
                        self.text_scroll = h - 400;
                    }
                }
            }
            2 => {
                if input.repeated & TEXT_PAGE_UP != 0 {
                    self.text_scroll = (self.text_scroll - 400).max(0);
                }
                if input.repeated & TEXT_PAGE_DOWN != 0 {
                    if self.text_scroll < h - 800 {
                        self.text_scroll += 400;
                    } else if h > 400 {
                        self.text_scroll = h - 400;
                    }
                }
            }
            _ => {}
        }
    }

    /// Rows and pages of the list (`Game.exe` 0x45A5A0 to 0x45A7C1).
    fn list_keys(&mut self, input: &MenuInput, n: usize) {
        if input.repeated & ROW_UP != 0 {
            if self.row == 0 && self.scroll == 0 {
                if n > ROWS {
                    self.scroll = n - ROWS;
                    self.row = ROWS - 1;
                } else {
                    self.row = n - 1;
                }
            } else if self.row == 0 {
                self.scroll -= 1;
            } else {
                self.row -= 1;
            }
        }
        if input.repeated & ROW_DOWN != 0 {
            if self.row + self.scroll < n - 1 {
                if self.row == ROWS - 1 {
                    self.scroll += 1;
                } else {
                    self.row += 1;
                }
            } else {
                self.scroll = 0;
                self.row = 0;
            }
        }
        if input.repeated & PAGE_UP != 0 {
            if n <= ROWS {
                self.row = if self.row == 0 { n - 1 } else { 0 };
            } else if self.scroll == 0 {
                if self.row != 0 {
                    self.row = 0;
                } else {
                    self.scroll = n - ROWS;
                    self.row = ROWS - 1;
                }
            } else {
                self.scroll = self.scroll.saturating_sub(ROWS);
            }
        }
        if input.repeated & PAGE_DOWN != 0 {
            if n <= ROWS {
                self.row = if self.row == 0 { n - 1 } else { 0 };
            } else {
                let last = n - ROWS;
                if self.scroll != last {
                    self.scroll = (self.scroll + ROWS).min(last);
                } else if self.row != ROWS - 1 {
                    self.row = ROWS - 1;
                } else {
                    self.scroll = 0;
                    self.row = 0;
                }
            }
        }
    }

    /// `Game.exe` 0x458D30: the tabs, the list, the TIP shown, at the fade in
    /// [`SW_SCREENCT`]. Drawing a new TIP's row marks it seen, as the game does.
    pub fn draw(
        &mut self,
        vars: &impl ScriptVars,
        table: &TipsTable,
        strings: &impl Strings,
        tips: &mut impl TipsState,
        body: &impl TipBody,
        out: &mut DrawList,
    ) {
        let count = vars.work(SW_SCREENCT);
        let a = count * 8;
        let full = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        out.sprite(Surface::SYSM_TIPS, full, 0.0, 0.0, a);
        crate::input::footer_back(out, 1660.0);
        out.push(DrawCmd::Masked {
            surface: SHEET,
            src: full,
            mask: SHEET,
            mask_at: [0.0, 1086.0],
            dst: [0.0, 0.0],
            color: 0xFF_FFFF,
            level: ((count as u32 * 0x880) >> 8) as i32,
            range: 16,
            blend: Blend::Alpha,
        });
        for tab in 0..TABS {
            let x = (114 + 156 * tab) as f32;
            let sy = if self.lists[tab].is_empty() {
                54.0
            } else if tab == self.tab {
                102.0
            } else {
                6.0
            };
            out.sprite(SHEET, Rect::new(x + 1812.0, sy, 150.0, 42.0), x, 114.0, a);
        }
        let n = self.list().len();
        if n != 0 {
            let bar = Rect::new(1926.0, 150.0, 594.0, 42.0);
            out.sprite(SHEET, bar, 114.0, (self.row * 42 + 165) as f32, a);
            let thumb = if n <= ROWS {
                156.0
            } else {
                (self.scroll * 0x306 / (n - ROWS) + 156) as f32
            };
            out.sprite(SHEET, Rect::new(2844.0, 6.0, 30.0, 84.0), 708.0, thumb, a);
            out.hit(12, 0, Rect::new(708.0, thumb, 30.0, 84.0));
            for r in 0..ROWS.min(n - self.scroll) {
                let tip = usize::from(self.lists[self.tab][self.scroll + r]);
                let y = (168 + 42 * r) as f32;
                // The game draws (2526, 78, 66, 36) at `Game.exe` 0x459230, though the sheet's
                // badge lies at about (2553, 81, 59, 29), in the original sheet as in the
                // French one: the badge shows cut, with a corner of the current tab. Kept.
                // SEEN is only read back at the next opening, so the badge stays meanwhile.
                if self.state[tip] & (UNLOCKED | SEEN) == UNLOCKED {
                    self.state[tip] |= 8;
                    tips.set_bit(tip * 3 + 1);
                    out.sprite(SHEET, Rect::new(2526.0, 78.0, 66.0, 36.0), 114.0, y, a);
                }
                // INVARIANT: r < 20.
                out.hit(11, r as u16, Rect::new(114.0, y, 594.0, 42.0));
            }
            self.draw_rows(table, strings, a, out);
        }
        if self.shown != NONE && self.state[self.shown] & UNLOCKED != 0 {
            self.draw_shown(table, strings, body, a, out);
        }
        self.emblem.draw(out, Which::Tips, a);
        for tab in 0..TABS {
            // INVARIANT: tab < 4.
            out.hit(
                10,
                tab as u16,
                Rect::new((114 + 156 * tab) as f32, 114.0, 150.0, 42.0),
            );
        }
        out.hit(13, 0, Rect::new(114.0, 162.0, 624.0, 846.0));
        out.hit(13, 1, Rect::new(780.0, 300.0, 1038.0, 708.0));
    }

    /// Number, "No." label and title of each row, in the 1280x720 space.
    fn draw_rows(&self, table: &TipsTable, strings: &impl Strings, a: Alpha, out: &mut DrawList) {
        let list = self.list();
        let run = |x, y, max_width, color, size| TextRun {
            font: crate::text::Font::Main,
            x,
            y,
            max_width,
            color,
            size,
            alpha: a,
        };
        for r in 0..ROWS.min(list.len() - self.scroll) {
            let tip = usize::from(list[self.scroll + r]);
            // INVARIANT: r < 20.
            let y = 0x71 + 0x1C * r as i32;
            let mut buf = [0u8; 20];
            let number = text::padded(i64::from(self.position[tip]) + 1, 3, &mut buf);
            text::draw_ascii(out, number, [0x7D, y], 24, 0, a);
            text::draw_ascii(out, number, [0x7C, y - 1], 24, 0xFF_FFFF, a);
            if let Some(label) = strings.table(2, 8) {
                text::draw_from(out, strings, label, 4, run(0xA5, y, 300, 0, 24));
                text::draw_from(out, strings, label, 4, run(0xA4, y - 1, 300, 0xFF_FFFF, 24));
            }
            let state = self.state[tip];
            let (title, width, color) = if state & UNLOCKED == 0 {
                (strings.table(2, 7), 300, 0x77_7777)
            } else {
                let color = if state & READ == 0 {
                    0x44_DD66
                } else {
                    0xFF_FFFF
                };
                (Some(table.string(tip, 1)), 0x124, color)
            };
            if let Some(title) = title {
                text::draw(out, strings, title, run(0xB1, y, width, 0, 24));
                text::draw(out, strings, title, run(0xB0, y - 1, width, color, 24));
            }
        }
    }

    /// The TIP shown: number, title, subtitle, category, body and its scroll bar.
    fn draw_shown(
        &self,
        table: &TipsTable,
        strings: &impl Strings,
        body: &impl TipBody,
        a: Alpha,
        out: &mut DrawList,
    ) {
        let tip = self.shown;
        let run = |x, y, max_width, color, size| TextRun {
            font: crate::text::Font::Main,
            x,
            y,
            max_width,
            color,
            size,
            alpha: a,
        };
        let mut digits = [0; 10];
        let number = text::number_glyphs(i64::from(self.position[tip]) + 1, 3, false, &mut digits);
        text::draw_glyphs(out, number, [0x249, 0x35], 20, 0, a);
        text::draw_glyphs(out, number, [0x248, 0x34], 20, 0xFF_FFFF, a);
        // Only in Japanese (`Game.exe` 0x4597CF), where it gives the title's reading.
        if self.language == Language::Japanese {
            let subtitle = table.string(tip, 2);
            text::draw(out, strings, subtitle, run(0x21D, 0x89, 0x290, 0, 20));
            text::draw(
                out,
                strings,
                subtitle,
                run(0x21C, 0x88, 0x290, 0xFF_3D00, 20),
            );
        }
        let title = table.string(tip, 1);
        text::draw(out, strings, title, run(0x219, 0x59, 0x298, 0, 0x24));
        text::draw(
            out,
            strings,
            title,
            run(0x218, 0x58, 0x298, 0xFF_FFFF, 0x24),
        );
        let category = table.string(tip, 0);
        text::draw(out, strings, category, run(0x3B5, 0x35, 0xF8, 0, 24));
        text::draw(
            out,
            strings,
            category,
            run(0x3B4, 0x34, 0xF8, 0xFF_FFFF, 24),
        );
        self.draw_body(body, a, out);
        let thumb = if self.text_height > 400 {
            (self.text_scroll * 0x264 / (self.text_height - 400) + 0x126) as f32
        } else {
            294.0
        };
        out.sprite(SHEET, Rect::new(2844.0, 6.0, 30.0, 84.0), 1791.0, thumb, a);
        out.hit(12, 1, Rect::new(1791.0, thumb, 30.0, 84.0));
    }

    /// `Game.exe` 0x45DFC0: the body's glyphs at (540, 236 - scroll), shown between 168
    /// and 996, faded by the strip at x 3054 of `tipschips`; a black pass then a white one.
    fn draw_body(&self, body: &impl TipBody, a: Alpha, out: &mut DrawList) {
        let (x0, y0) = (0x21C, 0xEC - self.text_scroll);
        for color in [0, 0xFF_FFFF] {
            for i in 0..body.glyph_count() {
                let BacklogGlyph::Glyph {
                    code,
                    x,
                    y,
                    src,
                    size,
                    ..
                } = body.glyph(i)
                else {
                    continue;
                };
                let gy = i32::from(y) + y0;
                if !(0xA8 < i32::from(size[1]) + gy && gy < 0xA8 + 0x33C) {
                    continue;
                }
                let (col, row) = (u32::from(code & 63), u32::from(code >> 6));
                let mut cell = Rect::new(
                    (col * 32 + 1) as f32 * 1.5,
                    (row * 32 + 1) as f32 * 1.5,
                    (f32::from(src[0]) - 2.0) * 1.5,
                    (f32::from(src[1]) - 2.0) * 1.5,
                );
                let mut surface = Surface::FONT_A;
                if cell.y > 4080.0 {
                    cell.y -= 4080.0;
                    surface = Surface::FONT_B;
                }
                let gx = i32::from(x) + x0 + 1;
                let dst = Rect::new(
                    gx as f32 * 1.5,
                    (gy + 1) as f32 * 1.5,
                    f32::from(size[0]) * 1.5,
                    f32::from(size[1]) * 1.5,
                );
                out.push(DrawCmd::Faded {
                    surface,
                    src: cell,
                    dst,
                    mask: SHEET,
                    mask_src: Rect::new(3054.0, dst.y, 12.0, dst.h),
                    color,
                    alpha: a,
                });
            }
        }
    }

    /// The emblem turns.
    pub fn is_animating(&self) -> bool {
        true
    }
}

fn glyph_of(token: &Result<impacto_vm::text::Token, impacto_vm::TextError>) -> Option<u16> {
    match token {
        Ok(impacto_vm::text::Token::Glyph(g)) => Some(*g),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;
    use crate::text::testing::Glyphs;

    /// Three TIPS; strings: table 2 at 20.. (order string 30), TIP k at 40 + 10k.
    struct Fixture {
        strings: Glyphs,
        table: TipsTable,
    }

    impl Fixture {
        fn new() -> Self {
            let mut strings: Vec<Vec<u16>> = vec![vec![]; 80];
            strings[30] = vec![0x100, 0x101, 0x102];
            for (k, reading) in [(0, 0x102), (1, 0x100), (2, 0x101)] {
                let first = 40 + 10 * k;
                strings[first] = vec![0x200];
                strings[first + 1] = vec![0x201, 0x202];
                strings[first + 3] = vec![reading];
                strings[first + 4] = vec![0x203; 3];
            }
            let refs: Vec<&[u16]> = strings.iter().map(Vec::as_slice).collect();
            let mut words = Vec::new();
            for k in 0..3u16 {
                let first = 40 + 10 * k;
                for w in [1, first, first + 1, first + 2, first + 3, first + 4] {
                    words.extend_from_slice(&w.to_le_bytes());
                }
            }
            words.extend_from_slice(&0xFFu16.to_le_bytes());
            Self {
                strings: Glyphs::of(&refs),
                table: TipsTable::load(0, &words),
            }
        }
    }

    #[derive(Default)]
    struct State {
        bits: Vec<bool>,
        order: Vec<u16>,
    }

    impl TipsState for State {
        fn bit(&self, n: usize) -> bool {
            self.bits.get(n).copied().unwrap_or(false)
        }
        fn set_bit(&mut self, n: usize) {
            if self.bits.len() <= n {
                self.bits.resize(n + 1, false);
            }
            self.bits[n] = true;
        }
        fn unlock_order(&self) -> &[u16] {
            &self.order
        }
    }

    struct Body;

    impl TipBody for Body {
        fn clear(&mut self) {}
        fn lay_out(&mut self, _: StrRef) -> i32 {
            900
        }
        fn glyph_count(&self) -> usize {
            0
        }
        fn glyph(&self, _: usize) -> BacklogGlyph {
            BacklogGlyph::Marker(0)
        }
    }

    /// Bodies 100 high, each laid out under the ones before, as the message engine does.
    #[derive(Default)]
    struct Stacked(i32);

    impl TipBody for Stacked {
        fn clear(&mut self) {
            self.0 = 0;
        }
        fn lay_out(&mut self, _: StrRef) -> i32 {
            self.0 += 100;
            self.0
        }
        fn glyph_count(&self) -> usize {
            0
        }
        fn glyph(&self, _: usize) -> BacklogGlyph {
            BacklogGlyph::Marker(0)
        }
    }

    #[test]
    fn a_finger_picks_a_tab_shows_a_tip_and_leaves() {
        let f = Fixture::new();
        let mut state = State::default();
        state.set_bit(0);
        state.set_bit(3);
        let mut menu = open(&f, &mut state);
        let mut vars = Vars::new();
        vars.set_work(SW_SCREENCT, 32);
        vars.set_work(SW_TIPSHOWN, NONE as i32);
        let mut tap = |menu: &mut TipsMenu, state: &mut State, (layer, index): (u8, u16)| {
            let mut list = DrawList::with_capacity(512);
            menu.draw(&vars, &f.table, &f.strings, state, &Body, &mut list);
            let mut input = crate::input::tap_on(list.hits(), layer, index);
            menu.update(
                &mut vars,
                &f.table,
                state,
                &mut Body,
                &mut input,
                list.hits(),
            );
            input
        };
        tap(&mut menu, &mut state, (10, 0));
        assert_eq!(menu.tab, 0);
        tap(&mut menu, &mut state, (11, 0));
        assert_eq!(menu.shown, usize::from(menu.lists[0][0]), "the row tapped");
        let footer = (crate::input::LAYER_FOOTER, crate::input::FOOTER_BACK);
        let back = tap(&mut menu, &mut state, footer);
        assert!(back.right_click);
    }

    #[test]
    fn each_tip_lays_its_text_out_from_an_empty_page() {
        let f = Fixture::new();
        let mut state = State::default();
        let mut menu = open(&f, &mut state);
        let mut body = Stacked::default();
        menu.show(0, &f.table, &mut state, &mut body);
        assert_eq!(menu.text_height, 110);
        menu.show(1, &f.table, &mut state, &mut body);
        assert_eq!(menu.text_height, 110, "not under the last TIP's text");
    }

    fn open(f: &Fixture, state: &mut State) -> TipsMenu {
        let mut menu = TipsMenu::new(Language::English);
        let mut vars = Vars::new();
        vars.set_work(SW_TIPSHOWN, NONE as i32);
        menu.open(&vars, &f.table, &f.strings, state, &mut Body);
        menu
    }

    #[test]
    fn the_table_reads_entries_until_0xff() {
        let f = Fixture::new();
        assert_eq!(f.table.len(), 3);
        assert_eq!(f.table.string(1, 1).index, 51);
    }

    #[test]
    fn lists_sort_by_reading_and_new_tips_open_their_tab() {
        let f = Fixture::new();
        let mut state = State::default();
        state.set_bit(0); // TIP 0 unlocked
        state.set_bit(3); // TIP 1 unlocked
        state.set_bit(3 + 2); // and read
        state.order = vec![1, 0];
        let menu = open(&f, &mut state);
        assert_eq!(menu.lists[0], [1, 2, 0], "readings 0x100, 0x101, 0x102");
        assert_eq!(menu.lists[1], [1, 0]);
        assert_eq!(menu.lists[2], [0]);
        assert_eq!(menu.lists[3], [0, 1], "newest first");
        assert_eq!(menu.tab, 3);
    }

    #[test]
    fn picking_a_tip_shows_it_and_marks_it_read() {
        let f = Fixture::new();
        let mut state = State::default();
        state.set_bit(0);
        let mut menu = open(&f, &mut state);
        menu.tab = 1;
        let mut vars = Vars::new();
        let mut input = MenuInput {
            pressed: ACCEPT,
            ..MenuInput::default()
        };
        let achievement = menu.update(&mut vars, &f.table, &mut state, &mut Body, &mut input, &[]);
        assert_eq!(menu.shown, 0);
        assert_eq!(vars.work(SW_TIPSHOWN), 0);
        assert!(state.bit(2));
        assert_eq!(menu.text_height, 910);
        assert_eq!(achievement, None, "two TIPS left unread");
    }

    #[test]
    fn reading_the_last_tip_unlocks_the_achievement() {
        let f = Fixture::new();
        let mut state = State::default();
        for k in 0..3 {
            state.set_bit(3 * k);
        }
        state.set_bit(3 + 2);
        state.set_bit(6 + 2);
        let mut menu = open(&f, &mut state);
        menu.tab = 1;
        menu.row = 2;
        let mut input = MenuInput {
            pressed: ACCEPT,
            ..MenuInput::default()
        };
        let achievement = menu.update(
            &mut Vars::new(),
            &f.table,
            &mut state,
            &mut Body,
            &mut input,
            &[],
        );
        assert_eq!(achievement, Some(ALL_READ));
    }

    #[test]
    fn locked_tips_cannot_be_shown() {
        let f = Fixture::new();
        let mut state = State::default();
        let mut menu = open(&f, &mut state);
        let mut vars = Vars::new();
        let mut input = MenuInput {
            pressed: ACCEPT,
            ..MenuInput::default()
        };
        menu.update(&mut vars, &f.table, &mut state, &mut Body, &mut input, &[]);
        assert_eq!(menu.shown, NONE);
    }

    #[test]
    fn rows_wrap_at_both_ends() {
        let f = Fixture::new();
        let mut state = State::default();
        let mut menu = open(&f, &mut state);
        let mut vars = Vars::new();
        let mut step = |m: &mut TipsMenu, bits: u32| {
            let mut input = MenuInput {
                repeated: bits,
                ..MenuInput::default()
            };
            m.update(&mut vars, &f.table, &mut state, &mut Body, &mut input, &[]);
            m.row
        };
        assert_eq!(step(&mut menu, ROW_UP), 2);
        assert_eq!(step(&mut menu, ROW_DOWN), 0);
    }
}
