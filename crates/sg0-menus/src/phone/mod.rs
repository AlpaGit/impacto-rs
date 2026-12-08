//! The phone's screens, `Phone(2)`, ported from `Game.exe` (update 0x472B50, draw 0x46BC00
//! with its capture 0x46B870).
//!
//! The VM keeps the phone's data (tables, messages, the conversation under way:
//! [`impacto_vm::phone`]); this module draws the handset and runs its screens. Two
//! handsets: the red phone (`$W[6611]` 0), which turns in from below as a 14-frame
//! animation with its screen warped onto it, and the WOXIA (1), which slides in from the
//! right. The script counts `$W[6601]` from 0 to 29 to bring it in and picks the screen in
//! `$W[6602]`; flags 2603 and 2604 ask it to put the phone away.
//!
//! Every mode of `Phone(2)`: home (1) and the screens the script puts in its place (13,
//! 17, 18), contacts (9) and the call question (10), RINE's messages (7) and conversation
//! (8, moved on by the VM through [`PhoneRequest`]), the options (3) with the
//! wallpapers (4, 22), ringtones (5), message tone (6) and stamp sets (21), Amadeus (19,
//! 20), turning off (2), calls under way (14 to 16) and the frozen screen (11, 12). Mode 0
//! is the glass alone.

pub mod amadeus;
pub mod contacts;
pub mod home;
pub mod rine;
pub mod settings;
pub mod special;
pub mod widget;

pub use rine::{PhoneRequest, REPLY_ACHIEVEMENT};
pub use settings::PhoneSound;

