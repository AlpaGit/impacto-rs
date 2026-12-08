//! The help screen (`Help`, `Game.exe` 0x485A40: `Help(0)` 0x451BD0, `Help(1)` 0x451C60;
//! drawn as the system screen 11 by 0x451810): two pages of `manual.mpk` that slide one
//! over the other, the second a table of the controller's buttons the game fills from the
//! pad's mapping.
//!
//! The pages are pictures the script loads: `Help` asks for page `$W[2308]` in slot
//! `$W[2309]` (165 or 166, the two alternating) with flag 1344, and the script's thread
//! answers with `LoadPic` and flag 1345.

use crate::draw::{Alpha, DrawList, Rect, Surface};
use crate::input::{CANCEL, MenuInput};
use crate::script::{SW_SCREENCT, ScriptVars};
use impacto_vm::pad;

/// The page to load and the slot to load it in.
const SW_PAGE: usize = 2308;
const SW_SLOT: usize = 2309;
/// The script loads a page, has loaded it; the screen is done (and 1830, the system
/// screens' end).
const SF_LOAD: usize = 1344;
const SF_LOADED: usize = 1345;
const SF_DONE: usize = 1347;
const SF_SCREEN_DONE: usize = 1830;
/// The pages' first slot.
const FIRST_SLOT: u16 = 165;
/// Frames of a page's slide, and its pixels a frame.
const SLIDE: i32 = 16;
const STEP: i32 = 48;
/// The controller's rows on page two, as the picture lists them: skip, auto, enter, back,
/// system menu, RINE's two triggers, TIPS, force skip, backlog and quick save.
pub const ROWS: usize = 11;
/// `data01`'s button names as 0x451E80 orders them (`Game.exe` 0x54A700): their pictures
/// read A, B, X, Y, LB, RB, BACK, START, left stick, right stick, LT, RT, and the game draws
/// name `n` for a row mapped to `n`. Its XInput poll numbers the buttons otherwise
/// (0x4CA3F0: START 0, BACK 1, A 2, B 3, X 4, Y 5, LB 6, RB 7, LT 8, RT 9, left stick 10,
/// right stick 11): read that way, the default mapping puts Enter on START while the help
/// shows A. The draw is kept as the game's.
const XINPUT: [[f32; 4]; 12] = [
    [0.0, 738.0, 66.0, 66.0],
    [66.0, 738.0, 66.0, 66.0],
    [132.0, 738.0, 66.0, 66.0],
    [198.0, 738.0, 66.0, 66.0],
    [264.0, 738.0, 132.0, 66.0],
    [396.0, 738.0, 132.0, 66.0],
    [198.0, 804.0, 198.0, 66.0],
    [0.0, 804.0, 198.0, 66.0],
    [0.0, 870.0, 264.0, 66.0],
    [264.0, 870.0, 264.0, 66.0],
    [528.0, 738.0, 132.0, 66.0],
    [660.0, 738.0, 132.0, 66.0],
];

/// How page two names the buttons of its [`ROWS`] rows, as the game reads them from the
/// pad's mapping (0x34573E2, DC, D8, DA, E6, EC, EE, E4, E0, DE, EA in the rows' order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PadNames {
    /// An XInput pad (0x3457526): the name drawn for each row, an index in `XINPUT`'s
    /// pictures. `Game.exe` passes its mapping's values here (the default, 0x2EE5434
    /// through 0x4CB120, is `[3, 2, 0, 1, 7, 9, 10, 6, 4, 5, 11]`: Y, X, A, B, START, right
    /// stick, LT, BACK, LB, RB, RT).
    Xinput([u8; ROWS]),
    /// Any other pad: each row's button number from 0, drawn from 1; none leaves the cell
    /// empty.
    Numbered([Option<u8>; ROWS]),
}

/// The help screen's state (`Game.exe` 0x16D7750 to 0x16D7760). The page stays from one
/// opening to the next.
#[derive(Debug, Default)]
pub struct HelpMenu {
    page: i32,
    /// The slot shown and the one sliding out.
    slot: i32,
    previous: i32,
    /// Frames left of the slide, and its pixels a frame (-48 to the next page).
    slide: i32,
    direction: i32,
}

