//! The phone's home screen (`Game.exe` update 0x4712A0, draw 0x46CCE0): a wallpaper and
//! four icons, contacts, RINE, Amadeus (shown once flag 2602 is set) and the options. The
//! icons sit along one edge or in the corners, as `$W[2015]` says.
//!
//! Also the question to turn the phone off over it (mode 2: 0x4717B0, 0x46CD50), which only
//! the script sets.

use super::{LAYER_DIALOG, PHONE_B, PhoneScreen, close_keys, contacts, put_away, sw};
use crate::draw::{Alpha, DrawCmd, DrawList, HitRect, Rect};
use crate::input::{ACCEPT, CANCEL, DOWN, LEFT, MenuInput, RIGHT, UP};
use crate::script::ScriptVars;
use crate::text::Strings;
use impacto_vm::phone::PhoneTables;

/// Hit layer of the icons.
const LAYER: u8 = 0x15;
/// The home cursor's "nothing selected" bit, and the value the mouse sets.
const NONE: i32 = 0x100;
const POINTER: i32 = 0x10;
const ICON_SIZE: [f32; 2] = [102.0, 126.0];
/// Icons' places in the screen for each layout (`Game.exe` 0x5CB940).
const PLACES: [[[f32; 2]; 4]; 5] = [
    [
        [12.0, 600.0],
        [120.0, 600.0],
        [234.0, 600.0],
        [342.0, 600.0],
    ],
    [
        [336.0, 54.0],
        [336.0, 192.0],
        [336.0, 330.0],
        [336.0, 600.0],
    ],
    [[12.0, 54.0], [12.0, 192.0], [12.0, 330.0], [12.0, 600.0]],
    [[12.0, 54.0], [336.0, 54.0], [12.0, 600.0], [336.0, 600.0]],
    [[12.0, 54.0], [342.0, 54.0], [120.0, 54.0], [234.0, 54.0]],
];
/// The next icon up, down, left and right of each, per layout (`Game.exe` 0x5CB9E0); 0xFF
/// for none. The game has four layouts here; past them it reads the next table.
const NEXT: [[[u8; 4]; 4]; 4] = [
    [
        [255, 255, 3, 1],
        [255, 255, 0, 2],
        [255, 255, 1, 3],
        [255, 255, 2, 0],
    ],
    [
        [3, 1, 255, 255],
        [0, 2, 255, 255],
        [1, 3, 255, 255],
        [2, 0, 255, 255],
    ],
    [
        [3, 1, 255, 255],
        [0, 2, 255, 255],
        [1, 3, 255, 255],
        [2, 0, 255, 255],
    ],
    [[2, 2, 1, 1], [3, 3, 0, 0], [0, 0, 3, 3], [1, 1, 2, 2]],
];
/// The flags that disable each icon (`Game.exe` 0x4713A0 on).
const DISABLED: [usize; 3] = [2611, 2612, 2613];

/// `Game.exe` 0x4712A0.
pub(super) fn update(
    screen: &mut PhoneScreen,
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    input: &mut MenuInput,
    hits: &[HitRect],
) {
    let hovered = (0..4).find(|&i: &i32| input.over(hits, LAYER, i as u16));
    if input.pointer_moved {
        vars.set_work(sw::HOME, POINTER);
    }
    if let Some(i) = hovered {
        vars.set_work(sw::HOME, i);
    }
    if super::close_keys(vars, input) {
        return;
    }
    let cursor = vars.work(sw::HOME);
    if input.pressed & CANCEL != 0 {
        if cursor & NONE == 0 {
            vars.set_work(sw::HOME, cursor | NONE);
        } else {
            super::put_away(vars);
        }
        return;
    }
    if input.right_click {
        vars.set_work(sw::HOME, vars.work(sw::HOME) | NONE);
        super::put_away(vars);
    }
    if input.click {
        let Some(i) = hovered else { return };
        vars.set_work(sw::HOME, i);
    } else if input.pressed & ACCEPT == 0 {
        navigate(vars, input);
        return;
    }
    let cursor = vars.work(sw::HOME);
    if !(0..4).contains(&cursor) {
        vars.set_work(sw::HOME, cursor & 3);
        return;
    }
    activate(screen, vars, tables, cursor);
}

