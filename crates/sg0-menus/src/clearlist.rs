//! The clear list, `ClistInit`, ported from `Game.exe` (handler 0x485B80, counts 0x451000,
//! draw 0x4504C0 on layer 7).
//!
//! Six tubes, one per route; a cleared route's tube lights up with its heroine and its title
//! fades in under it. Below: the play time, the TIPS read and the CG seen. The script counts
//! `$W[2147]` from 0 to 64 to open it and back to 0 to close it; the screen has no input of
//! its own (the script waits for cancel or a right click).

use crate::Language;
use crate::draw::{Alpha, Blend, DrawCmd, DrawList, Rect, Surface};
use crate::script::{SW_LAYERALPHA, SW_PLAYTIME, SW_SCREENCT, ScriptVars};
use crate::text::{self, Strings, TextRun};
use impacto_vm::Text;

const SHEET: Surface = Surface::CLEARLIST;
const SIZE: u32 = 26;
const MAX_WIDTH: u32 = 300;

/// Things done out of things there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: u32,
    pub total: u32,
}

/// A route of the list (`Game.exe` 0x5C8CD0): its lit tube, its title, the flag that says it
/// was cleared and the frames its tube waits before lighting.
struct Route {
    tube: [f32; 2],
    tube_x: f32,
    title_x: f32,
    title_w: f32,
    title_at: f32,
    flag: usize,
    delay: u32,
}

const fn route(tube: [f32; 2], tube_x: f32, title: [f32; 3], flag: usize, delay: u32) -> Route {
    Route {
        tube,
        tube_x,
        title_x: title[0],
        title_w: title[1],
        title_at: title[2],
        flag,
        delay,
    }
}

const ROUTES: [Route; 6] = [
    route([1926.0, 0.0], 72.0, [0.0, 300.0, 54.0], 803, 16),
    route([2220.0, 0.0], 366.0, [306.0, 312.0, 354.0], 802, 12),
    route([2514.0, 0.0], 660.0, [624.0, 276.0, 666.0], 801, 0),
    route([1926.0, 936.0], 966.0, [906.0, 282.0, 966.0], 806, 20),
    route([2220.0, 936.0], 1260.0, [1194.0, 282.0, 1266.0], 804, 4),
    route([2514.0, 936.0], 1554.0, [1482.0, 282.0, 1560.0], 805, 8),
];

/// Strings of text table 0 the list draws.
const PLAY_TIME: u16 = 7;
const MINUTES: u16 = 8;
const SECONDS: u16 = 9;
const HOURS: u16 = 10;
const POINT: u16 = 11;
const PERCENT: u16 = 12;
const OF: u16 = 13;
const TIPS: u16 = 17;
const CG: u16 = 18;

/// The clear list's state: what `ClistInit(0)` counted.
#[derive(Debug)]
pub struct ClearList {
    /// CG seen, in hundredths of a percent; 99999 when there are none (`Game.exe` 0x16D7870).
    cg_percent: u32,
    tips: Progress,
    language: Language,
}

impl ClearList {
    pub fn new(language: Language) -> Self {
        Self {
            cg_percent: 99999,
            tips: Progress { done: 0, total: 0 },
            language,
        }
    }

    /// `ClistInit(0)` and `ClistInit(3)` (`Game.exe` 0x451000).
    pub fn init(&mut self, cg: Progress, tips: Progress) {
        // The game keeps the low 32 bits of the product; 99999 when there is no CG.
        self.cg_percent = cg
            .done
            .wrapping_mul(10000)
            .checked_div(cg.total)
            .unwrap_or(99999);
        self.tips = tips;
    }

    /// `Game.exe` 0x4504C0.
    /// The script closes the list on cancel or a right click (`Unk0058(1, 2)`); for touch
    /// screens the footer's "back" hint is registered here, and the host turns a tap on it
    /// into the right click with [`crate::input::MenuInput::tap_footer_back`] before the
    /// script reads the frame.
    pub fn draw(&self, vars: &impl ScriptVars, strings: &impl Strings, out: &mut DrawList) {
        crate::input::footer_back(out, 1734.0);
        // The game reads the counter unsigned.
        let count = vars.work(SW_SCREENCT).max(0) as u32;
        let full = Rect::new(0.0, 0.0, 1920.0, 1080.0);
        out.push(DrawCmd::Masked {
            surface: SHEET,
            src: full,
            mask: SHEET,
            mask_at: [0.0, 1086.0],
            dst: [0.0, 0.0],
            color: 0xFF_FFFF,
            level: (count.min(24) * 0x110 / 24) as i32,
            range: 16,
            blend: Blend::Alpha,
        });
        if count <= 16 {
            return;
        }
        let t = count - 16;
        // The texts take the opacity of the last tube drawn, or `$W[2149]` when no route is
        // cleared; both are 256 once they show.
        let mut last = vars.work(SW_LAYERALPHA) as u32;
        for r in &ROUTES {
            if vars.flag(r.flag) && r.delay <= t {
                last = ((t - r.delay) * 256 / 12).min(256);
                let src = Rect::new(r.tube[0], r.tube[1], 294.0, 930.0);
                out.push(DrawCmd::Sprite {
                    surface: SHEET,
                    src,
                    dst: Rect::new(r.tube_x, 48.0, 294.0, 930.0),
                    color: 0xFF_FFFF,
                    alpha: last as Alpha,
                    blend: Blend::Add,
                });
            }
        }
        if t <= 32 {
            return;
        }
        let a = ((count - 48).wrapping_mul(last) >> 4) as Alpha;
        for r in &ROUTES {
            if vars.flag(r.flag) {
                let src = Rect::new(r.title_x, 2172.0, r.title_w, 258.0);
                out.sprite(SHEET, src, r.title_at, 606.0, a);
            }
        }
        let japanese = self.language == Language::Japanese;
        let icon = |sy| Rect::new(2814.0, sy, 84.0, 84.0);
        out.sprite(SHEET, icon(78.0), 102.0, 876.0, a);
        let third = if japanese {
            out.sprite(SHEET, icon(168.0), 846.0, 876.0, a);
            (1368.0, 876.0)
        } else {
            out.sprite(SHEET, icon(168.0), 102.0, 942.0, a);
            (738.0, 942.0)
        };
        out.sprite(SHEET, icon(258.0), third.0, third.1, a);
        out.sprite(SHEET, Rect::new(2814.0, 0.0, 204.0, 72.0), 1686.0, 972.0, a);
        self.draw_texts(vars, strings, a, out);
    }

