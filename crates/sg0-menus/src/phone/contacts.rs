//! The contacts (`Game.exe` mode 9: update 0x470A50, draw 0x46BF70) and the call
//! confirmation over them (mode 10: update 0x470C50, draw 0x46C430 with the phone's dialog
//! box 0x473090).

use super::{PHONE_B, PhoneScreen, close_keys, phone_text, sw};
use crate::draw::{Alpha, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::input::{ACCEPT, CANCEL, LEFT, MenuInput, RIGHT};
use crate::script::ScriptVars;
use crate::text::{self, Font, Strings, TextRun, Wrap};
use impacto_vm::pad;
use impacto_vm::phone::PhoneTables;

const LAYER_ROWS: u8 = 0x16;
const LAYER_DIALOG: u8 = 0x19;
const ROW_HEIGHT: f32 = 66.0;
/// Strings of the phone script (`_phone.scx`, from its base word): the contacts' title, the
/// call question and its two answers.
const TITLE: u16 = 10;
const CALL: u16 = 8;
const YES: u16 = 5;
const NO: u16 = 6;
/// Who to call, for the script (`$W[6609]`), with `$W[6608]` 1.
const SW_CALLEE: usize = 6609;
/// The answers' colours: under the cursor, else.
const CHOSEN: u32 = 0xFF_FFFF;
const OTHER: u32 = 0x2E_99F7;

/// `Game.exe` 0x470A50.
pub(super) fn update(
    screen: &PhoneScreen,
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    input: &mut MenuInput,
    hits: &[HitRect],
) {
    let n = screen.contacts.len();
    // INVARIANT: at most 11 contacts.
    let row = (0..n).find(|&r| input.over(hits, LAYER_ROWS, r as u16));
    if let Some(r) = row {
        vars.set_work(sw::CONTACT, r as i32);
    }
    if close_keys(vars, input) {
        return;
    }
    if input.pressed & CANCEL != 0 || input.right_click {
        vars.set_work(sw::MODE, 1);
        return;
    }
    if n == 0 {
        return;
    }
    if input.click {
        let Some(r) = row else { return };
        // INVARIANT: r < 11.
        vars.set_work(sw::CONTACT, r as i32);
    } else if input.pressed & ACCEPT == 0 {
        // The pad's own up and down, not the configurable ones (`Game.exe` 0x470B1A).
        let cursor = vars.work(sw::CONTACT);
        let last = n as i32 - 1;
        if input.repeated & pad::UP != 0 {
            vars.set_work(sw::CONTACT, if cursor != 0 { cursor - 1 } else { last });
        }
        if input.repeated & pad::DOWN != 0 {
            let cursor = vars.work(sw::CONTACT);
            vars.set_work(sw::CONTACT, if cursor < last { cursor + 1 } else { 0 });
        }
        return;
    }
    // A contact can be called once its second flag is set.
    let Some(contact) = usize::try_from(vars.work(sw::CONTACT))
        .ok()
        .and_then(|c| screen.contacts.get(c))
        .and_then(|&c| tables.contacts.get(usize::from(c)))
    else {
        return;
    };
    if contact.flag_b != 0 && vars.flag(usize::from(contact.flag_b)) {
        vars.set_work(sw::LAST, 0xFFFF);
        vars.set_work(sw::MODE, 10);
    }
}

/// `Game.exe` 0x470C50: call or not.
pub(super) fn update_call(
    screen: &PhoneScreen,
    vars: &mut impl ScriptVars,
    input: &mut MenuInput,
    hits: &[HitRect],
) {
    let answer = (0..2).find(|&a| input.over(hits, LAYER_DIALOG, a as u16));
    if let Some(a) = answer {
        vars.set_work(sw::LAST, a);
    }
    if close_keys(vars, input) {
        return;
    }
    if input.pressed & CANCEL != 0 || input.right_click {
        vars.set_work(sw::MODE, 9);
        return;
    }
    if input.pressed & ACCEPT == 0 {
        if !input.click {
            if input.repeated & LEFT != 0 {
                vars.set_work(sw::LAST, 0);
            }
            if input.repeated & RIGHT != 0 {
                vars.set_work(sw::LAST, 1);
            }
            return;
        }
        let Some(a) = answer else { return };
        vars.set_work(sw::LAST, a);
    }
    match vars.work(sw::LAST) {
        0 => {
            vars.set_work(sw::REQUEST, 1);
            let callee = usize::try_from(vars.work(sw::CONTACT))
                .ok()
                .and_then(|c| screen.contacts.get(c));
            if let Some(&c) = callee {
                vars.set_work(SW_CALLEE, i32::from(c));
            }
            vars.set_flag(super::SF_CLOSE, true);
            vars.set_flag(2620, true);
            vars.set_flag(2606, true);
        }
        1 => vars.set_work(sw::MODE, 9),
        _ => {}
    }
}

/// `Game.exe` 0x46BF70.
pub(super) fn draw(
    screen: &PhoneScreen,
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let left = x + 1386.0;
    let back = Rect::new(1932.0, 60.0, 450.0, 24.0);
    out.stretched(
        PHONE_B,
        back,
        Rect::new(left, y + 108.0, 450.0, 660.0),
        0xFF_FFFF,
        a,
    );
    out.sprite(
        PHONE_B,
        Rect::new(1932.0, 0.0, 450.0, 54.0),
        left,
        y + 60.0,
        a,
    );
    let bar = y + vars.work(sw::CONTACT) as f32 * ROW_HEIGHT;
    out.sprite(
        PHONE_B,
        Rect::new(1932.0, 102.0, 450.0, 36.0),
        left,
        bar + 108.0,
        a,
    );
    out.sprite(
        PHONE_B,
        Rect::new(1932.0, 144.0, 450.0, 36.0),
        left,
        bar + 144.0,
        a,
    );
    for (i, &c) in screen.contacts.iter().enumerate() {
        let top = y + 114.0 + ROW_HEIGHT * i as f32;
        out.sprite(
            PHONE_B,
            Rect::new(1932.0, 90.0, 450.0, 6.0),
            left,
            top + 60.0,
            a,
        );
        if let Some(contact) = tables.contacts.get(usize::from(c)) {
            let icon = Rect::new(0.0, f32::from(contact.icon) * 96.0, 90.0, 90.0);
            let dst = Rect::new(x + 1416.0, top, 60.0, 60.0);
            out.stretched(Surface::PHONE_RINE, icon, dst, 0xFF_FFFF, a);
        }
        // INVARIANT: at most 11 contacts.
        out.hit(
            LAYER_ROWS,
            i as u16,
            Rect::new(left, top - 6.0, 450.0, ROW_HEIGHT),
        );
    }
    // Texts in the 1280x720 space, as the game converts the handset's pixels.
    let (lx, ly) = (left as i32, y as i32);
    let title = phone_text(tables, TITLE);
    shadowed(
        out,
        strings,
        title,
        ((lx * 2 + 96) / 3, (ly * 2 + 144) / 3),
        0x34_3434,
        a,
    );
    for (i, &c) in screen.contacts.iter().enumerate() {
        let Some(contact) = tables.contacts.get(usize::from(c)) else {
            continue;
        };
        let name = phone_text(tables, contact.name);
        let at = ((lx * 2 + 204) / 3, (ly * 2 + 264 + 132 * i as i32) / 3);
        shadowed(out, strings, name, at, 0xFF_FFFF, a);
    }
}

/// `Game.exe` 0x46C430: the contacts with the call question over them.
pub(super) fn draw_call(
    screen: &PhoneScreen,
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    at: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    draw(screen, vars, tables, strings, at, a, out);
    let answer = vars.work(sw::LAST);
    dialog(tables, strings, (CALL, YES, Some(NO)), answer, at, a, out);
}

/// A phone text at size 20 with its black shadow one unit down and right.
fn shadowed(
    out: &mut DrawList,
    strings: &impl Strings,
    s: text::StrRef,
    (x, y): (i32, i32),
    color: u32,
    a: Alpha,
) {
    for (dx, c) in [(1, 0), (0, color)] {
        let run = TextRun {
            x: x + dx,
            y: y + dx,
            max_width: 220,
            color: c,
            size: 20,
            alpha: a,
            font: Font::Phone,
        };
        text::draw(out, strings, s, run);
    }
}

/// `Game.exe` 0x473090: the phone's dialog box, its message and one or two answers, the
/// one in `answer` lit.
pub(super) fn dialog(
    tables: &PhoneTables,
    strings: &impl Strings,
    (message, first, second): (u16, u16, Option<u16>),
    answer: i32,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let left = x + 1386.0;
    out.push(DrawCmd::Fill {
        dst: Rect::new(left, y + 56.0, 450.0, 696.0),
        color: 0,
        alpha: 0x80,
    });
    out.sprite(
        PHONE_B,
        Rect::new(1932.0, 456.0, 426.0, 168.0),
        x + 1398.0,
        y + 270.0,
        a,
    );
    out.sprite(
        PHONE_B,
        Rect::new(2310.0, 234.0, 36.0, 42.0),
        x + 1416.0,
        y + 300.0,
        a,
    );
    let (lx, ly) = (left as i32, y as i32);
    let message = phone_text(tables, message);
    for (d, color) in [(1, 0), (0, 0xFF_FFFF)] {
        let run = Wrap {
            x: (lx * 2 + 0x9C) / 3 + d,
            y: (ly * 2 + 0x264) / 3 + d,
            max_width: 220,
            first_line: 0,
            end_line: 100,
            color,
            size: 20,
            alpha: a,
            font: Font::Phone,
        };
        text::draw_wrapped(out, strings, message, run);
    }
    let row = (ly * 2 + 0x2DC) / 3;
    let lit = |i| if answer == i { CHOSEN } else { OTHER };
    // The answers are centred by their width at size 30, in screen pixels.
    let width = |s| text::text_of(strings, s).map_or(0, |t| text::phone_width(t, 30) as i32);
    let first = phone_text(tables, first);
    let w = width(first);
    let start = lx - (w >> 1);
    let label = |out: &mut DrawList, s, tx: i32, color| {
        shadowed(out, strings, s, (tx, row), color, a);
    };
    let hit = |out: &mut DrawList, i, hx: i32, w: i32| {
        out.hit(
            LAYER_DIALOG,
            i,
            Rect::new(hx as f32, y + 360.0, (w + 12) as f32, 44.0),
        );
    };
    match second {
        Some(second) => {
            label(out, first, (start * 2 + 0xF0) / 3, lit(0));
            hit(out, 0, start + 0x72, w);
            let second = phone_text(tables, second);
            let w2 = width(second);
            let start2 = lx - (w2 >> 1);
            label(out, second, (start2 * 2 + 0x294) / 3, lit(1));
            hit(out, 1, start2 + 0x144, w2);
        }
        None => {
            label(out, first, (start * 2 + 0x294) / 3, lit(0));
            hit(out, 0, start + 0x144, w);
        }
    }
}
