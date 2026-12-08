//! The save, load and quick load screens: `SaveMenu`, ported from `Game.exe` (handler
//! 0x485F10; init 0x455F90, update 0x456030, draw 0x454F80).
//!
//! `_Startup_win.scx` opens one with `SaveMenu(0, mode)` (0 quick load, 1 save, 2 load),
//! fades it in with `$W[2147]` ([`SW_SCREENCT`], 0 to 16) and calls `SaveMenu(1)` every frame
//! until the player picks a slot or leaves; the script then saves, asks to overwrite or
//! loads. The picked slot is left in `$W[3723]` (number), `$W[3724]` (kind: 1 save, 2 quick
//! save), `$W[3722]` (its state) and `$W[3726]` (its chapter); flag 1245 tells whether it
//! is protected.
//!
//! 48 slots, 6 pages of 8 in two columns. Up and down move in a column, left and right
//! across columns and on to the next page; the tabs, the mouse wheel and the pointer work
//! too, and Y (or the lock button under each slot) protects a save. Quick saves are shown
//! in the order the save system keeps them (`Game.exe` 0x2ED0700), so their slot numbers
//! need not follow. No sound from here: the game's calls go to an empty function
//! (0x489C20); the scripts play them.

use crate::draw::{Alpha, Blend, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::emblem::{Emblem, Which};
use crate::input::{ACCEPT, CANCEL, DOWN, LEFT, LOCK, MenuInput, RIGHT, UP};
use crate::script::{SW_SCREENCT, ScriptVars};
use crate::text::{self, Strings, TextRun};

/// What the screen is for, the second byte of `SaveMenu(0, mode)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveMode {
    QuickLoad = 0,
    Save = 1,
    Load = 2,
}

impl SaveMode {
    pub fn from_byte(mode: u8) -> Option<Self> {
        Some(match mode {
            0 => Self::QuickLoad,
            1 => Self::Save,
            2 => Self::Load,
            _ => return None,
        })
    }
}

/// The two sets of 48 slots (`Game.exe` 0x479330: 1 at 0x1E13B50, 2 at 0x19A3750).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveKind {
    Normal = 1,
    Quick = 2,
}

/// A slot's state, the first word of its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotStatus {
    Empty,
    Saved,
    /// The game says "corrupted data".
    Broken,
    /// Anything else: the game draws no text for it.
    Unknown(u16),
}

impl SlotStatus {
    pub fn from_word(word: u16) -> Self {
        match word {
            0 => Self::Empty,
            1 => Self::Saved,
            2 => Self::Broken,
            w => Self::Unknown(w),
        }
    }

    fn word(self) -> u16 {
        match self {
            Self::Empty => 0,
            Self::Saved => 1,
            Self::Broken => 2,
            Self::Unknown(w) => w,
        }
    }
}

/// The header of a slot, as the screen reads it (0x17AC0 bytes per slot in the game).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotInfo {
    pub status: SlotStatus,
    /// When it was saved: year, month, day, hour, minute, second (header bytes 8 to 0xE).
    pub date: [u16; 6],
    /// Play time in seconds (0x10).
    pub play_seconds: u32,
    /// Chapter, an index into text table 1 (0x14).
    pub chapter: u32,
    /// Protected against overwriting (bit 0 of 0x1C).
    pub locked: bool,
}

impl SlotInfo {
    pub const EMPTY: Self = Self {
        status: SlotStatus::Empty,
        date: [0; 6],
        play_seconds: 0,
        chapter: 0,
        locked: false,
    };
}

/// The save system, as the screen sees it. The VM's save system implements it.
pub trait SaveData {
    fn slot(&self, kind: SaveKind, index: usize) -> SlotInfo;
    /// `Game.exe` 0x47A380.
    fn set_locked(&mut self, kind: SaveKind, index: usize, locked: bool);
    /// The quick save shown at `position` (`Game.exe` 0x2ED0700).
    fn quick_slot(&self, position: usize) -> usize;
    /// Every quick save slot is used (`Game.exe` 0x479090).
    fn quick_saves_full(&self) -> bool;
    /// The slot saved last, where a save or load screen opens (`Game.exe` 0x5C8CC0).
    fn last_saved(&self) -> Option<usize>;
}

