//! The phone's options (`Game.exe` mode 3: update 0x4724C0, draw 0x46E7E0), its wallpaper
//! carousel (mode 4: 0x4728E0, 0x46F170; mode 22 confirms a new one) and its ringtones (mode
//! 5: 0x471970, 0x46CD80), which ring as the cursor moves.
//!
//! Three more screens only the script can open, as no code of `Game.exe` sets their mode:
//! the message tone (mode 6: 0x471C50, 0x46D210) and the stamp set (mode 21: 0x4727C0,
//! 0x46ED70). The options' third row (0x4724C0 toggles `$W[2016]` on it) is never reached
//! either: the routine fixes the row count at two.

use super::{LAYER_ROWS, PHONE_B, PhoneScreen, close_keys, label, phone_text, sw};
use crate::draw::{Alpha, DrawCmd, DrawList, HitRect, Rect, Surface};
use crate::input::{ACCEPT, CANCEL, MenuInput};
use crate::script::ScriptVars;
use crate::text::Strings;
use impacto_vm::pad;
use impacto_vm::phone::PhoneTables;

/// The ringtone chosen (its place in the table) and its sound; the message tone's.
const SW_RINGTONE: usize = 2013;
const SW_RING_SOUND: usize = 2011;
const SW_MESSAGE_TONE: usize = 2014;
const SW_MESSAGE_SOUND: usize = 2012;
/// RINE's stamp set, 0 or 1.
const SW_STAMPS: usize = 2017;
/// A ringtone rings in the picker.
const SF_RINGING: usize = 2630;
/// Frames of the carousel's slide.
const SLIDE: i32 = 15;
const ROWS: usize = 2;

/// The phone's ringing channel (`Game.exe` channel `[0xDDE0F0]`, the secondary BGM channel,
/// playing from `bgm.mpk`; while flag 2630 is set, `0x487A50` ducks the active BGM channel
/// `[0xDDE0EC]` to 40%).
pub trait PhoneSound {
    /// Rings track `id` of `bgm.mpk` (from the ringtone table), looping.
    fn ring(&mut self, id: u16);
    fn stop_ring(&mut self);
}

/// The settings screens' state (`Game.exe` 0x197BF98, 0x197B9C8 to 0x197BAC8, 0x197B674
/// to 0x197B6F0).
#[derive(Debug, Default)]
pub(super) struct Settings {
    row: usize,
    /// Wallpapers that can be picked, the one shown, the one sliding in and the slide.
    walls: Vec<u16>,
    wall: usize,
    next_wall: usize,
    slide: i32,
    /// The slide goes to the next (true) or the previous one.
    forward: bool,
    /// Ringtones that can be picked and the one under the cursor.
    rings: Vec<u16>,
    ring: usize,
    /// The stamp set under the cursor (`Game.exe` 0x197BF8C).
    stamps: i32,
}

/// `Game.exe` 0x4724C0.
pub(super) fn update(
    screen: &mut PhoneScreen,
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    sound: &mut impl PhoneSound,
    input: &mut MenuInput,
    hits: &[HitRect],
) {
    let s = &mut screen.settings;
    // INVARIANT: two rows.
    let hovered = (0..ROWS).find(|&r| input.over(hits, LAYER_ROWS, r as u16));
    if let Some(r) = hovered {
        s.row = r;
    }
    if close_keys(vars, input) {
        return;
    }
    if input.pressed & CANCEL != 0 || input.right_click {
        vars.set_work(sw::MODE, 1);
        return;
    }
    if input.click {
        let Some(r) = hovered else { return };
        s.row = r;
    } else if input.pressed & ACCEPT == 0 {
        if input.repeated & pad::UP != 0 {
            s.row = if s.row != 0 { s.row - 1 } else { ROWS - 1 };
        }
        if input.repeated & pad::DOWN != 0 {
            s.row = if s.row < ROWS - 1 { s.row + 1 } else { 0 };
        }
        return;
    }
    match s.row {
        0 => {
            vars.set_work(sw::MODE, 4);
            s.slide = 0;
            s.walls.clear();
            let current = vars.work(sw::WALLPAPER);
            for (i, w) in tables.table5.iter().enumerate() {
                if w[1] == 0 || vars.flag(usize::from(w[1])) {
                    if current == i as i32 {
                        s.wall = s.walls.len();
                        s.next_wall = s.wall;
                    }
                    // INVARIANT: the table holds a few dozen wallpapers.
                    s.walls.push(i as u16);
                }
            }
        }
        _ => {
            vars.set_work(sw::MODE, 5);
            s.rings.clear();
            s.ring = 0;
            let current = vars.work(SW_RINGTONE);
            for (i, r) in tables.folders.iter().enumerate() {
                if r[3] == 0 || vars.flag(usize::from(r[3])) {
                    if current == i as i32 {
                        s.ring = s.rings.len();
                        sound.ring(r[0]);
                    }
                    // INVARIANT: a dozen ringtones.
                    s.rings.push(i as u16);
                }
            }
            vars.set_flag(SF_RINGING, true);
        }
    }
}