    fn draw_texts(
        &self,
        vars: &impl ScriptVars,
        strings: &impl Strings,
        a: Alpha,
        out: &mut DrawList,
    ) {
        let label = |n| strings.table(0, n);
        let width_of = |n| {
            label(n)
                .and_then(|s| text::text_of(strings, s))
                .map_or(0, |t| text::width(t, SIZE) as i32)
        };
        let run = |x, y, color| TextRun {
            font: crate::text::Font::Main,
            x,
            y,
            max_width: MAX_WIDTH,
            color,
            size: SIZE,
            alpha: a,
        };
        let put = |out: &mut DrawList, n, x, y| {
            if let Some(s) = label(n) {
                text::draw(out, strings, s, run(x, y, 0xFF_FFFF));
            }
        };
        let number = |out: &mut DrawList, n: u32, digits, zeros, right: i32, y| {
            let mut buf = [0; 21];
            let t: Text = text::number_text(i64::from(n), digits, zeros, &mut buf);
            let x = right - text::width(t, SIZE) as i32;
            text::draw_text(out, t, run(x, y, 0xFF_FFFF));
        };
        if let Some(s) = label(PLAY_TIME) {
            text::draw(out, strings, s, run(123, 599, 0));
            text::draw(out, strings, s, run(125, 601, 0));
            text::draw(out, strings, s, run(124, 600, 0xFF_FFFF));
        }
        // Play time, right-aligned on x 552: hours (unpadded), minutes, seconds.
        let seconds = vars.work(SW_PLAYTIME) as u32;
        let (h, m, s) = (seconds / 3600, seconds % 3600 / 60, seconds % 60);
        let w_seconds = width_of(SECONDS);
        let x = 552 - w_seconds;
        put(out, SECONDS, x, 600);
        number(out, s, 2, false, x - 2, 600);
        if m != 0 || h != 0 {
            let x = 504 - w_seconds - width_of(MINUTES);
            put(out, MINUTES, x, 600);
            number(out, m, 2, false, x - 2, 600);
            if h != 0 {
                let x = x - 48 - width_of(HOURS);
                put(out, HOURS, x, 600);
                number(out, h, 0, false, x - 2, 600);
            }
        }
        // TIPS read "done / total", then the CG seen as a percentage with two decimals.
        let (y, tips_x, tips_right, cg_x, cg_right) = if self.language == Language::Japanese {
            (600, 620, 894, 968, 1224)
        } else {
            (644, 124, 458, 546, 980)
        };
        put(out, TIPS, tips_x, y);
        let mut buf = [0; 21];
        let total = text::number_text(i64::from(self.tips.total), 3, false, &mut buf);
        let x = tips_right - text::width(total, SIZE) as i32;
        text::draw_text(out, total, run(x, y, 0xFF_FFFF));
        let x = x - width_of(OF);
        put(out, OF, x, y);
        number(out, self.tips.done, 3, false, x - 2, y);
        put(out, CG, cg_x, y);
        let w_percent = width_of(PERCENT);
        let x = cg_right - w_percent;
        put(out, PERCENT, x, y);
        number(out, self.cg_percent % 100, 2, true, x - 2, y);
        put(out, POINT, cg_right - 46 - w_percent, y);
        number(out, self.cg_percent / 100, 0, false, x - 3 - 46, y);
    }

    /// The fades follow `$W[2147]`, which the script counts.
    pub fn is_animating(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;
    use crate::text::testing::Glyphs;

    fn tubes(list: &DrawList) -> Vec<(f32, Alpha)> {
        list.cmds()
            .iter()
            .filter_map(|c| match c {
                DrawCmd::Sprite {
                    dst,
                    alpha,
                    blend: Blend::Add,
                    ..
                } => Some((dst.x, *alpha)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn cleared_routes_light_up_after_their_delay() {
        let strings = Glyphs::of(&[]);
        let list_of = |count| {
            let mut vars = Vars::new();
            vars.set_flag(801, true);
            vars.set_flag(803, true);
            vars.set_work(SW_SCREENCT, count);
            let mut list = DrawList::with_capacity(64);
            ClearList::new(Language::English).draw(&vars, &strings, &mut list);
            tubes(&list)
        };
        assert_eq!(list_of(16), []);
        // Route 803 waits 16 frames, route 801 none.
        assert_eq!(list_of(22), [(660.0, 128)]);
        assert_eq!(list_of(38), [(72.0, 128), (660.0, 256)]);
    }

    #[test]
    fn cg_percentage_keeps_two_decimals() {
        let mut list = ClearList::new(Language::English);
        list.init(
            Progress { done: 1, total: 3 },
            Progress { done: 0, total: 0 },
        );
        assert_eq!(list.cg_percent, 3333);
        list.init(
            Progress { done: 0, total: 0 },
            Progress { done: 0, total: 0 },
        );
        assert_eq!(list.cg_percent, 99999);
    }
}
