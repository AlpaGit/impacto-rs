//! Amadeus, the third home app (`Game.exe` mode 19: update 0x470E10, draw 0x46C530): its
//! logo plays once, then accept calls Amadeus. Mode 20 (0x46C650), which only the script
//! sets, shows the logo with another line and no button.

use super::{SF_HELD, close_keys, leave, phone_text, sw};
use crate::draw::{Alpha, DrawList, Rect, Surface};
use crate::input::{ACCEPT, CANCEL, MenuInput};
use crate::script::ScriptVars;
use crate::text::{self, Font, Strings, Wrap};
use impacto_vm::phone::PhoneTables;

/// The colour of Amadeus's lines.
const GOLD: u32 = 0xDC_C95A;
/// The line under the logo: the call's prompt, and mode 20's.
const PROMPT: u16 = 0x1B;
const WAITING: u16 = 0x1A;
/// The logo's frames (`phone`, seven 246-pixel cells a row from x 1356), each held two
/// draws; past the last, the still logo.
const LAST_FRAME: i32 = 35;
const STILL: i32 = 37;

/// `Game.exe` 0x470E10.
pub(super) fn update(vars: &mut impl ScriptVars, input: &mut MenuInput) {
    if !vars.flag(SF_HELD) {
        if close_keys(vars, input) {
            return;
        }
        if input.pressed & CANCEL != 0 || input.right_click {
            vars.set_work(sw::MODE, 1);
            return;
        }
    }
    if input.pressed & ACCEPT != 0 || input.click {
        vars.set_work(sw::CALLEE, 0);
        leave(vars, 5);
    }
}

/// `Game.exe` 0x46C530: the logo, the prompt and the call button.
pub(super) fn draw(
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    at: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    draw_line(vars, tables, strings, PROMPT, at, a, out);
    let [x, y] = at;
    out.sprite(
        Surface::PHONE,
        Rect::new(1110.0, 1128.0, 240.0, 72.0),
        x + 1494.0,
        y + 564.0,
        a,
    );
}

/// `Game.exe` 0x46C650: mode 20, the logo and its line.
pub(super) fn draw_waiting(
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    at: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    draw_line(vars, tables, strings, WAITING, at, a, out);
}

/// The logo (0x46B680) and phone text `line` wrapped under it in gold, as the Amadeus
/// screens open.
pub(super) fn draw_line(
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    line: u16,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    draw_logo(vars, [x, y], a, out);
    let (lx, ly) = (x as i32, y as i32);
    let prompt = phone_text(tables, line);
    for (d, color) in [(1, 0), (0, GOLD)] {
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
        text::draw_wrapped(out, strings, prompt, run);
    }
}

/// `Game.exe` 0x46B680: the background, then the logo's frame, which this draw advances
/// (`$W[6643]` counts draws, `$W[6644]` is the frame).
pub(super) fn draw_logo(
    vars: &mut impl ScriptVars,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let left = x + 1386.0;
    out.sprite(
        Surface::PHONE,
        Rect::new(900.0, 0.0, 450.0, 756.0),
        left,
        y + 60.0,
        a,
    );
    let tick = vars.work(sw::LOGO_TICK) + 1;
    if tick > 1 {
        vars.set_work(sw::LOGO_TICK, 0);
        let frame = vars.work(sw::LOGO_FRAME) + 1;
        vars.set_work(
            sw::LOGO_FRAME,
            if frame > LAST_FRAME { STILL } else { frame },
        );
    } else {
        vars.set_work(sw::LOGO_TICK, tick);
    }
    match vars.work(sw::LOGO_FRAME) {
        0 => {}
        STILL => out.sprite(
            Surface::PHONE,
            Rect::new(942.0, 768.0, 408.0, 282.0),
            x + 1410.0,
            y + 156.0,
            a,
        ),
        n => {
            let src = Rect::new(
                ((n % 7) * 246 + 1356) as f32,
                ((n / 7) * 246) as f32,
                240.0,
                240.0,
            );
            let dst = Rect::new(left, y + 72.0, 450.0, 450.0);
            out.stretched(Surface::PHONE, src, dst, 0xFF_FFFF, a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;

    fn press(bits: u32) -> MenuInput {
        MenuInput {
            pressed: bits,
            ..MenuInput::default()
        }
    }

    #[test]
    fn a_held_call_cannot_be_cancelled_only_taken() {
        let mut vars = Vars::new();
        vars.set_work(sw::MODE, 19);
        vars.set_flag(SF_HELD, true);
        update(&mut vars, &mut press(CANCEL));
        assert_eq!(vars.work(sw::MODE), 19);
        update(&mut vars, &mut press(ACCEPT));
        assert_eq!(vars.work(sw::REQUEST), 5);
        assert!(vars.flag(super::super::SF_CLOSE));
    }
}