/// `Game.exe` 0x4728E0: the carousel turns with left and right or the wheel; accept takes
/// the wallpaper and its icon layout.
pub(super) fn update_wallpaper(
    screen: &mut PhoneScreen,
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    input: &mut MenuInput,
) {
    let s = &mut screen.settings;
    if close_keys(vars, input) {
        return;
    }
    if input.pressed & CANCEL != 0 || input.right_click {
        vars.set_work(sw::MODE, 3);
        return;
    }
    if s.slide != 0 {
        s.slide -= 1;
        if s.slide == 0 {
            s.wall = s.next_wall;
        }
        return;
    }
    let n = s.walls.len();
    if n == 0 {
        return;
    }
    if !input.click && input.pressed & ACCEPT == 0 {
        if input.repeated & pad::LEFT != 0 || input.wheel > 0 {
            s.forward = false;
            s.slide = SLIDE;
            s.next_wall = if s.wall == 0 { n - 1 } else { s.wall - 1 };
        } else if input.repeated & pad::RIGHT != 0 || input.wheel < 0 {
            s.forward = true;
            s.slide = SLIDE;
            s.next_wall = if s.wall < n - 1 { s.wall + 1 } else { 0 };
        }
        return;
    }
    let chosen = s.walls[s.wall];
    let changed = vars.work(sw::WALLPAPER) != i32::from(chosen);
    vars.set_work(sw::MODE, if changed { 22 } else { 3 });
    vars.set_work(sw::WALLPAPER, i32::from(chosen));
    if let Some(w) = tables.table5.get(usize::from(chosen)) {
        vars.set_work(sw::ICONS, i32::from(w[2]));
    }
}

/// `Game.exe` 0x472AB0: the new wallpaper's message; any key goes back.
pub(super) fn update_confirm(vars: &mut impl ScriptVars, input: &mut MenuInput) {
    if close_keys(vars, input) {
        return;
    }
    if input.pressed & (CANCEL | ACCEPT) != 0 || input.click || input.right_click {
        vars.set_work(sw::MODE, 3);
    }
}

/// The message tone's picker (mode 6) rather than the ringtone's.
fn message_tone(vars: &impl ScriptVars) -> bool {
    vars.work(sw::MODE) == 6
}