const SLOTS: usize = 48;
const PER_PAGE: usize = 8;
const PAGES: usize = 6;

// What the screen leaves to the script.
const SW_SLOTSTATUS: usize = 3722;
const SW_SLOTNUMBER: usize = 3723;
const SW_SLOTKIND: usize = 3724;
const SW_SLOTCHAPTER: usize = 3726;
const SF_SLOTLOCKED: usize = 1245;
const SF_QUICKSAVEFULL: usize = crate::script::SF_QUICKSAVEFULL;
/// Set when a protection changed.
const SF_LOCKCHANGED: usize = 1247;
/// Set when the screen opens; while clear, the slot under the cursor shows no picture.
const SF_SHOWCURSORTHUMB: usize = 1846;

/// `savemenu` (slot 159) rectangles (`Game.exe` 0x454F80).
const SHEET: Surface = Surface::SAVEMENU;
const PANEL: Rect = Rect::new(0.0, 0.0, 1680.0, 1014.0);
const PANEL_MASK_AT: [f32; 2] = [0.0, 1020.0];
const PANEL_AT: [f32; 2] = [156.0, 0.0];
const PAGE_MARK: Rect = Rect::new(2130.0, 132.0, 90.0, 30.0);
const TAB_HOVER: Rect = Rect::new(2232.0, 132.0, 102.0, 54.0);
const PAGE_OF: Rect = Rect::new(2274.0, 84.0, 48.0, 36.0);
const FRAME: Rect = Rect::new(1686.0, 84.0, 288.0, 162.0);
const NO_DATA: Rect = Rect::new(1980.0, 84.0, 144.0, 78.0);
const GLOW: Rect = Rect::new(1686.0, 330.0, 792.0, 186.0);
const COLUMN_X: [i32; 2] = [210, 1014];
const ROW_Y: [i32; 4] = [126, 324, 522, 720];

/// The state of a save screen.
#[derive(Debug)]
pub struct SaveMenu {
    mode: SaveMode,
    kind: SaveKind,
    page: usize,
    /// 0 to 7: 0 to 3 down the left column, 4 to 7 down the right one.
    cursor: usize,
    lock_hover: Option<usize>,
    tab_hover: Option<usize>,
    blink: u32,
    emblem: Emblem,
}

impl Default for SaveMenu {
    fn default() -> Self {
        Self {
            mode: SaveMode::Load,
            kind: SaveKind::Normal,
            page: 0,
            cursor: 0,
            lock_hover: None,
            tab_hover: None,
            blink: 0,
            emblem: Emblem::default(),
        }
    }
}

impl SaveMenu {
    /// `SaveMenu(0, mode)` (`Game.exe` 0x455F90): opens on the slot saved last, or on the
    /// newest save for quick load.
    pub fn init(&mut self, mode: SaveMode, vars: &mut impl ScriptVars, saves: &impl SaveData) {
        vars.set_flag(SF_SHOWCURSORTHUMB, true);
        self.mode = mode;
        self.kind = if mode == SaveMode::QuickLoad {
            SaveKind::Quick
        } else {
            SaveKind::Normal
        };
        let start = match (mode, saves.last_saved()) {
            (SaveMode::QuickLoad, _) | (_, None) => self.newest(saves),
            (_, Some(slot)) => slot.min(SLOTS - 1),
        };
        self.lock_hover = None;
        self.tab_hover = None;
        self.page = start / PER_PAGE;
        self.cursor = start % PER_PAGE;
    }

    /// The slot shown at `position`.
    fn slot_at(&self, saves: &impl SaveData, position: usize) -> usize {
        match self.kind {
            SaveKind::Quick => saves.quick_slot(position),
            SaveKind::Normal => position,
        }
    }

    /// `Game.exe` 0x455EF0: the position of the newest save, 0 when there is none.
    fn newest(&self, saves: &impl SaveData) -> usize {
        let mut best = 0;
        for position in 0..SLOTS {
            let slot = self.slot_at(saves, position);
            let candidate = self.slot_at(saves, best);
            let this = saves.slot(self.kind, slot);
            if this.status != SlotStatus::Saved || candidate == slot {
                continue;
            }
            let other = saves.slot(self.kind, candidate);
            if other.status != SlotStatus::Saved || other.date < this.date {
                best = position;
            }
        }
        best
    }

