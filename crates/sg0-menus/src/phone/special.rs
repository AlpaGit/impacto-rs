//! The screens the script puts in place of the home screen (`Game.exe` mode 1 with a
//! flag, or modes 13, 17 and 18 drawn alone): an incoming call (flag 2740), Amadeus
//! calling with one or two answers (2743), and Amadeus asking a question (2749).

use super::{
    LAYER_DIALOG, PHONE_B, SF_HELD, amadeus, close_keys, contacts, label, leave, phone_text,
    put_away, sw,
};
use crate::draw::{Alpha, DrawList, HitRect, Rect, Surface};
use crate::input::{ACCEPT, CANCEL, DOWN, LEFT, MenuInput, RIGHT, UP};
use crate::script::ScriptVars;
use crate::text::{self, Font, Strings, Wrap};
use impacto_vm::phone::PhoneTables;

/// The incoming call can be declined.
const SF_CALL_DECLINE: usize = 2744;
/// Amadeus offers a second answer.
const SF_AMADEUS_SECOND: usize = 2745;
/// No answer chosen.
const NONE: i32 = 0xFF;
/// The answers' colours when not chosen: answer green, decline red.
const ANSWER: u32 = 0x5A_DE1F;
const DECLINE: u32 = 0xE4_1616;
/// Texts of the screens (`word + n`).
const INCOMING: u16 = 0x11;
const ANSWER_TEXT: u16 = 0x12;
const DECLINE_TEXT: u16 = 0x13;
const AMADEUS_CALLS: u16 = 0x19;
const QUESTION: u16 = 7;
const YES: u16 = 5;
const NO: u16 = 6;

/// The answers the screen offers: 1, or 2 when `flag` is set; a cursor past them is none.
fn answers(vars: &mut impl ScriptVars, cursor: usize, flag: usize) -> i32 {
    let n = if vars.flag(flag) { 2 } else { 1 };
    if vars.work(cursor) as u32 >= n as u32 {
        vars.set_work(cursor, NONE);
    }
    n
}

fn hovered(input: &MenuInput, hits: &[HitRect]) -> Option<i32> {
    (0..2).find(|&i| input.over(hits, LAYER_DIALOG, i as u16))
}

/// The close keys, then cancel, unless the script holds the screen (flag 2747); true when
/// either acted.
fn leave_keys(vars: &mut impl ScriptVars, input: &mut MenuInput) -> bool {
    if vars.flag(SF_HELD) {
        return false;
    }
    if close_keys(vars, input) {
        return true;
    }
    if input.pressed & CANCEL != 0 || input.right_click {
        put_away(vars);
        return true;
    }
    false
}

/// `Game.exe` 0x4722A0: the incoming call, answered (`$W[6609]` 0) or declined (1) with
/// `$W[6608]` 2.
pub(super) fn update_call(vars: &mut impl ScriptVars, input: &mut MenuInput, hits: &[HitRect]) {
    let n = answers(vars, sw::SPECIAL, SF_CALL_DECLINE);
    let over = hovered(input, hits);
    if n > 1
        && let Some(i) = over
    {
        vars.set_work(sw::SPECIAL, i);
    }
    if leave_keys(vars, input) {
        return;
    }
    if input.pressed & ACCEPT == 0 {
        if !input.click {
            if input.repeated & LEFT != 0 {
                vars.set_work(sw::SPECIAL, 0);
            }
            if input.repeated & RIGHT != 0 {
                vars.set_work(sw::SPECIAL, 1);
            }
            return;
        }
        // One answer takes a click anywhere; two need one on an answer.
        if n != 1 {
            let Some(i) = over else { return };
            vars.set_work(sw::SPECIAL, i);
        }
    }
    let chosen = vars.work(sw::SPECIAL);
    if chosen != NONE {
        vars.set_work(sw::CALLEE, chosen);
        leave(vars, 2);
    }
}

