//! The in-game system menu: `SystemMenu` and its drawing, ported from `Game.exe`.
//!
//! `_Startup_win.scx` opens it: `SystemMenu(0)` ([`SystemMenu::init`]), `$W[2143]` set,
//! `$W[2142]` counted from 0 to 96 by 3 a frame ([`SW_SYSMENUCT`]), then `SystemMenu(1)`
//! ([`SystemMenu::update`]) every frame until the script sees accept or cancel. The item is
//! `$W[3338]` ([`SW_SYSMENUCUR`]), which the script's jump table turns into:
//!
//! | item | action | item | action |
//! |---|---|---|---|
//! | 0 | backlog | 6 | options |
//! | 1 | quick save | 7 | help |
//! | 2 | save | 8 | back to the title (asks first) |
//! | 3 | quick load | 9 | full screen |
//! | 4 | load | 10 | quit the game (asks first) |
//! | 5 | TIPS | 11 | close the menu |
//!
//! The picture: the game's screen shrinks into the monitor of `menuchip` while the panel
//! of round buttons on the left is revealed through its mask; the button under the cursor
//! grows and lights up over 8 frames. Refused items are greyed and their accept is eaten.
//! No sound from here: the game's calls go to an empty function (`Game.exe` 0x489C20); the
//! script plays the opening, closing and refusal sounds.

use crate::draw::{Alpha, Blend, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::input::{ACCEPT, CANCEL, DOWN, LEFT, MenuInput, RIGHT, UP};
use crate::script::{
    SF_MENUHIDE, SF_NOBACKLOG1, SF_NOBACKLOG2, SF_NOQUICKLOAD, SF_QUICKSAVE, SF_QUICKSAVEFULL,
    SW_SYSMENUCT, SW_SYSMENUCUR, SW_SYSMENUSHOW, ScriptVars,
};

const ITEMS: usize = 12;
const BACKLOG: usize = 0;
const QUICK_SAVE: usize = 1;
const QUICK_LOAD: usize = 3;
/// [`SW_SYSMENUCT`] when the menu is fully open.
const OPEN: i32 = 96;
/// Frames for a button to grow under the cursor.
const GROW: u32 = 8;

/// The next item for each direction (`Game.exe` 0x5C9A58 down, 0x5C9A88 up, 0x5C9AB8 left,
/// 0x5C9AE8 right).
const NEXT_DOWN: [u8; ITEMS] = [2, 3, 4, 9, 5, 6, 7, 0, 10, 8, 1, 11];
const NEXT_UP: [u8; ITEMS] = [7, 10, 0, 1, 2, 4, 5, 6, 9, 3, 8, 11];
const NEXT_LEFT: [u8; ITEMS] = [1, 11, 3, 11, 3, 9, 8, 10, 11, 11, 11, 7];
const NEXT_RIGHT: [u8; ITEMS] = [11, 0, 11, 2, 11, 11, 11, 11, 6, 5, 7, 10];

/// A button's place on screen and its picture in `menuchip`: dst x, dst y, src x, src y,
/// width, height.
type Placed = [i16; 6];

/// Lit buttons, drawn under the cursor (`Game.exe` 0x5C9788).
const LIT: [Placed; ITEMS] = [
    [156, 42, 2634, 42, 144, 144],
    [54, 132, 2520, 132, 108, 114],
    [156, 198, 2634, 198, 144, 144],
    [54, 288, 2520, 288, 108, 114],
    [156, 348, 2634, 348, 144, 144],
    [156, 504, 2634, 504, 144, 144],
    [156, 660, 2634, 660, 144, 144],
    [156, 810, 2634, 810, 144, 144],
    [54, 750, 2520, 750, 108, 114],
    [54, 594, 2520, 594, 108, 114],
    [54, 900, 2520, 900, 108, 114],
    [294, 900, 2520, 444, 108, 114],
];

/// The five buttons that can be refused, as shown (`Game.exe` 0x5C98A8) and greyed
/// (0x5C9980); both are revealed through the mask 535 pixels left of the shown picture.
const ACTIVE: [Placed; 5] = [
    [174, 48, 2634, 1134, 222, 126],
    [60, 162, 2520, 1248, 102, 66],
    [174, 198, 2634, 1284, 222, 126],
    [60, 318, 2520, 1404, 102, 66],
    [174, 354, 2634, 1440, 222, 126],
];
const GREYED: [Placed; 5] = [
    [174, 48, 2634, 1614, 222, 126],
    [60, 162, 2520, 1728, 102, 66],
    [174, 198, 2634, 1764, 222, 126],
    [60, 318, 2520, 1884, 102, 66],
    [174, 354, 2634, 1920, 222, 126],
];
const MASK_OFFSET: f32 = 535.0;
const GREY: u32 = 0x88_8888;

/// Hit rectangles (`Game.exe` 0x4579A0): x, y, size, item.
const HITS: [(f32, f32, f32, u16); ITEMS] = [
    (168.0, 51.0, 123.0, 0),
    (168.0, 205.0, 123.0, 2),
    (168.0, 359.0, 123.0, 4),
    (168.0, 513.0, 123.0, 5),
    (168.0, 667.0, 123.0, 6),
    (168.0, 819.0, 123.0, 7),
    (62.0, 144.0, 91.0, 1),
    (62.0, 300.0, 91.0, 3),
    (62.0, 605.0, 91.0, 9),
    (62.0, 761.0, 91.0, 8),
    (62.0, 914.0, 91.0, 10),
    (301.0, 914.0, 91.0, 11),
];

/// The panel: a dark column, and the buttons' art revealed through the mask below it.
const COLUMN: Rect = Rect::new(2784.0, 0.0, 360.0, 1080.0);
const COLUMN_X: f32 = 42.0;
const BUTTONS: Rect = Rect::new(1932.0, 0.0, 588.0, 1080.0);
const BUTTONS_MASK_AT: [f32; 2] = [1932.0, 1086.0];

/// The monitor around the game's screen, the screen's place in it, and the reflection
/// over it (`Game.exe` 0x456F70).
const SCREEN: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);
const MONITOR: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);
const MONITOR_SCREEN: Rect = Rect::new(534.0, 204.0, 1152.0, 648.0);
const REFLECTION: Rect = Rect::new(0.0, 1086.0, 1920.0, 1080.0);