use crate::Language;
use crate::draw::{Alpha, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::input::MenuInput;
use crate::script::ScriptVars;
use crate::text::{self, Font, StrRef, Strings, TextRun};
use impacto_vm::pad;
use impacto_vm::phone::{Phone, PhoneTables};

const PHONE_B: Surface = Surface::PHONE_B;

/// The phone's work variables.
pub(crate) mod sw {
    /// Slide or pick-up counter, 0 (away) to 29 (in hand).
    pub const SLIDE: usize = 6601;
    /// The screen shown.
    pub const MODE: usize = 6602;
    /// Two counters that capture the screen into a texture while under 101 (screen effects).
    pub const EFFECT_A: usize = 6603;
    pub const EFFECT_B: usize = 6610;
    /// Home cursor: an icon 0 to 3, with bit 0x100 when none is selected.
    pub const HOME: usize = 6605;
    pub const LAST: usize = 6606;
    /// Place in the contacts list.
    pub const CONTACT: usize = 6607;
    /// What the script should do once the phone is away, and whom a call is for.
    pub const REQUEST: usize = 6608;
    pub const CALLEE: usize = 6609;
    /// The handset: 0 red, 1 WOXIA.
    pub const HANDSET: usize = 6611;
    /// The caller of an incoming call, in the contacts table.
    pub const CALLER: usize = 6613;
    /// The incoming call's answer.
    pub const SPECIAL: usize = 6614;
    pub const LOGO_TICK: usize = 6643;
    pub const LOGO_FRAME: usize = 6644;
    /// The answer chosen on Amadeus's call.
    pub const AMADEUS_ANSWER: usize = 6645;
    /// A conversation waits for a reply (`Phone(10)`).
    pub const CONVERSATION: usize = 6656;
    pub const CAPTURE_A: usize = 6660;
    pub const CAPTURE_B: usize = 6663;
    /// Wallpaper and icon layout.
    pub const WALLPAPER: usize = 2010;
    pub const ICONS: usize = 2015;
}

/// The phone is open; the third home app shows; put the phone away (two flags the script
/// waits on).
const SF_OPEN: usize = 2600;
const SF_THIRD_APP: usize = 2602;
const SF_CLOSE_KEEP: usize = 2603;
const SF_CLOSE: usize = 2604;
/// `Phone(4)` scrolls RINE while the story goes on beside the phone.
const SF_RINE_SCROLL: usize = 2609;
/// A RINE message came in.
const SF_NEW_MESSAGE: usize = 2741;
/// Special screens in place of the home screen.
const SF_HOME_A: usize = 2740;
const SF_HOME_B: usize = 2743;
const SF_HOME_C: usize = 2749;
/// The script holds a call: cancel and the close keys do nothing.
const SF_HELD: usize = 2747;
/// Hit layer of the lists' rows.
const LAYER_ROWS: u8 = 0x16;
/// Hit layer of the dialogs' answers.
const LAYER_DIALOG: u8 = 0x19;
/// Hit layer of the handset's button and the bar's home icon, which go back (not in
/// `Game.exe`).
const LAYER_BACK: u8 = 0x1B;
/// Hit layer of the handset, which keeps clicks from the scene behind.
const LAYER_BODY: u8 = 0x14;
/// Frames of the red phone turning in (`Game.exe` 0x5CB668): sheet `phone3` source x, y
/// and height (546 wide), drawn from the bottom of the screen or 6 above its top, then the
/// screen's opacity and its four corners (top left, bottom left, top right, bottom right,
/// from x 1356).
const PICK_UP: [[i32; 13]; 14] = [
    [0, 0, 114, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [552, 0, 258, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [1104, 0, 390, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [1656, 0, 510, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [2208, 0, 618, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [2208, 624, 726, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [1656, 516, 828, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    [
        1104, 396, 918, 1, 20, 220, 118, 220, 980, 314, 141, 314, 870,
    ],
    [
        552, 264, 1002, 1, 50, 173, 123, 173, 981, 350, 156, 350, 889,
    ],
    [0, 120, 1062, 1, 80, 131, 118, 130, 969, 386, 155, 386, 896],
    [0, 1188, 1056, 0, 110, 95, 97, 95, 938, 417, 134, 417, 881],
    [552, 1272, 1008, 0, 140, 65, 58, 65, 888, 441, 92, 441, 848],
    [1104, 1320, 972, 0, 170, 46, 33, 46, 898, 461, 59, 461, 824],
    [1656, 1350, 960, 0, 200, 34, 21, 34, 827, 473, 64, 473, 813],
];
/// The screen in the 1920x1080 space, without the handset's offset.
const SCREEN: Rect = Rect::new(1386.0, 24.0, 450.0, 792.0);

/// The phone screens' own state: the handset's offset and opacity (`Game.exe` 0x198A354,
/// 0x198A358, 0x198A35C) and the contacts shown.
#[derive(Debug)]
pub struct PhoneScreen {
    offset: [f32; 2],
    alpha: Alpha,
    /// The contacts listed, as indices in the table (`Game.exe` 0x198A300, 0x198A2FC).
    contacts: Vec<u8>,
    /// The RINE messages measured so far, as the VM holds them.
    laid: Vec<rine::Laid>,
    settings: settings::Settings,
    /// The reply arrow under the pointer (`Game.exe` 0x5CBAE0).
    arrow: Option<usize>,
    /// The incoming call's answers move 32 pixels left in Chinese (`Game.exe` 0x198A374).
    shift: i32,
}

impl PhoneScreen {
    pub fn new(language: Language) -> Self {
        let chinese = matches!(
            language,
            Language::SimplifiedChinese | Language::TraditionalChinese
        );
        Self {
            offset: [0.0; 2],
            alpha: 256,
            contacts: Vec::new(),
            // Built once, as long as the VM's message array.
            laid: Vec::with_capacity(impacto_vm::phone::MAX_MESSAGES),
            settings: settings::Settings::default(),
            arrow: None,
            shift: if chinese { -32 } else { 0 },
        }
    }

    /// `Phone(1)`'s part on this side (`Game.exe` 0x4705D0): the handset back in place.
    pub fn reset(&mut self) {
        self.offset = [0.0; 2];
        self.alpha = 256;
    }

    /// `Game.exe` 0x476250: the contacts whose flag is set (or have none) for the
    /// contacts screen, from its top.
    fn list_contacts(&mut self, vars: &mut impl ScriptVars, tables: &PhoneTables) {
        self.contacts.clear();
        for (i, c) in tables.contacts.iter().enumerate() {
            if c.flag_a == 0 || vars.flag(usize::from(c.flag_a)) {
                // INVARIANT: the table holds 11 contacts.
                self.contacts.push(i as u8);
            }
        }
        vars.set_work(sw::CONTACT, 0);
    }

    /// `Phone(2)` (`Game.exe` 0x472B50). `hits` are the rectangles of the last draw. RINE's
    /// conversation returns what the VM should do; the host applies it, then measures with
    /// [`PhoneScreen::measure_after`].
    pub fn update(
        &mut self,
        vars: &mut impl ScriptVars,
        phone: &Phone,
        sound: &mut impl PhoneSound,
        input: &mut MenuInput,
        hits: &[HitRect],
    ) -> Option<PhoneRequest> {
        // Not in `Game.exe`: a tap on the handset's button or on the bar's home icon is the
        // right click, back one screen, so touch screens can leave every level.
        if input.click && (0..2).any(|i| input.over(hits, LAYER_BACK, i)) {
            input.click = false;
            input.right_click = true;
        }
        let tables = &phone.tables;
        let mut request = None;
        match vars.work(sw::MODE) {
            1 if vars.flag(SF_HOME_A) => special::update_call(vars, input, hits),
            1 if vars.flag(SF_HOME_C) => special::update_question(vars, input, hits),
            1 if vars.flag(SF_HOME_B) => special::update_amadeus(vars, input),
            1 => home::update(self, vars, &phone.tables, input, hits),
            9 => contacts::update(self, vars, &phone.tables, input, hits),
            10 => contacts::update_call(self, vars, input, hits),
            7 => {
                rine::update_view(vars, input, true);
                vars.set_flag(SF_NEW_MESSAGE, false);
            }
            8 => {
                request = rine::update_conversation(self, vars, phone, input, hits);
                vars.set_flag(SF_NEW_MESSAGE, false);
            }
            3 => settings::update(self, vars, tables, sound, input, hits),
            4 => settings::update_wallpaper(self, vars, tables, input),
            5 | 6 => settings::update_ringtone(self, vars, tables, sound, input, hits),
            21 => settings::update_stamps(self, vars, input),
            2 => home::update_power_off(vars, input, hits),
            0 | 11 => special::update_idle(vars, input),
            22 => settings::update_confirm(vars, input),
            19 => amadeus::update(vars, input),
            _ => {}
        }
        // The handset swallows the clicks on it.
        if input.over(hits, LAYER_BODY, 0) {
            input.click = false;
            input.right_click = false;
            input.middle_click = false;
        }
        request
    }

    /// `Phone(4)` (`Game.exe` 0x470A10): scrolls RINE while the phone stays open beside the
    /// story (`$W[6601]` non-zero, flag 2609 set, mode 7), without taking cancel or close
    /// keys.
    pub fn scroll_rine(&self, vars: &mut impl ScriptVars, input: &mut MenuInput) {
        if vars.work(sw::SLIDE) != 0 && vars.flag(SF_RINE_SCROLL) && vars.work(sw::MODE) == 7 {
            rine::update_view(vars, input, false);
        }
    }

    /// `Game.exe` 0x46B870 then 0x46BC00: the screen first drawn into a texture when it
    /// has to be warped or faded as a whole, then the handset.
    pub fn draw(
        &mut self,
        vars: &mut impl ScriptVars,
        phone: &Phone,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        // The game measures a message as the script adds it (`Phone(46)`); here, on the
        // frame it shows up.
        self.sync_messages(vars, phone, strings);
        let slide = vars.work(sw::SLIDE);
        let below = |w| (vars.work(w) as u32) < 101;
        let capture = slide != 0
            && (vars.work(sw::CAPTURE_A) != 0
                || vars.work(sw::CAPTURE_B) != 0
                || (below(sw::EFFECT_A) && below(sw::EFFECT_B))
                || (vars.work(sw::HANDSET) == 0 && (slide as u32) < 29));
        if capture {
            out.push(DrawCmd::BeginTarget {
                target: Surface::TARGET9,
                clear: [0, 0, 0, 255],
            });
            self.draw_phone(vars, phone, strings, true, false, out);
            out.push(DrawCmd::EndTarget);
        }
        self.draw_phone(vars, phone, strings, false, capture, out);
    }

    /// `Game.exe` 0x46BC00. `capturing`: drawing into the texture, in place and opaque;
    /// `captured`: the texture holds the screen.
    fn draw_phone(
        &mut self,
        vars: &mut impl ScriptVars,
        phone: &Phone,
        strings: &impl Strings,
        capturing: bool,
        captured: bool,
        out: &mut DrawList,
    ) {
        let slide = vars.work(sw::SLIDE);
        if slide == 0 {
            return;
        }
        if slide == 1 && vars.flag(SF_OPEN) {
            reset_special(vars);
        }
        if capturing {
            self.offset[0] = 0.0;
            self.alpha = 256;
        } else if vars.work(sw::HANDSET) == 0 {
            if (slide as u32) < 29 {
                self.draw_pick_up(slide, out);
                return;
            }
        } else {
            // The game computes it unsigned, as the counter never passes 29.
            self.offset[0] = ((slide * -630 + 0x475E) as u32 / 29) as f32;
            self.alpha = slide * 256 / 29;
        }
        let [x, y] = self.offset;
        let a = self.alpha;
        self.draw_body(vars, [x, y], a, out);
        if captured {
            let dst = Rect::new(x + SCREEN.x, y + SCREEN.y, SCREEN.w, SCREEN.h);
            out.stretched(Surface::TARGET9, SCREEN, dst, 0xFF_FFFF, a);
            return;
        }
        let mode = vars.work(sw::MODE);
        let tables = &phone.tables;
        let shift = self.shift;
        match mode {
            // Only the glass.
            0 => {
                draw_glass([x, y], a, out);
                return;
            }
            1 if vars.flag(SF_HOME_A) => {
                special::draw_call(vars, tables, strings, shift, [x, y], a, out);
            }
            1 if vars.flag(SF_HOME_C) => {
                special::draw_question(vars, tables, strings, [x, y], a, out);
            }
            1 if vars.flag(SF_HOME_B) => {
                special::draw_amadeus(vars, tables, strings, [x, y], a, out);
            }
            1 => home::draw(vars, tables, [x, y], a, out),
            13 => special::draw_call(vars, tables, strings, shift, [x, y], a, out),
            17 => special::draw_amadeus(vars, tables, strings, [x, y], a, out),
            18 => special::draw_question(vars, tables, strings, [x, y], a, out),
            9 => contacts::draw(self, vars, tables, strings, [x, y], a, out),
            10 => contacts::draw_call(self, vars, tables, strings, [x, y], a, out),
            7 | 8 => rine::draw(self, vars, phone, strings, [x, y], a, out),
            3 => settings::draw(self, vars, tables, strings, [x, y], a, out),
            4 => settings::draw_wallpaper(self, tables, [x, y], a, out),
            5 | 6 => settings::draw_ringtone(self, vars, tables, strings, [x, y], a, out),
            21 => settings::draw_stamps(self, vars, tables, strings, [x, y], a, out),
            2 => home::draw_power_off(vars, tables, strings, [x, y], a, out),
            11 | 12 => special::draw_frozen(mode == 11, [x, y], a, out),
            14..=16 => special::draw_under_way(vars, tables, strings, shift, [x, y], a, out),
            20 => amadeus::draw_waiting(vars, tables, strings, [x, y], a, out),
            22 => {
                settings::draw_wallpaper(self, tables, [x, y], a, out);
                contacts::dialog(tables, strings, (0x10, 5, None), 0, [x, y], a, out);
            }
            19 => amadeus::draw(vars, tables, strings, [x, y], a, out),
            _ => {}
        }
        if matches!(mode, 1..=6 | 9 | 10 | 21 | 22) && !(mode == 1 && special_home(vars)) {
            draw_bottom_bar([x, y], a, out);
        }
        draw_status_bar(vars, [x, y], a, out);
        draw_glass([x, y], a, out);
    }

    /// `Game.exe` 0x472DA0: the red phone turning in, frame `(slide - 1) / 2`.
    fn draw_pick_up(&self, slide: i32, out: &mut DrawList) {
        let Some(f) = PICK_UP.get(((slide - 1) >> 1) as usize) else {
            return;
        };
        let f = f.map(|v| v as f32);
        let top = if f[3] != 0.0 { 1086.0 - f[2] } else { -6.0 };
        let src = Rect::new(f[0], f[1], 546.0, f[2]);
        out.sprite(Surface::PHONE3, src, 1356.0, top, self.alpha);
        if f[4] != 0.0 {
            let corner = |i: usize| [f[5 + 2 * i] + 1356.0, f[6 + 2 * i] + top];
            out.push(DrawCmd::Quad {
                surface: Surface::TARGET9,
                src: Rect::new(1386.0, 24.0, 450.0, 720.0),
                corners: [corner(0), corner(1), corner(2), corner(3)],
                color: 0xFF_FFFF,
                alpha: (f[4] as i32 * self.alpha) >> 8,
            });
        }
    }

    /// `Game.exe` 0x46B900: the handset, which keeps the pointer from the scene.
    fn draw_body(&self, vars: &impl ScriptVars, [x, y]: [f32; 2], a: Alpha, out: &mut DrawList) {
        let handset = if vars.work(sw::HANDSET) == 0 {
            Surface::PHONE
        } else {
            PHONE_B
        };
        out.sprite(
            handset,
            Rect::new(0.0, 0.0, 697.0, 1284.0),
            x + 1266.0,
            y - 102.0,
            a,
        );
        out.hit(
            LAYER_BODY,
            0,
            Rect::new(x + 1362.0, y - 84.0, 498.0, 1008.0),
        );
        // The red phone's round button, the WOXIA's bar under its screen.
        let button = if handset == Surface::PHONE {
            Rect::new(x + 1581.0, y + 818.0, 60.0, 60.0)
        } else {
            Rect::new(x + 1545.0, y + 956.0, 130.0, 46.0)
        };
        out.hit(LAYER_BACK, 0, button);
    }

    /// Something is moving: the slide, the pick-up.
    pub fn is_animating(&self, vars: &impl ScriptVars) -> bool {
        (1..29).contains(&vars.work(sw::SLIDE))
    }
}

/// String `n` of the phone script, counted from its base word.
fn phone_text(tables: &PhoneTables, n: u16) -> StrRef {
    StrRef {
        buffer: tables.buffer,
        index: tables.word + n,
    }
}

/// L2 or R2 (`pad::CUSTOM[22]`, 0xC00) or the middle button put the phone away, from any
/// screen; the press is used up. `Game.exe` also polls keyboard action 0x3E (0x46B010),
/// which `0x46B0C0` never binds, so it is always false.
fn close_keys(vars: &mut impl ScriptVars, input: &mut MenuInput) -> bool {
    if input.pressed & pad::CUSTOM[22] == 0 && !input.middle_click {
        return false;
    }
    for flag in [2617, SF_CLOSE_KEEP, SF_CLOSE] {
        vars.set_flag(flag, true);
    }
    input.pressed &= !pad::CUSTOM[22];
    true
}

/// Asks the script to put the phone away.
fn put_away(vars: &mut impl ScriptVars) {
    vars.set_flag(SF_CLOSE_KEEP, true);
    vars.set_flag(SF_CLOSE, true);
}

/// Puts the phone away for the script to act on `request` (`$W[6608]`): 1 calls a contact,
/// 3 opens RINE in the script, 4 Amadeus in the script, 5 calls Amadeus.
fn leave(vars: &mut impl ScriptVars, request: i32) {
    vars.set_work(sw::REQUEST, request);
    for flag in [SF_CLOSE, 2620, 2606] {
        vars.set_flag(flag, true);
    }
}

/// A phone text at `size` with its black shadow one unit down and right.
fn label(
    out: &mut DrawList,
    strings: &impl Strings,
    s: StrRef,
    (x, y): (i32, i32),
    color: u32,
    size: u32,
    a: Alpha,
) {
    for (d, c) in [(1, 0), (0, color)] {
        let run = TextRun {
            x: x + d,
            y: y + d,
            max_width: 220,
            color: c,
            size,
            alpha: a,
            font: Font::Phone,
        };
        text::draw(out, strings, s, run);
    }
}

/// One of the special screens replaces the home screen.
fn special_home(vars: &impl ScriptVars) -> bool {
    vars.flag(SF_HOME_A) || vars.flag(SF_HOME_B) || vars.flag(SF_HOME_C)
}

/// `Game.exe` 0x472F70, as the phone comes out: the special screens start over.
fn reset_special(vars: &mut impl ScriptVars) {
    vars.set_work(sw::LAST, 0xFF);
    if !vars.flag(2605) || vars.work(sw::MODE) != 1 {
        return;
    }
    if vars.flag(SF_HOME_A) {
        let shown = if vars.flag(2744) { 0xFF } else { 0 };
        vars.set_work(sw::SPECIAL, shown);
    }
    if vars.flag(SF_HOME_B) {
        vars.set_work(sw::LOGO_TICK, 0);
        vars.set_work(sw::LOGO_FRAME, 0x25);
        vars.set_work(sw::SPECIAL, 0);
        if vars.flag(2745) {
            vars.set_work(sw::AMADEUS_ANSWER, 0xFF);
        }
    }
    if vars.flag(SF_HOME_C) {
        vars.set_work(sw::LOGO_TICK, 0);
        vars.set_work(sw::LOGO_FRAME, 0x25);
        vars.set_work(sw::AMADEUS_ANSWER, 0xFF);
    }
}

/// `Game.exe` 0x4766E0: the red phone's wallpaper from `pwcg` (`$W[2010]`'s entry of the
/// wallpaper table, six cells a row), or the WOXIA's own.
fn draw_wallpaper(
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let (sheet, src) = if vars.work(sw::HANDSET) == 0 {
        let Some(cell) = usize::try_from(vars.work(sw::WALLPAPER))
            .ok()
            .and_then(|w| tables.table5.get(w))
        else {
            return;
        };
        let cell = f32::from(cell[0]);
        let (col, row) = (cell % 6.0, (cell / 6.0).floor());
        (
            Surface::PWCG,
            Rect::new(col * 456.0 + 6.0, row * 726.0 + 18.0, 450.0, 696.0),
        )
    } else {
        (PHONE_B, Rect::new(1020.0, 792.0, 450.0, 696.0))
    };
    out.sprite(sheet, src, x + 1386.0, y + 60.0, a);
}

/// `Game.exe` 0x472CD0.
fn draw_bottom_bar([x, y]: [f32; 2], a: Alpha, out: &mut DrawList) {
    out.sprite(
        PHONE_B,
        Rect::new(0.0, 1392.0, 450.0, 60.0),
        x + 1386.0,
        y + 756.0,
        a,
    );
    // Its home icon.
    out.hit(LAYER_BACK, 1, Rect::new(x + 1446.0, y + 756.0, 80.0, 60.0));
}

/// `Game.exe` 0x4762C0: the status bar, its battery (flag 2746) and the new message mark.
fn draw_status_bar(vars: &impl ScriptVars, [x, y]: [f32; 2], a: Alpha, out: &mut DrawList) {
    let top = y + 24.0;
    out.sprite(
        PHONE_B,
        Rect::new(0.0, 1458.0, 372.0, 36.0),
        x + 1386.0,
        top,
        a,
    );
    let sy = if vars.flag(2746) { 1500.0 } else { 1458.0 };
    out.sprite(
        PHONE_B,
        Rect::new(372.0, sy, 78.0, 36.0),
        x + 1758.0,
        top,
        a,
    );
    if vars.flag(SF_NEW_MESSAGE) {
        out.sprite(
            PHONE_B,
            Rect::new(96.0, 1500.0, 36.0, 36.0),
            x + 1428.0,
            top,
            a,
        );
    }
}

/// `Game.exe` 0x4700A0: the glass over the screen.
fn draw_glass([x, y]: [f32; 2], a: Alpha, out: &mut DrawList) {
    out.sprite(
        PHONE_B,
        Rect::new(1020.0, 0.0, 450.0, 786.0),
        x + 1386.0,
        y + 24.0,
        a,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::tap_on;
    use crate::script::testing::Vars;
    use crate::text::testing::Glyphs;

    struct Silent;

    impl PhoneSound for Silent {
        fn ring(&mut self, _: u16) {}
        fn stop_ring(&mut self) {}
    }

    /// Draws the phone, then taps hit `(layer, index)` of that draw.
    fn tap(screen: &mut PhoneScreen, vars: &mut Vars, phone: &Phone, (layer, index): (u8, u16)) {
        let mut list = DrawList::with_capacity(512);
        screen.draw(vars, phone, &Glyphs::of(&[]), &mut list);
        let mut input = tap_on(list.hits(), layer, index);
        screen.update(vars, phone, &mut Silent, &mut input, list.hits());
    }

    #[test]
    fn a_finger_opens_an_app_goes_back_and_puts_the_phone_away() {
        let phone = Phone::default();
        let mut screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();
        for (w, v) in [
            (sw::HANDSET, 0),
            (sw::SLIDE, 29),
            (sw::MODE, 1),
            (sw::HOME, 0x100),
        ] {
            vars.set_work(w, v);
        }
        // The contacts icon, then the red phone's button.
        tap(&mut screen, &mut vars, &phone, (0x15, 0));
        assert_eq!(vars.work(sw::MODE), 9);
        tap(&mut screen, &mut vars, &phone, (LAYER_BACK, 0));
        assert_eq!(vars.work(sw::MODE), 1);
        // The options icon, then the bar's home icon.
        tap(&mut screen, &mut vars, &phone, (0x15, 3));
        assert_eq!(vars.work(sw::MODE), 3);
        tap(&mut screen, &mut vars, &phone, (LAYER_BACK, 1));
        assert_eq!(vars.work(sw::MODE), 1);
        // Home: back is the right click, which puts the phone away at once (0x4712A0).
        tap(&mut screen, &mut vars, &phone, (LAYER_BACK, 0));
        assert!(vars.flag(SF_CLOSE));
    }

    #[test]
    fn phone_4_scrolls_rine_only_when_open_in_rine_with_flag_2609() {
        let screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();
        vars.set_work(6652, 100);
        vars.set_work(6653, 300);

        // Missing any of slide != 0, flag 2609, or mode 7 does nothing.
        let mut down = MenuInput {
            wheel: -1,
            ..MenuInput::default()
        };
        screen.scroll_rine(&mut vars, &mut down);
        assert_eq!(vars.work(6652), 100);

        vars.set_work(sw::SLIDE, 29);
        vars.set_work(sw::MODE, 7);
        screen.scroll_rine(&mut vars, &mut down);
        assert_eq!(vars.work(6652), 100);

        vars.set_flag(SF_RINE_SCROLL, true);
        vars.set_work(sw::MODE, 1);
        screen.scroll_rine(&mut vars, &mut down);
        assert_eq!(vars.work(6652), 100);

        // All three set: wheel and held directions scroll, cancel/close keys are ignored.
        vars.set_work(sw::MODE, 7);
        let mut input = MenuInput {
            wheel: -1,
            pressed: pad::B | pad::L2,
            right_click: true,
            ..MenuInput::default()
        };
        screen.scroll_rine(&mut vars, &mut input);
        assert_eq!(vars.work(6652), 136);
        assert_eq!(vars.work(sw::MODE), 7);
        assert!(!vars.flag(SF_CLOSE));
        assert_eq!(input.pressed, pad::B | pad::L2);

        let mut up = MenuInput {
            held: pad::UP,
            ..MenuInput::default()
        };
        screen.scroll_rine(&mut vars, &mut up);
        assert_eq!(vars.work(6652), 124);
    }

    #[test]
    fn either_l2_or_r2_closes_the_phone_and_consumes_its_bit() {
        let phone = Phone::default();
        let mut screen = PhoneScreen::new(Language::English);
        for key in [pad::L2, pad::R2] {
            let mut vars = Vars::new();
            vars.set_work(sw::SLIDE, 29);
            vars.set_work(sw::MODE, 1);
            let mut input = MenuInput {
                pressed: key,
                ..MenuInput::default()
            };
            screen.update(&mut vars, &phone, &mut Silent, &mut input, &[]);
            assert!(vars.flag(SF_CLOSE));
            assert!(vars.flag(SF_CLOSE_KEEP));
            assert!(vars.flag(2617));
            assert_eq!(input.pressed & pad::CUSTOM[22], 0);
        }
    }
}