impl HelpMenu {
    /// `Help(0)` (`Game.exe` 0x451BD0): asks for the current page in the first slot.
    pub fn open(&mut self, vars: &mut impl ScriptVars) {
        self.slot = 0;
        self.previous = 0;
        self.slide = 0;
        self.direction = 0;
        for flag in [SF_DONE, SF_LOADED, SF_LOAD] {
            vars.set_flag(flag, false);
        }
        self.request(vars);
    }

    /// `Help(1)` (`Game.exe` 0x451C60): once the page is in, L1 and R1 held, the wheel or
    /// a click turn the pages; cancel or a right click leaves. A touch screen's way back is
    /// the footer's hint, which [`HelpMenu::draw`] registers: the host passes the frame's
    /// input through [`MenuInput::tap_footer_back`] with the last draw's hits first. The game also tests two
    /// pointer regions (layer 0xC) no draw registers.
    pub fn update(&mut self, vars: &mut impl ScriptVars, input: &mut MenuInput) {
        if input.right_click {
            input.pressed |= CANCEL;
        }
        let mut held = input.held;
        if input.click || input.wheel < 0 {
            held |= pad::R1;
        }
        if input.wheel > 0 {
            held |= pad::L1;
        }
        if !vars.flag(SF_LOADED) {
            return;
        }
        if self.slide != 0 {
            self.slide -= 1;
            return;
        }
        if input.pressed & CANCEL != 0 {
            vars.set_flag(SF_SCREEN_DONE, true);
            vars.set_flag(SF_DONE, true);
            return;
        }
        if held & pad::R1 != 0 {
            self.page = if self.page + 1 > 1 { 0 } else { self.page + 1 };
            self.turn(vars, -STEP);
        }
        if held & pad::L1 != 0 {
            self.page = if self.page - 1 < 0 { 1 } else { self.page - 1 };
            self.turn(vars, STEP);
        }
    }

    /// A page slides in: the other slot takes it.
    fn turn(&mut self, vars: &mut impl ScriptVars, direction: i32) {
        self.previous = self.slot;
        self.slot = (self.slot - 1) & 1;
        self.request(vars);
        vars.set_flag(SF_LOADED, false);
        self.slide = SLIDE;
        self.direction = direction;
    }

    fn request(&self, vars: &mut impl ScriptVars) {
        vars.set_work(SW_SLOT, i32::from(FIRST_SLOT) + self.slot);
        vars.set_work(SW_PAGE, self.page);
        vars.set_flag(SF_LOAD, true);
    }

    /// `Game.exe` 0x451810: the page sliding in over the one going (drawn whole), as the
    /// screen fades in with `$W[2147]` (0 to 32) from 400 pixels left, and the page
    /// number's frame.
    pub fn draw(&self, vars: &impl ScriptVars, pad: &PadNames, out: &mut DrawList) {
        let fade = vars.work(SW_SCREENCT);
        // The game computes it unsigned.
        let alpha = ((fade as u32).wrapping_mul(0x100) >> 5) as Alpha;
        let x = fade as f32 * 200.0 * 0.0625 - 400.0;
        if self.slide != 0 {
            let other = i32::from(self.page == 0);
            draw_page((other, self.previous), x as i32, 0x100, pad, out);
        }
        let opacity = (SLIDE - self.slide) as f32 * 0.0625;
        let sliding = (self.direction * self.slide) as f32 + x;
        let a = (opacity * alpha as f32) as Alpha;
        draw_page((self.page, self.slot), sliding as i32, a, pad, out);
        let src = Rect::new(0.0, 120.0, 396.0, 66.0);
        out.sprite(Surface::DATA01, src, 1496.0, 972.0, alpha);
        crate::input::footer_back(out, 1696.0);
    }

    /// A page is still sliding.
    pub fn is_animating(&self) -> bool {
        self.slide != 0
    }
}