    /// `SaveMenu(1)` (`Game.exe` 0x456030). `hits` are the rectangles of the last draw.
    pub fn update(
        &mut self,
        vars: &mut impl ScriptVars,
        saves: &mut impl SaveData,
        input: &mut MenuInput,
        hits: &[HitRect],
    ) {
        input.tap_footer_back(hits);
        if input.right_click {
            input.pressed |= CANCEL;
        }
        self.lock_hover = None;
        let mut clicked = false;
        for k in 0..PER_PAGE {
            // INVARIANT: k < 8.
            if input.over(hits, 2, k as u16) {
                self.lock_hover = Some(k);
                self.cursor = k;
                if input.click {
                    input.pressed |= LOCK;
                    clicked = true;
                    break;
                }
            }
        }
        if !clicked {
            for k in 0..PER_PAGE {
                // INVARIANT: k < 8.
                if input.over(hits, 0, k as u16) {
                    self.cursor = k;
                    if input.click {
                        input.pressed |= ACCEPT;
                        break;
                    }
                }
            }
        }
        let slot = self.slot_at(saves, self.page * PER_PAGE + self.cursor);
        if input.pressed & LOCK != 0 {
            let info = saves.slot(self.kind, slot);
            if info.status == SlotStatus::Saved {
                saves.set_locked(self.kind, slot, !info.locked);
                // The game passes 0 here when a global it never sets is nonzero.
                vars.set_flag(SF_QUICKSAVEFULL, saves.quick_saves_full());
                vars.set_flag(SF_LOCKCHANGED, true);
                return;
            }
        }
        if input.pressed & ACCEPT != 0 {
            let info = saves.slot(self.kind, slot);
            vars.set_work(SW_SLOTSTATUS, i32::from(info.status.word()));
            // INVARIANT: chapters and slot numbers are small.
            vars.set_work(SW_SLOTCHAPTER, info.chapter as i32);
            vars.set_work(SW_SLOTNUMBER, slot as i32);
            vars.set_work(SW_SLOTKIND, self.kind as i32);
            vars.set_flag(SF_SLOTLOCKED, info.locked);
            return;
        }
        let c = &mut self.cursor;
        if input.fast & UP != 0 {
            *c = if *c == 0 || *c == 4 { *c + 3 } else { *c - 1 };
        }
        if input.fast & DOWN != 0 {
            *c = if *c == 3 || *c == 7 { *c - 3 } else { *c + 1 };
        }
        if input.repeated & LEFT != 0 {
            if *c < 4 {
                self.page = (self.page + PAGES - 1) % PAGES;
                *c += 4;
            } else {
                *c -= 4;
            }
        }
        if input.repeated & RIGHT != 0 {
            if *c < 4 {
                *c += 4;
            } else {
                *c -= 4;
                self.page = (self.page + 1) % PAGES;
            }
        }
        self.tab_hover = None;
        for tab in 0..PAGES {
            // INVARIANT: tab < 6.
            if input.over(hits, 1, tab as u16) {
                self.tab_hover = Some(tab);
                if input.click {
                    self.page = tab;
                    return;
                }
            }
        }
        if input.wheel > 0 {
            self.page = (self.page + PAGES - 1) % PAGES;
        }
        if input.wheel < 0 {
            self.page = (self.page + 1) % PAGES;
        }
    }