/// The pad moves between icons; from no selection, a direction selects the icon the bits
/// left (`Game.exe` 0x47140C).
fn navigate(vars: &mut impl ScriptVars, input: &MenuInput) {
    let cursor = vars.work(sw::HOME);
    if !(0..4).contains(&cursor) {
        if input.held & (UP | DOWN | LEFT | RIGHT) != 0 {
            vars.set_work(sw::HOME, cursor & 3);
        }
        return;
    }
    let Some(next) = usize::try_from(vars.work(sw::ICONS))
        .ok()
        .and_then(|layout| NEXT.get(layout))
    else {
        return;
    };
    let third = vars.flag(super::SF_THIRD_APP);
    let mut at = cursor as usize;
    for (dir, key) in [UP, DOWN, LEFT, RIGHT].into_iter().enumerate() {
        if input.repeated & key == 0 {
            continue;
        }
        let mut to = next[at][dir];
        // The hidden third icon is skipped: its own neighbour that way, if any.
        while to == 2 && !third {
            to = next[2][dir];
        }
        if to != 0xFF {
            at = usize::from(to);
        }
    }
    // INVARIANT: at < 4.
    vars.set_work(sw::HOME, at as i32);
}

/// Opens the app of icon `icon` (`Game.exe` 0x4714A0).
fn activate(screen: &mut PhoneScreen, vars: &mut impl ScriptVars, tables: &PhoneTables, icon: i32) {
    let enabled = |i: usize| !vars.flag(DISABLED[i]);
    let (first, second, third) = (enabled(0), enabled(1), enabled(2));
    match icon {
        0 if first => {
            screen.list_contacts(vars, tables);
            vars.set_work(sw::MODE, 9);
        }
        1 if second => {
            if vars.work(sw::CONVERSATION) != 0 {
                if vars.flag(1604) {
                    vars.set_flag(1603, true);
                }
                vars.set_flag(2615, true);
                vars.set_work(sw::MODE, 8);
            } else if !vars.flag(2748) {
                vars.set_work(sw::MODE, 7);
            } else {
                super::leave(vars, 3);
            }
        }
        2 if third => {
            vars.set_work(sw::LOGO_TICK, 0);
            vars.set_work(sw::LOGO_FRAME, 0);
            if !vars.flag(2750) {
                vars.set_work(sw::MODE, 19);
            } else {
                super::leave(vars, 4);
            }
        }
        3 => vars.set_work(sw::MODE, 3),
        _ => {}
    }
}

/// `Game.exe` 0x46CCE0: the wallpaper, dimmed while an icon is selected, and the icons.
pub(super) fn draw(
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    [x, y]: [f32; 2],
    a: i32,
    out: &mut DrawList,
) {
    super::draw_wallpaper(vars, tables, [x, y], a, out);
    if vars.work(sw::HOME) & NONE == 0 {
        out.push(DrawCmd::Fill {
            dst: Rect::new(x + 1386.0, y + 60.0, 450.0, 696.0),
            color: 0,
            alpha: 0x40,
        });
    }
    draw_icons(vars, [x, y], a, out);
}

/// `Game.exe` 0x4717B0: turn the phone off? Yes hands it to the script with flags 2604,
/// 2620 and 2606, no or cancel puts it away. The close keys set their flags and the
/// question still takes the frame's other keys.
pub(super) fn update_power_off(
    vars: &mut impl ScriptVars,
    input: &mut MenuInput,
    hits: &[HitRect],
) {
    let over = (0..2).find(|&i| input.over(hits, LAYER_DIALOG, i as u16));
    if let Some(i) = over {
        vars.set_work(sw::LAST, i);
    }
    close_keys(vars, input);
    if input.pressed & CANCEL != 0 || input.right_click {
        vars.set_work(sw::LAST, 1);
    } else if input.click {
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
            for flag in [super::SF_CLOSE, 2620, 2606] {
                vars.set_flag(flag, true);
            }
        }
        1 => put_away(vars),
        _ => {}
    }
}