/// What the system menu reads besides the script's flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveState {
    /// Every quick save slot is in use (`Game.exe` 0x479090).
    pub quick_saves_full: bool,
}

/// The native state of the system menu: how far each button has grown.
#[derive(Debug, Default)]
pub struct SystemMenu {
    grown: [u32; ITEMS],
}

/// Which of the five refusable buttons are refused, as the drawing sees it.
fn greyed(vars: &impl ScriptVars, item: usize) -> bool {
    match item {
        BACKLOG => vars.flag(SF_NOBACKLOG1) || vars.flag(SF_NOBACKLOG2),
        QUICK_SAVE => !vars.flag(SF_QUICKSAVE) || vars.flag(SF_QUICKSAVEFULL),
        _ => false,
    }
}

impl SystemMenu {
    /// `SystemMenu(0)` (`Game.exe` 0x457B80).
    pub fn init(&mut self, vars: &mut impl ScriptVars, saves: SaveState) {
        self.grown = [0; ITEMS];
        vars.set_flag(SF_QUICKSAVEFULL, saves.quick_saves_full);
    }

    /// `SystemMenu(1)` (`Game.exe` 0x457BC0): moves the cursor, and eats the accept of a
    /// refused item. `hits` are the rectangles of the last [`Self::draw`].
    ///
    /// Deviation: the game writes the item under the pointer to [`SW_SYSMENUCUR`] only on
    /// frames without accept, so a tap, where the finger lands and accepts in the same frame,
    /// would run the item last hovered. It is written on every frame here; with a mouse,
    /// which hovers before it clicks, nothing changes.
    pub fn update(
        &mut self,
        vars: &mut impl ScriptVars,
        saves: SaveState,
        input: &mut MenuInput,
        hits: &[HitRect],
    ) {
        let mut cursor = usize::try_from(vars.work(SW_SYSMENUCUR))
            .ok()
            .filter(|&c| c < ITEMS)
            .unwrap_or(ITEMS - 1);
        if input.right_click {
            input.pressed |= CANCEL;
        }
        for item in 0..ITEMS {
            // INVARIANT: item < 12.
            if input.over(hits, 0, item as u16) {
                cursor = item;
                if input.click {
                    input.pressed |= ACCEPT;
                }
            }
        }
        if input.pressed & ACCEPT == 0 {
            for (button, next) in [
                (DOWN, &NEXT_DOWN),
                (UP, &NEXT_UP),
                (LEFT, &NEXT_LEFT),
                (RIGHT, &NEXT_RIGHT),
            ] {
                if input.repeated & button != 0 {
                    cursor = usize::from(next[cursor]);
                }
            }
        } else {
            let refused = match cursor {
                BACKLOG => vars.flag(SF_NOBACKLOG1) || vars.flag(SF_NOBACKLOG2),
                QUICK_SAVE => {
                    saves.quick_saves_full || !vars.flag(SF_QUICKSAVE) || vars.flag(SF_NOQUICKLOAD)
                }
                QUICK_LOAD => vars.flag(SF_NOQUICKLOAD),
                _ => false,
            };
            if refused {
                input.pressed &= !ACCEPT;
            }
        }
        // INVARIANT: cursor < 12.
        vars.set_work(SW_SYSMENUCUR, cursor as i32);
    }