    /// `Game.exe` 0x454F80: draws the screen at the fade in [`SW_SCREENCT`], advances its
    /// animations, and registers the hit rectangles. Thumbnails are [`Surface::thumbnail`].
    pub fn draw(
        &mut self,
        vars: &impl ScriptVars,
        saves: &impl SaveData,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        let count = vars.work(SW_SCREENCT);
        let alpha = count * 16;
        crate::input::footer_back(out, 1686.0);
        out.sprite(
            Surface::SYSM_SAVEMENU,
            Rect::new(0.0, 0.0, 1920.0, 1080.0),
            0.0,
            0.0,
            alpha,
        );
        out.push(DrawCmd::Masked {
            surface: SHEET,
            src: PANEL,
            mask: SHEET,
            mask_at: PANEL_MASK_AT,
            dst: PANEL_AT,
            color: 0xFF_FFFF,
            level: ((count as u32 * 0x1100) >> 8) as i32,
            range: 16,
            blend: Blend::Alpha,
        });
        self.blink = (self.blink + 1) & 31;
        let v = if self.blink > 15 {
            32 - self.blink
        } else {
            self.blink
        };
        let glow = (((v * alpha as u32) & 0x0FFF_FFFF) >> 4) as Alpha;
        // INVARIANT: page < 6 and tabs < 6: these products are small.
        let page = self.page as f32;
        out.sprite(SHEET, PAGE_MARK, page * 90.0 + 348.0, 954.0, alpha);
        if let Some(tab) = self.tab_hover {
            out.sprite(SHEET, TAB_HOVER, tab as f32 * 90.0 + 342.0, 942.0, alpha);
        }
        let digit = Rect::new(page * 36.0 + 2328.0, 84.0, 36.0, 36.0);
        out.sprite(SHEET, digit, 888.0, 948.0, alpha);
        out.sprite(SHEET, PAGE_OF, 912.0, 948.0, alpha);
        let show_cursor_thumb = vars.flag(SF_SHOWCURSORTHUMB);
        let label_x = match self.mode {
            SaveMode::QuickLoad => 1986.0,
            SaveMode::Save => 1686.0,
            SaveMode::Load => 1836.0,
        };
        for k in 0..PER_PAGE {
            let (x, y) = (COLUMN_X[k / 4], ROW_Y[k % 4]);
            let slot = self.slot_at(saves, self.page * PER_PAGE + k);
            let saved = saves.slot(self.kind, slot).status == SlotStatus::Saved;
            let (fx, fy) = ((x - 6) as f32, y as f32);
            out.sprite(SHEET, FRAME, fx, fy, alpha);
            if (k == self.cursor && !show_cursor_thumb) || !saved {
                out.sprite(SHEET, NO_DATA, fx + 300.0, fy + 84.0, alpha);
            } else {
                let dst = Rect::new(x as f32, (y + 6) as f32, 276.0, 150.0);
                let thumb = Surface::thumbnail(self.kind == SaveKind::Quick, slot);
                out.stretched(thumb, Rect::new(0.0, 0.0, 0.0, 0.0), dst, 0xFF_FFFF, alpha);
                let label = Rect::new(label_x, 0.0, 144.0, 78.0);
                out.sprite(SHEET, label, fx + 300.0, fy + 84.0, alpha);
            }
        }
        self.draw_texts(saves, strings, alpha, out);
        for k in 0..PER_PAGE {
            if k == self.cursor {
                let (x, y) = (COLUMN_X[k / 4] - 6, ROW_Y[k % 4]);
                out.push(DrawCmd::Sprite {
                    surface: SHEET,
                    src: GLOW,
                    dst: Rect::new((x - 12) as f32, (y - 12) as f32, GLOW.w, GLOW.h),
                    color: 0xFF_FFFF,
                    alpha: glow,
                    blend: Blend::Add,
                });
            }
        }
        let which = match self.mode {
            SaveMode::QuickLoad => Which::QuickLoad,
            SaveMode::Save => Which::Save,
            SaveMode::Load => Which::Load,
        };
        self.emblem.draw(out, which, alpha);
        for k in 0..PER_PAGE {
            let x = (k >> 2) as f32 * 804.0 + 198.0;
            let y = (k & 3) as f32 * 198.0 + 120.0;
            // INVARIANT: k < 8.
            out.hit(0, k as u16, Rect::new(x, y, 780.0, 174.0));
        }
        for tab in 0..PAGES {
            // INVARIANT: tab < 6.
            out.hit(
                1,
                tab as u16,
                Rect::new(348.0 + 90.0 * tab as f32, 954.0, 84.0, 30.0),
            );
        }
    }