/// `Game.exe` 0x471970 (mode 5) and 0x471C50 (mode 6): the cursor rings each tone; accept
/// keeps it. The message tone's list is the one the ringtone's entry built; its picker
/// also takes the wheel.
pub(super) fn update_ringtone(
    screen: &mut PhoneScreen,
    vars: &mut impl ScriptVars,
    tables: &PhoneTables,
    sound: &mut impl PhoneSound,
    input: &mut MenuInput,
    hits: &[HitRect],
) {
    let s = &mut screen.settings;
    let n = s.rings.len();
    let ring = |sound: &mut _, s: &Settings| {
        if let Some(r) = s
            .rings
            .get(s.ring)
            .and_then(|&i| tables.folders.get(usize::from(i)))
        {
            PhoneSound::ring(sound, r[0]);
        }
    };
    // INVARIANT: a dozen ringtones.
    let hovered = (0..n).find(|&r| input.over(hits, LAYER_ROWS, r as u16));
    if let Some(r) = hovered
        && s.ring != r
    {
        s.ring = r;
        ring(sound, s);
    }
    if close_keys(vars, input) {
        sound.stop_ring();
        vars.set_flag(SF_RINGING, false);
        return;
    }
    if input.pressed & CANCEL != 0 || input.right_click {
        sound.stop_ring();
        vars.set_flag(SF_RINGING, false);
        vars.set_work(sw::MODE, 3);
        return;
    }
    if n == 0 {
        return;
    }
    let message = message_tone(vars);
    // A click keeps a ringtone in both pickers, as 0x471C50 writes the ringtone's
    // variables there; only accept sets the message tone.
    let (tone, sound_var, column) = if message && !input.click {
        (SW_MESSAGE_TONE, SW_MESSAGE_SOUND, 1)
    } else {
        (SW_RINGTONE, SW_RING_SOUND, 0)
    };
    if input.click {
        let Some(r) = hovered else { return };
        s.ring = r;
    } else if input.pressed & ACCEPT == 0 {
        let wheel = if message { input.wheel } else { 0 };
        if input.repeated & pad::UP != 0 || wheel > 0 {
            s.ring = if s.ring != 0 { s.ring - 1 } else { n - 1 };
            ring(sound, s);
        }
        if input.repeated & pad::DOWN != 0 || wheel < 0 {
            s.ring = if s.ring < n - 1 { s.ring + 1 } else { 0 };
            ring(sound, s);
        }
        return;
    }
    let Some(&chosen) = s.rings.get(s.ring) else {
        return;
    };
    vars.set_work(tone, i32::from(chosen));
    if let Some(r) = tables.folders.get(usize::from(chosen)) {
        vars.set_work(sound_var, i32::from(r[column]));
    }
}

/// `Game.exe` 0x4727C0: up and down swap the two stamp sets; accept keeps the one chosen.
pub(super) fn update_stamps(
    screen: &mut PhoneScreen,
    vars: &mut impl ScriptVars,
    input: &mut MenuInput,
) {
    let s = &mut screen.settings;
    if close_keys(vars, input) {
        return;
    }
    if input.pressed & CANCEL == 0 && !input.right_click {
        if input.pressed & ACCEPT == 0 && !input.click {
            if input.repeated & pad::UP != 0 || input.wheel > 0 {
                s.stamps = if s.stamps != 0 { s.stamps - 1 } else { 1 };
            }
            if input.repeated & pad::DOWN != 0 || input.wheel < 0 {
                s.stamps = i32::from(s.stamps == 0);
            }
            return;
        }
        vars.set_work(SW_STAMPS, s.stamps);
    }
    vars.set_work(sw::MODE, 3);
}