    /// Draws the menu and advances the buttons' growth, like the game's system layer
    /// (`Game.exe` 0x456F70 then 0x4571D0): once per 60 Hz frame while [`SW_SYSMENUSHOW`] is
    /// set. [`Surface::SCENE`] must hold the game's screen as it was under the menu.
    pub fn draw(&mut self, vars: &impl ScriptVars, out: &mut DrawList) {
        if vars.work(SW_SYSMENUSHOW) == 0 || vars.flag(SF_MENUHIDE) {
            return;
        }
        let count = vars.work(SW_SYSMENUCT);
        draw_monitor(out, count);
        let alpha3 = count * 3;
        out.sprite(Surface::MENUCHIP, COLUMN, COLUMN_X, 0.0, alpha3.min(256));
        masked(out, BUTTONS, BUTTONS_MASK_AT, [0.0, 0.0], alpha3);
        for (item, (shown, grey)) in ACTIVE.iter().zip(&GREYED).enumerate() {
            let placed = if greyed(vars, item) { grey } else { shown };
            let src = Rect::new(
                placed[2].into(),
                placed[3].into(),
                placed[4].into(),
                placed[5].into(),
            );
            let mask_at = [f32::from(shown[2]) - MASK_OFFSET, shown[3].into()];
            masked(
                out,
                src,
                mask_at,
                [placed[0].into(), placed[1].into()],
                alpha3,
            );
        }
        if count != OPEN {
            return;
        }
        let cursor = usize::try_from(vars.work(SW_SYSMENUCUR)).unwrap_or(usize::MAX);
        for (item, grown) in self.grown.iter_mut().enumerate() {
            if item == cursor {
                if *grown < GROW {
                    *grown += 1;
                }
            } else if *grown != 0 {
                *grown -= 1;
            }
        }
        for (item, (&grown, p)) in self.grown.iter().zip(&LIT).enumerate() {
            if grown == 0 {
                continue;
            }
            let color = if greyed(vars, item) { GREY } else { 0xFF_FFFF };
            let inset = (GROW - grown) as f32;
            let [x, y, sx, sy, w, h] = p.map(f32::from);
            let dst = Rect::new(x + inset, y + inset, w - 2.0 * inset, h - 2.0 * inset);
            let src = Rect::new(sx, sy, w, h);
            // INVARIANT: grown <= 8.
            out.stretched(Surface::MENUCHIP, src, dst, color, (grown * 32) as Alpha);
        }
        for (x, y, size, item) in HITS {
            out.hit(0, item, Rect::new(x, y, size, size));
        }
    }

    /// A button is still growing or shrinking.
    pub fn is_animating(&self, vars: &impl ScriptVars) -> bool {
        let cursor = usize::try_from(vars.work(SW_SYSMENUCUR)).unwrap_or(usize::MAX);
        self.grown
            .iter()
            .enumerate()
            .any(|(item, &g)| if item == cursor { g < GROW } else { g != 0 })
    }
}

/// The monitor and the game's screen in it, zoomed out from showing the screen alone.
///
/// The game draws the three pictures into render target 9, then that target scaled onto
/// the screen; here each picture is scaled directly, which gives the same image without an
/// extra target.
fn draw_monitor(out: &mut DrawList, count: i32) {
    let u = 1.0 - (count as f32 * 0.015625).min(1.0);
    // The game's constants, float rounding included (0x54A6E4, 0x54A6E8, 0x54A6AC,
    // 0x54A6CC), truncated as its casts do.
    let y0 = (u * -340.0) as i32;
    let x0 = (u * -889.9999) as i32;
    let y1 = (u * 719.9999) as i32 + 1080 + y0;
    let x1 = (u * 1279.9998) as i32 + 1920 + x0;
    let sx = (x1 - x0) as f32 / 1920.0;
    let sy = (y1 - y0) as f32 / 1080.0;
    let place = |r: Rect| {
        Rect::new(
            x0 as f32 + r.x * sx,
            y0 as f32 + r.y * sy,
            r.w * sx,
            r.h * sy,
        )
    };
    out.stretched(Surface::MENUCHIP, MONITOR, place(MONITOR), 0xFF_FFFF, 256);
    out.stretched(
        Surface::SCENE,
        SCREEN,
        place(MONITOR_SCREEN),
        0xFF_FFFF,
        256,
    );
    let reflection = Rect::new(0.0, 0.0, 1920.0, 1080.0);
    out.stretched(
        Surface::MENUCHIP,
        REFLECTION,
        place(reflection),
        0xFF_FFFF,
        count * 3,
    );
}