/// `Game.exe` 0x470F20: Amadeus calls; up and down pick the answer, sent in `$W[6609]` with
/// `$W[6608]` 5.
pub(super) fn update_amadeus(vars: &mut impl ScriptVars, input: &mut MenuInput) {
    answers(vars, sw::AMADEUS_ANSWER, SF_AMADEUS_SECOND);
    if leave_keys(vars, input) {
        return;
    }
    if input.pressed & ACCEPT == 0 && !input.click {
        if input.repeated & UP != 0 {
            vars.set_work(sw::AMADEUS_ANSWER, 0);
        }
        if input.repeated & DOWN != 0 {
            let second = vars.flag(SF_AMADEUS_SECOND);
            vars.set_work(sw::AMADEUS_ANSWER, i32::from(second));
        }
        return;
    }
    let chosen = vars.work(sw::AMADEUS_ANSWER);
    if chosen != NONE {
        vars.set_work(sw::CALLEE, chosen);
        leave(vars, 5);
    }
}

/// `Game.exe` 0x4710D0: Amadeus asks a yes or no question; yes goes with `$W[6608]` 6,
/// no puts the phone away. The close keys work even while the script holds the call.
pub(super) fn update_question(vars: &mut impl ScriptVars, input: &mut MenuInput, hits: &[HitRect]) {
    let over = hovered(input, hits);
    if let Some(i) = over {
        vars.set_work(sw::LAST, i);
    }
    if close_keys(vars, input) {
        return;
    }
    if input.pressed & CANCEL == 0 && !input.right_click {
        if input.click {
            let Some(i) = over else { return };
            vars.set_work(sw::LAST, i);
        } else if input.pressed & ACCEPT == 0 {
            if input.repeated & LEFT != 0 {
                vars.set_work(sw::LAST, 0);
            }
            if input.repeated & RIGHT != 0 {
                vars.set_work(sw::LAST, 1);
            }
            return;
        }
        match vars.work(sw::LAST) {
            0 => {
                vars.set_work(sw::CALLEE, 0);
                leave(vars, 6);
                return;
            }
            1 => {}
            _ => return,
        }
    }
    put_away(vars);
}

/// `Game.exe` 0x46E040: the caller's picture, name and detail, and the answers. The game
/// shifts the answers 32 pixels left in Chinese (0x476410 sets `[0x198A374]`).
pub(super) fn draw_call(
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    shift: i32,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let (lx, ly) = (x as i32, y as i32);
    let left = lx + 1386;
    let sx = if vars.work(sw::HANDSET) == 0 {
        1932.0
    } else {
        1476.0
    };
    out.sprite(
        PHONE_B,
        Rect::new(sx, 702.0, 450.0, 696.0),
        left as f32,
        y + 60.0,
        a,
    );
    let caller = usize::try_from(vars.work(sw::CALLER))
        .ok()
        .and_then(|i| tables.contacts.get(i));
    if let Some(c) = caller {
        let src = Rect::new(0.0, f32::from(c.icon) * 96.0, 90.0, 90.0);
        out.sprite(Surface::PHONE_RINE, src, x + 1416.0, y + 288.0, a);
    }
    out.sprite(
        PHONE_B,
        Rect::new(2310.0, 282.0, 48.0, 54.0),
        x + 1518.0,
        y + 396.0,
        a,
    );
    let white = 0xFF_FFFF;
    let incoming = phone_text(tables, INCOMING);
    let at = ((left * 2 + 0x174) / 3, (ly * 2 + 0x330) / 3);
    label(out, strings, incoming, at, white, 20, a);
    let chosen = vars.work(sw::SPECIAL);
    let answer = phone_text(tables, ANSWER_TEXT);
    let width = |s| text::text_of(strings, s).map_or(0, |t| text::phone_width(t, 30) as i32);
    let lit = |y: f32| if chosen != 0 { y - 48.0 } else { y };
    let button = Rect::new(1932.0, lit(1452.0), 36.0, 42.0);
    let row = |i: i32, w: i32| {
        Rect::new(
            (lx + shift + 1452 + 204 * i) as f32,
            y + 462.0,
            (w + 54) as f32,
            44.0,
        )
    };
    let last_width = if !vars.flag(SF_CALL_DECLINE) {
        out.sprite(PHONE_B, button, (lx + shift + 1656) as f32, y + 462.0, a);
        let color = if chosen != 0 { ANSWER } else { white };
        let at = (((left + shift) * 2 + 0x27C) / 3, (ly * 2 + 0x3A8) / 3);
        label(out, strings, answer, at, color, 20, a);
        width(answer)
    } else {
        out.sprite(PHONE_B, button, (lx + shift + 1458) as f32, y + 462.0, a);
        let ty = ((ly + 0x1D4) * 2) / 3;
        let color = if chosen != 0 { ANSWER } else { white };
        label(
            out,
            strings,
            answer,
            (((left + shift) * 2 + 0xE4) / 3, ty),
            color,
            20,
            a,
        );
        out.hit(LAYER_DIALOG, 0, row(0, width(answer)));
        let decline = phone_text(tables, DECLINE_TEXT);
        let sx = if chosen == 1 { 1980.0 } else { 1932.0 };
        let src = Rect::new(sx, 1507.0, 42.0, 30.0);
        out.sprite(PHONE_B, src, (lx + shift + 1656) as f32, y + 468.0, a);
        let color = if chosen != 1 { DECLINE } else { white };
        label(
            out,
            strings,
            decline,
            (((left + shift) * 2 + 0x27C) / 3, ty),
            color,
            20,
            a,
        );
        width(decline)
    };
    out.hit(LAYER_DIALOG, 1, row(1, last_width));
    // The game passes 0xFFFFFFF for white here; the renderer keeps the low 24 bits.
    if let Some(c) = caller {
        let tx = (left * 2 + 0x114) / 3;
        let name = phone_text(tables, c.name);
        label(
            out,
            strings,
            name,
            (tx, ((ly + 0x120) * 2) / 3),
            white,
            20,
            a,
        );
        let detail = phone_text(tables, c.detail);
        label(
            out,
            strings,
            detail,
            (tx, (ly * 2 + 0x288) / 3),
            white,
            20,
            a,
        );
    }
}