/// `Game.exe` 0x46CD50: the home screen, undimmed, under the question.
pub(super) fn draw_power_off(
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    at: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    super::draw_wallpaper(vars, tables, at, a, out);
    draw_icons(vars, at, a, out);
    let answer = vars.work(sw::LAST);
    contacts::dialog(tables, strings, (7, 5, Some(6)), answer, at, a, out);
}

/// `Game.exe` 0x470250.
fn draw_icons(vars: &impl ScriptVars, [x, y]: [f32; 2], a: i32, out: &mut DrawList) {
    let layout = if vars.work(sw::HANDSET) != 0 {
        4
    } else {
        vars.work(sw::ICONS)
    };
    let Some(places) = usize::try_from(layout).ok().and_then(|l| PLACES.get(l)) else {
        return;
    };
    let cursor = vars.work(sw::HOME);
    for (icon, place) in places.iter().enumerate() {
        if icon == 2 && !vars.flag(super::SF_THIRD_APP) {
            continue;
        }
        let lit = cursor == icon as i32;
        let sx = if lit { 0xA56 } else { 0x8A6 } + 0x6C * icon;
        let at = [x + 1386.0 + place[0], y + 24.0 + place[1]];
        let src = Rect::new(sx as f32, 1410.0, ICON_SIZE[0], ICON_SIZE[1]);
        out.sprite(PHONE_B, src, at[0], at[1], a);
        // INVARIANT: four icons.
        out.hit(
            LAYER,
            icon as u16,
            Rect::new(at[0], at[1], ICON_SIZE[0], ICON_SIZE[1]),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Language;
    use crate::script::testing::Vars;

    fn press(bits: u32) -> MenuInput {
        MenuInput {
            pressed: bits,
            repeated: bits,
            ..MenuInput::default()
        }
    }

    fn step(vars: &mut Vars, input: MenuInput) {
        let mut input = input;
        let tables = PhoneTables::default();
        update(
            &mut PhoneScreen::new(Language::English),
            vars,
            &tables,
            &mut input,
            &[],
        );
    }

    #[test]
    fn the_pad_skips_the_hidden_third_icon() {
        let mut vars = Vars::new();
        vars.set_work(sw::HOME, 1);
        step(&mut vars, press(RIGHT));
        assert_eq!(vars.work(sw::HOME), 3, "icon 2 is hidden");
        vars.set_flag(super::super::SF_THIRD_APP, true);
        vars.set_work(sw::HOME, 1);
        step(&mut vars, press(RIGHT));
        assert_eq!(vars.work(sw::HOME), 2);
    }

    #[test]
    fn cancel_deselects_then_puts_the_phone_away() {
        let mut vars = Vars::new();
        vars.set_work(sw::HOME, 1);
        step(&mut vars, press(CANCEL));
        assert_eq!(vars.work(sw::HOME), 1 | NONE);
        assert!(!vars.flag(super::super::SF_CLOSE));
        step(&mut vars, press(CANCEL));
        assert!(vars.flag(super::super::SF_CLOSE));
    }

    #[test]
    fn rine_opens_the_waiting_conversation() {
        let mut vars = Vars::new();
        vars.set_work(sw::HOME, 1);
        vars.set_work(sw::CONVERSATION, 1);
        step(&mut vars, press(ACCEPT));
        assert_eq!(vars.work(sw::MODE), 8);
        vars.set_work(sw::CONVERSATION, 0);
        step(&mut vars, press(ACCEPT));
        assert_eq!(vars.work(sw::MODE), 7);
    }
}