    /// The texts of the slots, in the 1280x720 layout space, and the lock buttons.
    fn draw_texts(
        &self,
        saves: &impl SaveData,
        strings: &impl Strings,
        alpha: Alpha,
        out: &mut DrawList,
    ) {
        let color = match self.mode {
            SaveMode::QuickLoad => 0xCA_0000,
            SaveMode::Save => 0x00_A1EC,
            SaveMode::Load => 0xFF_8A00,
        };
        let run = |x, y, max_width, color, size| TextRun {
            font: crate::text::Font::Main,
            x,
            y,
            max_width,
            color,
            size,
            alpha,
        };
        for k in 0..PER_PAGE {
            let (col, row) = (k / 4, k % 4);
            // INVARIANT: col < 2, row < 4.
            let tx = (408 + col as i32 * 1608) / 3;
            let ty = (252 + row as i32 * 396) / 3;
            let position = self.page * PER_PAGE + k;
            if let Some(s) = strings.table(0, 6) {
                text::draw(out, strings, s, run(tx + 200, ty + 4, 0x109, color, 18));
            }
            let mut digits = [0; 10];
            // INVARIANT: position < 48.
            let number = text::number_glyphs(position as i64 + 1, 2, true, &mut digits);
            text::draw_glyphs(out, number, [tx + 240, ty + 4], 18, color, alpha);
            let slot = self.slot_at(saves, position);
            let info = saves.slot(self.kind, slot);
            let message = match info.status {
                SlotStatus::Saved => None,
                SlotStatus::Empty => Some(1),
                SlotStatus::Broken => Some(0),
                SlotStatus::Unknown(_) => continue,
            };
            if let Some(index) = message {
                if let Some(s) = strings.table(0, index) {
                    text::draw(
                        out,
                        strings,
                        s,
                        run(tx + 200, ty + 28, 0x158, 0xFF_FFFF, 24),
                    );
                }
                continue;
            }
            let chapter = if info.chapter > 20 { 0 } else { info.chapter };
            // INVARIANT: chapter <= 20.
            if let Some(s) = strings.table(1, chapter as u16 * 2 + 1) {
                text::draw(
                    out,
                    strings,
                    s,
                    run(tx + 200, ty + 28, 0x158, 0xFF_FFFF, 24),
                );
            }
            let mut buf = [0u8; 32];
            let play = play_time(info.play_seconds, &mut buf);
            let x = tx - text::ascii_width(play, 400, 20) + 502;
            text::draw_ascii(out, play, [x, ty + 58], 20, color, alpha);
            let date = date(info.date, &mut buf);
            let x = tx - text::ascii_width(date, 400, 20) + 502;
            text::draw_ascii(out, date, [x, ty + 84], 20, color, alpha);
            let lx = (204 + col as i32 * 804 + 90) as f32;
            let ly = (126 + row as i32 * 198 + 120) as f32;
            let (lock_y, hover_y) = if info.locked {
                (228.0, 258.0)
            } else {
                (186.0, 192.0)
            };
            out.sprite(SHEET, Rect::new(1988.0, lock_y, 192.0, 36.0), lx, ly, alpha);
            if self.lock_hover == Some(k) {
                let hover = Rect::new(2184.0, hover_y, 216.0, 60.0);
                out.sprite(SHEET, hover, lx - 12.0, ly - 12.0, alpha);
            }
            // INVARIANT: k < 8.
            out.hit(2, k as u16, Rect::new(lx, ly, 192.0, 36.0));
        }
    }

    /// The cursor glow pulses; the emblem turns.
    pub fn is_animating(&self) -> bool {
        true
    }
}

/// Appends `parts` to `buf` from `at`; returns the new end.
fn put(buf: &mut [u8; 32], at: usize, part: &[u8]) -> usize {
    buf[at..at + part.len()].copy_from_slice(part);
    at + part.len()
}

/// "hhh:mm:ss", hours padded with spaces, at most 999:59:59 (`Game.exe` 0x455758).
fn play_time(seconds: u32, buf: &mut [u8; 32]) -> &[u8] {
    let (mut h, mut m, mut s) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
    if h > 999 {
        (h, m, s) = (999, 59, 59);
    }
    let mut n = [0u8; 20];
    let mut at = put(buf, 0, text::padded(i64::from(h), 3, &mut n));
    at = put(buf, at, b":");
    at = put(buf, at, text::padded(i64::from(m), 2, &mut n));
    at = put(buf, at, b":");
    at = put(buf, at, text::padded(i64::from(s), 2, &mut n));
    zero_tens(buf, &[4, 7]);
    &buf[..at]
}