/// The list screens' background and title bar.
fn back(
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    super::draw_wallpaper(vars, tables, [x, y], a, out);
    let left = x + 1386.0;
    let src = Rect::new(1932.0, 60.0, 450.0, 24.0);
    out.stretched(
        PHONE_B,
        src,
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
}

/// `Game.exe` 0x46E7E0.
pub(super) fn draw(
    screen: &PhoneScreen,
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let s = &screen.settings;
    let left = x + 1386.0;
    back(vars, tables, [x, y], a, out);
    let bar = y + 108.0 + 72.0 * s.row as f32;
    out.sprite(PHONE_B, Rect::new(1932.0, 102.0, 450.0, 78.0), left, bar, a);
    let icon = |sx: f32| Rect::new(sx, 186.0, 48.0, 54.0);
    let separator = Rect::new(1932.0, 90.0, 450.0, 6.0);
    let lit = |row: usize, on: f32, off: f32| if s.row == row { on } else { off };
    out.sprite(
        PHONE_B,
        icon(lit(0, 2094.0, 1932.0)),
        x + 1404.0,
        y + 120.0,
        a,
    );
    out.hit(LAYER_ROWS, 0, Rect::new(left, y + 108.0, 450.0, 72.0));
    out.sprite(PHONE_B, separator, left, y + 180.0, a);
    out.sprite(
        PHONE_B,
        icon(lit(1, 2148.0, 1986.0)),
        x + 1404.0,
        y + 192.0,
        a,
    );
    out.hit(LAYER_ROWS, 1, Rect::new(left, y + 180.0, 450.0, 72.0));
    out.sprite(PHONE_B, separator, left, y + 252.0, a);
    let (lx, ly) = (left as i32, y as i32);
    label(
        out,
        strings,
        phone_text(tables, 0),
        ((lx * 2 + 96) / 3, (ly * 2 + 144) / 3),
        0x34_3434,
        20,
        a,
    );
    let text_x = (lx * 2 + 156) / 3;
    label(
        out,
        strings,
        phone_text(tables, 1),
        (text_x, (ly * 2 + 264) / 3),
        0xFF_FFFF,
        20,
        a,
    );
    label(
        out,
        strings,
        phone_text(tables, 2),
        (text_x, (ly * 2 + 392) / 3),
        0xFF_FFFF,
        20,
        a,
    );
    // The ringtone chosen, small under its row.
    if let Some(r) = usize::try_from(vars.work(SW_RINGTONE))
        .ok()
        .and_then(|i| tables.folders.get(i))
    {
        label(
            out,
            strings,
            phone_text(tables, r[2]),
            ((lx * 2 + 180) / 3, (ly * 2 + 456) / 3),
            0xFF_FFFF,
            12,
            a,
        );
    }
}

/// `Game.exe` 0x46F170: the wallpaper shown, the next one fading over it during a slide,
/// and a carousel of seven thumbnails under it, drawn in render target 6.
pub(super) fn draw_wallpaper(
    screen: &PhoneScreen,
    tables: &PhoneTables,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let s = &screen.settings;
    out.push(DrawCmd::BeginTarget {
        target: Surface::TARGET6,
        clear: [0, 0, 0, 0],
    });
    let cell = |i: usize| {
        s.walls
            .get(i)
            .and_then(|&w| tables.table5.get(usize::from(w)))
            .map(|w| i32::from(w[0]))
    };
    let preview = |c: i32| {
        Rect::new(
            ((c % 6) * 456 + 6) as f32,
            ((c / 6) * 726 + 18) as f32,
            450.0,
            696.0,
        )
    };
    let shown_alpha = if s.slide == 0 {
        a
    } else {
        if let Some(c) = cell(s.next_wall) {
            out.sprite(Surface::PWCG, preview(c), 734.0, 180.0, a);
        }
        (a * s.slide) >> 4
    };
    if let Some(c) = cell(s.wall) {
        out.sprite(Surface::PWCG, preview(c), 734.0, 180.0, shown_alpha);
    }
    let n = s.walls.len();
    if n != 0 {
        let base = if s.wall == s.next_wall {
            -32
        } else if s.forward {
            s.slide - 48
        } else {
            -16 - s.slide
        };
        let mut i = (s.wall + n * 2 - 2) % n;
        for k in 0..7 {
            let l = base + 16 * k;
            let alpha = a - (l * 256 / 40).abs();
            let lx = l as f32 * 102.0 * 0.0625 + 180.0 + 735.0;
            let ly = 576.0 + l.abs() as f32 * 12.0 * 0.0625 + 144.0;
            if alpha > 0
                && let Some(c) = cell(i)
            {
                out.push(DrawCmd::Fill {
                    dst: Rect::new(lx - 1.0, ly - 1.0, 92.0, 146.0),
                    color: 0,
                    alpha,
                });
                let src = Rect::new(
                    ((c % 6) * 456 + 6) as f32,
                    ((c / 6) * 726 + 6) as f32,
                    456.0,
                    726.0,
                );
                out.stretched(
                    Surface::PWCG,
                    src,
                    Rect::new(lx, ly, 90.0, 144.0),
                    0xFF_FFFF,
                    alpha,
                );
            }
            i = (i + 1) % n;
        }
    }
    out.push(DrawCmd::EndTarget);
    let src = Rect::new(734.0, 144.0, 450.0, 792.0);
    out.sprite(Surface::TARGET6, src, x + 1386.0, y + 24.0, a);
}

/// `Game.exe` 0x46CD80 (mode 5) and 0x46D210 (mode 6), which differ in their title and
/// the tone they mark.
pub(super) fn draw_ringtone(
    screen: &PhoneScreen,
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    let s = &screen.settings;
    let left = x + 1386.0;
    back(vars, tables, [x, y], a, out);
    let bar = y + 108.0 + 60.0 * s.ring as f32;
    out.sprite(PHONE_B, Rect::new(1932.0, 102.0, 450.0, 30.0), left, bar, a);
    out.sprite(
        PHONE_B,
        Rect::new(1932.0, 144.0, 450.0, 36.0),
        left,
        bar + 30.0,
        a,
    );
    let (title, current) = if message_tone(vars) {
        (4, vars.work(SW_MESSAGE_TONE))
    } else {
        (2, vars.work(SW_RINGTONE))
    };
    for (k, &r) in s.rings.iter().enumerate() {
        let top = y + 120.0 + 60.0 * k as f32;
        out.sprite(
            PHONE_B,
            Rect::new(1932.0, 90.0, 450.0, 6.0),
            left,
            top + 48.0,
            a,
        );
        let sx = if current == i32::from(r) {
            2304.0
        } else {
            2256.0
        };
        out.sprite(
            PHONE_B,
            Rect::new(sx, 186.0, 42.0, 42.0),
            x + 1416.0,
            top,
            a,
        );
        // INVARIANT: a dozen ringtones.
        out.hit(
            LAYER_ROWS,
            k as u16,
            Rect::new(left, top - 12.0, 450.0, 60.0),
        );
    }
    let (lx, ly) = (left as i32, y as i32);
    label(
        out,
        strings,
        phone_text(tables, title),
        ((lx * 2 + 96) / 3, (ly * 2 + 144) / 3),
        0x34_3434,
        20,
        a,
    );
    for (k, &r) in s.rings.iter().enumerate() {
        if let Some(rec) = tables.folders.get(usize::from(r)) {
            let at = ((lx * 2 + 156) / 3, (ly * 2 + 252 + 120 * k as i32) / 3);
            label(
                out,
                strings,
                phone_text(tables, rec[2]),
                at,
                0xFF_FFFF,
                20,
                a,
            );
        }
    }
}

/// The ten stamps shown for each set (`Game.exe` 0x5CB640), cells of `phone_rine` three a
/// row.
const STAMPS_SHOWN: [i32; 10] = [0, 1, 19, 3, 6, 12, 11, 10, 17, 15];

/// `Game.exe` 0x46ED70: the two stamp sets, ten stamps each in two rows of five, the one
/// under the cursor framed in blue. The second set's sources start at x 690 of
/// `phone_rine`, which is 704 wide: they fall off the sheet, so what shows there is up to
/// the sampler (unknown in `Game.exe`); the screen is never reached without the script.
pub(super) fn draw_stamps(
    screen: &PhoneScreen,
    vars: &impl ScriptVars,
    tables: &PhoneTables,
    strings: &impl Strings,
    [x, y]: [f32; 2],
    a: Alpha,
    out: &mut DrawList,
) {
    back(vars, tables, [x, y], a, out);
    let set = screen.settings.stamps as f32;
    out.push(DrawCmd::Fill {
        dst: Rect::new(x + 1401.0, y + 123.0 + 144.0 * set, 420.0, 144.0),
        color: 0x22_76E0,
        alpha: a,
    });
    for top in [126.0, 270.0] {
        out.push(DrawCmd::Fill {
            dst: Rect::new(x + 1404.0, y + top, 414.0, 138.0),
            color: 0xFF_FFFF,
            alpha: a,
        });
    }
    for (k, &t) in STAMPS_SHOWN.iter().enumerate() {
        let (col, row) = ((k % 5) as f32, (k / 5) as f32);
        let (sx, sy) = (((t % 3) * 198) as f32, ((t / 3) * 174) as f32);
        let dx = x + 1404.0 + 84.0 * col;
        let dy = y + 126.0 + 72.0 * row;
        for (base, top) in [(96.0, dy), (690.0, dy + 144.0)] {
            out.stretched(
                Surface::PHONE_RINE,
                Rect::new(sx + base, sy, 192.0, 168.0),
                Rect::new(dx, top, 78.0, 66.0),
                0xFF_FFFF,
                a,
            );
        }
    }
    let (lx, ly) = ((x + 1386.0) as i32, y as i32);
    let title = phone_text(tables, 0xE);
    label(
        out,
        strings,
        title,
        ((lx * 2 + 96) / 3, (ly * 2 + 144) / 3),
        0x34_3434,
        20,
        a,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Language;
    use crate::script::testing::Vars;

    fn key(pressed: u32, repeated: u32) -> MenuInput {
        MenuInput {
            pressed,
            repeated,
            ..MenuInput::default()
        }
    }

    #[test]
    fn the_message_tone_takes_accept_but_a_click_sets_the_ringtone() {
        let tables = PhoneTables {
            // Ring sound, message sound, name, unlocking flag.
            folders: vec![[10, 20, 0, 0], [11, 21, 0, 0]],
            ..PhoneTables::default()
        };
        let mut screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();
        vars.set_work(sw::MODE, 3);
        let ring = |vars: &mut Vars, screen: &mut PhoneScreen, input: MenuInput| {
            let mut input = input;
            update_ringtone(screen, vars, &tables, &mut Silent, &mut input, &[]);
        };
        let mut row = key(0, pad::DOWN);
        update(&mut screen, &mut vars, &tables, &mut Silent, &mut row, &[]);
        update(
            &mut screen,
            &mut vars,
            &tables,
            &mut Silent,
            &mut key(ACCEPT, 0),
            &[],
        );
        vars.set_work(sw::MODE, 6);
        ring(&mut vars, &mut screen, key(0, pad::DOWN));
        ring(&mut vars, &mut screen, key(ACCEPT, 0));
        assert_eq!(vars.work(SW_MESSAGE_TONE), 1);
        assert_eq!(vars.work(SW_MESSAGE_SOUND), 21);
        assert_eq!(vars.work(SW_RINGTONE), 0);
        let row = HitRect {
            layer: LAYER_ROWS,
            index: 1,
            rect: Rect::new(0.0, 0.0, 10.0, 10.0),
        };
        let mut click = MenuInput {
            click: true,
            pointer: Some([5.0, 5.0]),
            ..MenuInput::default()
        };
        update_ringtone(
            &mut screen,
            &mut vars,
            &tables,
            &mut Silent,
            &mut click,
            &[row],
        );
        assert_eq!(vars.work(SW_RINGTONE), 1);
        assert_eq!(vars.work(SW_RING_SOUND), 11);
    }

    #[test]
    fn the_carousel_skips_locked_wallpapers_and_takes_the_layout() {
        let tables = PhoneTables {
            // Cell, unlocking flag, icon layout.
            table5: vec![[0, 0, 0], [1, 900, 1], [2, 0, 2]],
            ..PhoneTables::default()
        };
        let mut screen = PhoneScreen::new(Language::English);
        let mut vars = Vars::new();
        vars.set_work(sw::MODE, 3);
        update(
            &mut screen,
            &mut vars,
            &tables,
            &mut Silent,
            &mut key(ACCEPT, 0),
            &[],
        );
        assert_eq!(vars.work(sw::MODE), 4);
        update_wallpaper(&mut screen, &mut vars, &tables, &mut key(0, pad::RIGHT));
        for _ in 0..SLIDE {
            update_wallpaper(&mut screen, &mut vars, &tables, &mut MenuInput::default());
        }
        update_wallpaper(&mut screen, &mut vars, &tables, &mut key(ACCEPT, 0));
        assert_eq!(vars.work(sw::WALLPAPER), 2, "wallpaper 1 is locked");
        assert_eq!(vars.work(sw::ICONS), 2);
        assert_eq!(vars.work(sw::MODE), 22, "a new wallpaper is confirmed");
    }

    struct Silent;

    impl PhoneSound for Silent {
        fn ring(&mut self, _: u16) {}
        fn stop_ring(&mut self) {}
    }
}