/// `Game.exe` 0x451940: page `page` from its slot at `x`, and on page two the buttons.
fn draw_page((page, slot): (i32, i32), x: i32, a: Alpha, pad: &PadNames, out: &mut DrawList) {
    // INVARIANT: the slot is 0 or 1.
    let surface = Surface(FIRST_SLOT + slot as u16);
    let whole = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    out.sprite(surface, whole, x as f32, 0.0, a);
    if page != 1 {
        return;
    }
    let cx = x + 876;
    let a = ((a as u32).wrapping_mul(a as u32) >> 8) as Alpha;
    for k in 0..ROWS {
        let y = (278 + 52 * k) as f32;
        match pad {
            PadNames::Xinput(buttons) => {
                // The game reads past its table for a button past 11.
                let Some(&[sx, sy, w, h]) = XINPUT.get(usize::from(buttons[k])) else {
                    continue;
                };
                let left = (cx - (w as i32) / 2 + 2) as f32;
                out.sprite(Surface::DATA01, Rect::new(sx, sy, w, h), left, y, a);
            }
            PadNames::Numbered(buttons) => {
                let Some(b) = buttons[k] else { continue };
                draw_number(u32::from(b) + 1, cx, y, a, out);
            }
        }
    }
}

/// `Game.exe` 0x451680: a button's number in `data01`'s digits, centred on `cx`.
fn draw_number(n: u32, cx: i32, y: f32, a: Alpha, out: &mut DrawList) {
    let digit = |d: u32| Rect::new((d * 66) as f32, 672.0, 66.0, 66.0);
    if n > 9 {
        out.sprite(Surface::DATA01, digit(n / 10), (cx - 47) as f32, y, a);
        out.sprite(Surface::DATA01, digit(n % 10), (cx - 19) as f32, y, a);
    } else {
        out.sprite(Surface::DATA01, digit(n), (cx - 33) as f32, y, a);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;

    #[test]
    fn a_finger_turns_the_page_and_leaves_by_the_footer() {
        let mut help = HelpMenu::default();
        let mut vars = Vars::new();
        help.open(&mut vars);
        vars.set_flag(SF_LOADED, true);
        vars.set_work(SW_SCREENCT, 32);
        let mut list = DrawList::with_capacity(32);
        help.draw(&vars, &PadNames::Numbered([None; ROWS]), &mut list);
        let mut page = MenuInput {
            pointer: Some([900.0, 500.0]),
            click: true,
            ..MenuInput::default()
        };
        page.tap_footer_back(list.hits());
        help.update(&mut vars, &mut page);
        assert_eq!(vars.work(SW_PAGE), 1);
        vars.set_flag(SF_LOADED, true);
        for _ in 0..SLIDE {
            help.update(&mut vars, &mut MenuInput::default());
        }
        let footer = (crate::input::LAYER_FOOTER, crate::input::FOOTER_BACK);
        let mut back = crate::input::tap_on(list.hits(), footer.0, footer.1);
        back.tap_footer_back(list.hits());
        help.update(&mut vars, &mut back);
        assert!(vars.flag(SF_DONE) && vars.flag(SF_SCREEN_DONE));
        assert_eq!(vars.work(SW_PAGE), 1, "the tap did not turn the page");
    }

    #[test]
    fn a_page_turns_once_loaded_and_its_slide_holds_the_next() {
        let mut help = HelpMenu::default();
        let mut vars = Vars::new();
        help.open(&mut vars);
        assert_eq!((vars.work(SW_SLOT), vars.work(SW_PAGE)), (165, 0));
        let mut next = MenuInput {
            held: pad::R1,
            ..MenuInput::default()
        };
        help.update(&mut vars, &mut next);
        assert_eq!(vars.work(SW_PAGE), 0, "the page is not in yet");
        vars.set_flag(SF_LOADED, true);
        help.update(&mut vars, &mut next);
        assert_eq!((vars.work(SW_SLOT), vars.work(SW_PAGE)), (166, 1));
        assert!(vars.flag(SF_LOAD) && !vars.flag(SF_LOADED));
        vars.set_flag(SF_LOADED, true);
        for _ in 0..SLIDE {
            help.update(&mut vars, &mut next);
        }
        assert_eq!(vars.work(SW_PAGE), 1, "held during the slide");
        help.update(&mut vars, &mut next);
        assert_eq!((vars.work(SW_SLOT), vars.work(SW_PAGE)), (165, 0));
    }
}