/// A part of `menuchip` revealed through its mask and added to the screen, as the panel's
/// art is (range 16, blend mode 2 set at `Game.exe` 0x4572AF).
fn masked(out: &mut DrawList, src: Rect, mask_at: [f32; 2], dst: [f32; 2], level: i32) {
    out.push(DrawCmd::Masked {
        surface: Surface::MENUCHIP,
        src,
        mask: Surface::MENUCHIP,
        mask_at,
        dst,
        color: 0xFF_FFFF,
        level,
        range: 16,
        blend: Blend::Add,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;

    const ROOM: SaveState = SaveState {
        quick_saves_full: false,
    };

    fn open() -> (SystemMenu, Vars) {
        let mut vars = Vars::new();
        let mut menu = SystemMenu::default();
        menu.init(&mut vars, ROOM);
        vars.set_work(SW_SYSMENUSHOW, 256);
        vars.set_work(SW_SYSMENUCT, OPEN);
        vars.set_flag(SF_QUICKSAVE, true);
        (menu, vars)
    }

    fn press(menu: &mut SystemMenu, vars: &mut Vars, repeated: u32, pressed: u32) -> MenuInput {
        let mut input = MenuInput {
            pressed,
            repeated,
            ..MenuInput::default()
        };
        menu.update(vars, ROOM, &mut input, &[]);
        input
    }

    #[test]
    fn directions_follow_the_game_tables() {
        let (mut menu, mut vars) = open();
        press(&mut menu, &mut vars, DOWN, 0);
        assert_eq!(vars.work(SW_SYSMENUCUR), 2);
        press(&mut menu, &mut vars, LEFT, 0);
        assert_eq!(vars.work(SW_SYSMENUCUR), 3);
        press(&mut menu, &mut vars, DOWN, 0);
        assert_eq!(vars.work(SW_SYSMENUCUR), 9);
        press(&mut menu, &mut vars, RIGHT, 0);
        assert_eq!(vars.work(SW_SYSMENUCUR), 5);
    }

    #[test]
    fn refused_items_eat_the_accept() {
        let (mut menu, mut vars) = open();
        vars.set_flag(SF_NOQUICKLOAD, true);
        vars.set_work(SW_SYSMENUCUR, QUICK_LOAD as i32);
        assert_eq!(press(&mut menu, &mut vars, 0, ACCEPT).pressed, 0);
        vars.set_work(SW_SYSMENUCUR, QUICK_SAVE as i32);
        assert_eq!(
            press(&mut menu, &mut vars, 0, ACCEPT).pressed,
            0,
            "1282 refuses both"
        );
        vars.set_work(SW_SYSMENUCUR, 2);
        assert_eq!(press(&mut menu, &mut vars, 0, ACCEPT).pressed, ACCEPT);
    }

    #[test]
    fn a_tap_runs_the_tapped_item() {
        let (mut menu, mut vars) = open();
        let mut list = DrawList::with_capacity(64);
        menu.draw(&vars, &mut list);
        let mut tap = MenuInput {
            pointer: Some([62.0 + 40.0, 914.0 + 40.0]),
            click: true,
            ..MenuInput::default()
        };
        menu.update(&mut vars, ROOM, &mut tap, list.hits());
        assert_eq!(tap.pressed, ACCEPT);
        assert_eq!(vars.work(SW_SYSMENUCUR), 10, "quit the game");
    }

    #[test]
    fn the_button_under_the_cursor_grows_over_eight_frames() {
        let (mut menu, mut vars) = open();
        vars.set_work(SW_SYSMENUCUR, 5);
        let mut list = DrawList::with_capacity(64);
        for frame in 1..=GROW {
            assert!(menu.is_animating(&vars));
            list.clear();
            menu.draw(&vars, &mut list);
            assert_eq!(menu.grown[5], frame);
        }
        assert!(!menu.is_animating(&vars));
        let lit = list.cmds().iter().rev().find_map(|c| match *c {
            DrawCmd::Sprite { dst, alpha, .. } => Some((dst, alpha)),
            _ => None,
        });
        assert_eq!(lit, Some((Rect::new(156.0, 504.0, 144.0, 144.0), 256)));
    }

    #[test]
    fn the_monitor_starts_as_the_whole_screen() {
        let mut list = DrawList::with_capacity(4);
        draw_monitor(&mut list, 0);
        let scene = list.cmds().iter().find_map(|c| match *c {
            DrawCmd::Sprite {
                surface: Surface::SCENE,
                dst,
                ..
            } => Some(dst),
            _ => None,
        });
        let dst = scene.unwrap();
        // 534 * 3199 / 1920 = 889.7: the game's own rounding leaves under a pixel.
        assert!((dst.x).abs() < 1.0 && (dst.y).abs() < 1.0, "{dst:?}");
        assert!(
            (dst.w - 1920.0).abs() < 1.0 && (dst.h - 1080.0).abs() < 1.0,
            "{dst:?}"
        );
    }
}