/// `Game.exe` 0x46C700: Amadeus's logo, its line and one or two answers, the chosen lit.
pub(super) fn draw_amadeus(
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    amadeus::draw_logo(vars, [x, y], a, out);
    let (lx, ly) = (x as i32, y as i32);
    let line = phone_text(tables, AMADEUS_CALLS);
    for (d, color) in [(1, 0), (0, amadeus::GOLD)] {
        let run = Wrap {
            x: (lx * 2 + 0xB10) / 3 + d,
            y: (ly * 2 + 0x3E4) / 3 + d,
            max_width: 220,
            first_line: 0,
            end_line: 100,
            color,
            size: 20,
            alpha: a,
            font: Font::Phone,
        };
        text::draw_wrapped(out, strings, line, run);
    }
    let chosen = vars.work(sw::AMADEUS_ANSWER);
    let sy = if chosen != 0 { 1056.0 } else { 1128.0 };
    let src = Rect::new(1110.0, sy, 240.0, 72.0);
    out.sprite(Surface::PHONE, src, x + 1494.0, y + 564.0, a);
    if vars.flag(SF_AMADEUS_SECOND) {
        let sy = if chosen == 1 { 1272.0 } else { 1200.0 };
        let src = Rect::new(1110.0, sy, 240.0, 72.0);
        out.sprite(Surface::PHONE, src, x + 1494.0, y + 636.0, a);
    }
}

/// `Game.exe` 0x46C8C0: Amadeus's screen with its question.
pub(super) fn draw_question(
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    at: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    draw_amadeus(vars, tables, strings, at, a, out);
    let answer = vars.work(sw::LAST);
    contacts::dialog(
        tables,
        strings,
        (QUESTION, YES, Some(NO)),
        answer,
        at,
        a,
        out,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;

    fn click() -> MenuInput {
        MenuInput {
            click: true,
            ..MenuInput::default()
        }
    }

    #[test]
    fn one_answer_takes_any_click_two_need_a_click_on_one() {
        let mut vars = Vars::new();
        vars.set_work(sw::SPECIAL, 0);
        update_call(&mut vars, &mut click(), &[]);
        assert_eq!(vars.work(sw::REQUEST), 2);
        assert_eq!(vars.work(sw::CALLEE), 0);

        let mut vars = Vars::new();
        vars.set_flag(SF_CALL_DECLINE, true);
        vars.set_work(sw::SPECIAL, 0);
        update_call(&mut vars, &mut click(), &[]);
        assert_eq!(vars.work(sw::REQUEST), 0, "a click beside the answers");
        let decline = HitRect {
            layer: LAYER_DIALOG,
            index: 1,
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
        };
        let mut input = MenuInput {
            pointer: Some([5.0, 5.0]),
            ..click()
        };
        update_call(&mut vars, &mut input, &[decline]);
        assert_eq!(vars.work(sw::CALLEE), 1);
    }
}