/// "yyyy/mm/dd hh:mm:ss"; only the minutes' and seconds' tens become zeros, the rest
/// stays padded with spaces, as the game does.
fn date(d: [u16; 6], buf: &mut [u8; 32]) -> &[u8] {
    let mut n = [0u8; 20];
    let mut at = put(buf, 0, text::padded(i64::from(d[0]), 4, &mut n));
    for (i, sep) in [b"/", b"/", b" ", b":", b":"].into_iter().enumerate() {
        at = put(buf, at, sep);
        at = put(buf, at, text::padded(i64::from(d[i + 1]), 2, &mut n));
    }
    zero_tens(buf, &[14, 17]);
    &buf[..at]
}

fn zero_tens(buf: &mut [u8; 32], at: &[usize]) {
    for &i in at {
        if buf[i] == b' ' {
            buf[i] = b'0';
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Slots in memory; quick saves shown in reverse order.
    pub struct Saves {
        pub normal: [SlotInfo; SLOTS],
        pub quick: [SlotInfo; SLOTS],
        pub last: Option<usize>,
    }

    impl Saves {
        pub fn new() -> Self {
            Self {
                normal: [SlotInfo::EMPTY; SLOTS],
                quick: [SlotInfo::EMPTY; SLOTS],
                last: None,
            }
        }

        pub fn saved(date: [u16; 6]) -> SlotInfo {
            SlotInfo {
                status: SlotStatus::Saved,
                date,
                play_seconds: 3725,
                chapter: 3,
                locked: false,
            }
        }
    }

    impl SaveData for Saves {
        fn slot(&self, kind: SaveKind, index: usize) -> SlotInfo {
            match kind {
                SaveKind::Normal => self.normal[index],
                SaveKind::Quick => self.quick[index],
            }
        }
        fn set_locked(&mut self, kind: SaveKind, index: usize, locked: bool) {
            match kind {
                SaveKind::Normal => self.normal[index].locked = locked,
                SaveKind::Quick => self.quick[index].locked = locked,
            }
        }
        fn quick_slot(&self, position: usize) -> usize {
            SLOTS - 1 - position
        }
        fn quick_saves_full(&self) -> bool {
            false
        }
        fn last_saved(&self) -> Option<usize> {
            self.last
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Saves;
    use super::*;
    use crate::script::testing::Vars;
    use crate::text::testing::Glyphs;

    fn keys(fast: u32, repeated: u32, pressed: u32) -> MenuInput {
        MenuInput {
            pressed,
            repeated,
            fast,
            ..MenuInput::default()
        }
    }

    #[test]
    fn quick_load_opens_on_the_newest_quick_save() {
        let mut saves = Saves::new();
        saves.quick[47] = Saves::saved([2026, 1, 1, 9, 0, 0]);
        saves.quick[30] = Saves::saved([2026, 12, 7, 21, 0, 0]);
        saves.quick[5] = Saves::saved([2026, 12, 7, 20, 59, 59]);
        let mut vars = Vars::new();
        let mut menu = SaveMenu::default();
        menu.init(SaveMode::QuickLoad, &mut vars, &saves);
        // Slot 30 is shown at position 17: page 2, cursor 1.
        assert_eq!((menu.page, menu.cursor), (2, 1));
        assert!(vars.flag(SF_SHOWCURSORTHUMB));
    }

    #[test]
    fn save_opens_on_the_last_saved_slot() {
        let mut saves = Saves::new();
        saves.last = Some(13);
        let mut vars = Vars::new();
        let mut menu = SaveMenu::default();
        menu.init(SaveMode::Save, &mut vars, &saves);
        assert_eq!((menu.page, menu.cursor), (1, 5));
    }

    #[test]
    fn cursor_wraps_in_columns_and_turns_pages_at_the_edges() {
        let mut saves = Saves::new();
        let mut vars = Vars::new();
        let mut menu = SaveMenu::default();
        menu.init(SaveMode::Load, &mut vars, &saves);
        let mut step = |m: &mut SaveMenu, input: MenuInput| {
            let mut input = input;
            m.update(&mut vars, &mut saves, &mut input, &[]);
            (m.page, m.cursor)
        };
        assert_eq!(step(&mut menu, keys(UP, 0, 0)), (0, 3));
        assert_eq!(step(&mut menu, keys(DOWN, 0, 0)), (0, 0));
        assert_eq!(step(&mut menu, keys(0, LEFT, 0)), (5, 4));
        assert_eq!(step(&mut menu, keys(0, RIGHT, 0)), (0, 0));
        let wheel = MenuInput {
            wheel: -1,
            ..MenuInput::default()
        };
        assert_eq!(step(&mut menu, wheel), (1, 0));
    }

    #[test]
    fn accepting_a_slot_hands_it_to_the_script() {
        let mut saves = Saves::new();
        saves.normal[9] = Saves::saved([2026, 12, 7, 21, 0, 0]);
        saves.normal[9].locked = true;
        let mut vars = Vars::new();
        let mut menu = SaveMenu::default();
        saves.last = Some(9);
        menu.init(SaveMode::Load, &mut vars, &saves);
        let mut input = keys(0, 0, ACCEPT);
        menu.update(&mut vars, &mut saves, &mut input, &[]);
        assert_eq!(vars.work(SW_SLOTNUMBER), 9);
        assert_eq!(vars.work(SW_SLOTKIND), 1);
        assert_eq!(vars.work(SW_SLOTSTATUS), 1);
        assert_eq!(vars.work(SW_SLOTCHAPTER), 3);
        assert!(vars.flag(SF_SLOTLOCKED));
    }

    #[test]
    fn a_finger_turns_pages_with_the_tabs_and_leaves_by_the_footer() {
        let mut saves = Saves::new();
        let mut vars = Vars::new();
        vars.set_work(SW_SCREENCT, 16);
        let mut menu = SaveMenu::default();
        menu.init(SaveMode::Save, &mut vars, &saves);
        let mut list = DrawList::with_capacity(256);
        menu.draw(&vars, &saves, &Glyphs::of(&[]), &mut list);
        let mut tab = crate::input::tap_on(list.hits(), 1, 3);
        menu.update(&mut vars, &mut saves, &mut tab, list.hits());
        assert_eq!(menu.page, 3);
        let footer = (crate::input::LAYER_FOOTER, crate::input::FOOTER_BACK);
        let mut back = crate::input::tap_on(list.hits(), footer.0, footer.1);
        menu.update(&mut vars, &mut saves, &mut back, list.hits());
        assert_ne!(back.pressed & CANCEL, 0, "cancel, for the script");
        assert_eq!(back.pressed & ACCEPT, 0);
    }

    #[test]
    fn tapping_a_lock_protects_that_save_only() {
        let mut saves = Saves::new();
        saves.normal[2] = Saves::saved([2026, 12, 7, 21, 0, 0]);
        let mut vars = Vars::new();
        vars.set_work(SW_SCREENCT, 16);
        let mut menu = SaveMenu::default();
        menu.init(SaveMode::Save, &mut vars, &saves);
        let mut list = DrawList::with_capacity(256);
        menu.draw(&vars, &saves, &Glyphs::of(&[]), &mut list);
        let lock = list.hits().iter().find(|h| h.layer == 2).unwrap();
        assert_eq!((lock.index, lock.rect.x, lock.rect.y), (2, 294.0, 642.0));
        let mut tap = MenuInput {
            pointer: Some([lock.rect.x + 5.0, lock.rect.y + 5.0]),
            click: true,
            ..MenuInput::default()
        };
        menu.update(&mut vars, &mut saves, &mut tap, list.hits());
        assert!(saves.normal[2].locked);
        assert!(vars.flag(SF_LOCKCHANGED));
        assert_eq!(tap.pressed & ACCEPT, 0, "the slot behind is not picked");
    }

    #[test]
    fn times_and_dates_are_padded_like_the_game() {
        let mut buf = [0; 32];
        assert_eq!(play_time(3725, &mut buf), b"  1:02:05");
        assert_eq!(play_time(4_000_000, &mut buf), b"999:59:59");
        assert_eq!(
            date([2026, 3, 7, 9, 5, 2], &mut buf),
            b"2026/ 3/ 7  9:05:02"
        );
    }
}
