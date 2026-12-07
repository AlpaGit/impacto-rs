//! The movie library tab (`Game.exe` init 0x42CDA0, update 0x42CE10, draw 0x42C830).
//!
//! Five movies: the opening and the ending are always there, the other three once their
//! route's flag is set. Picking one hands its number to the script (`$W[2301]`), which plays
//! it; the music stops meanwhile and resumes after.

use super::{EXMENU, GREY, GUIDE_Y, SCROLL_TOP_DRAW, THUMB_SRC, WHITE, row_number};
use crate::draw::{Alpha, DrawList, HitRect, Rect};
use crate::input::{ACCEPT, DOWN, MenuInput, UP};
use crate::script::ScriptVars;
use crate::text::{self, Strings, TextRun};

/// The movie the script plays, 255 for none.
const SW_MOVIE: usize = 2301;
const NO_MOVIE: i32 = 0xFF;
const COUNT: usize = 5;
const ROWS: usize = 5;
/// Movie numbers (`Game.exe` 0x5C6260) and their thumbnails' cells (0x5C6274).
const IDS: [i32; COUNT] = [16, 1, 2, 0, 31];
const THUMBS: [u32; COUNT] = [0, 2, 3, 1, 4];
/// The flags that unlock movies 1 to 3 (`Game.exe` 0x42CDA0); 0 and 4 are always there.
const FLAGS: [usize; 3] = [902, 903, 901];

/// The movie library's state; the cursor lasts between openings.
///
/// The game scrolls this list as the others (`Game.exe` 0xDE5E9C), but five movies fill its
/// five rows: the scroll stays 0 and is left out here. Holding the pointer on the scroll
/// bar still keeps the rows from answering, as in the game.
#[derive(Debug, Default)]
pub struct Movies {
    available: [bool; COUNT],
    cursor: usize,
    dragging: bool,
}

impl Movies {
    /// `Game.exe` 0x42CDA0.
    pub(super) fn init(&mut self, vars: &mut impl ScriptVars) {
        self.available = [
            true,
            vars.flag(FLAGS[0]),
            vars.flag(FLAGS[1]),
            vars.flag(FLAGS[2]),
            true,
        ];
        self.dragging = false;
        vars.set_work(SW_MOVIE, NO_MOVIE);
    }

    /// `Game.exe` 0x42CE10. Returns whether a movie was picked: the music stops.
    pub(super) fn update(
        &mut self,
        vars: &mut impl ScriptVars,
        input: &MenuInput,
        hits: &[HitRect],
    ) -> bool {
        // INVARIANT: ROWS is 5.
        let row = || (0..ROWS).find(|&r| input.over(hits, 3, r as u16));
        let mut accept = false;
        if input.pointer_held && (self.dragging || input.over(hits, 2, 2)) {
            self.dragging = true;
        } else {
            if !input.pointer_held {
                self.dragging = false;
            }
            if input.click {
                if let Some(r) = row() {
                    self.cursor = r;
                    accept = true;
                }
            } else if input.wheel == 0
                && let Some(r) = row()
            {
                self.cursor = r;
            }
        }
        if !accept {
            if input.pressed & ACCEPT != 0 {
                accept = true;
            } else if input.pressed & crate::input::CANCEL == 0 {
                if input.fast & UP != 0 && self.cursor != 0 {
                    self.cursor -= 1;
                }
                if input.fast & DOWN != 0 && self.cursor < COUNT - 1 {
                    self.cursor += 1;
                }
            }
        }
        let i = self.cursor;
        if accept && self.available[i] {
            vars.set_work(SW_MOVIE, IDS[i]);
            return true;
        }
        false
    }

    /// `Game.exe` 0x42C830: the list at opacity `a`.
    pub(super) fn draw(
        &self,
        a: Alpha,
        vars: &impl ScriptVars,
        strings: &impl Strings,
        out: &mut DrawList,
    ) {
        out.sprite(
            EXMENU,
            Rect::new(1722.0, 2652.0, 1350.0, 420.0),
            474.0,
            180.0,
            a,
        );
        out.sprite(
            EXMENU,
            Rect::new(0.0, 2712.0, 1350.0, 42.0),
            474.0,
            600.0,
            a,
        );
        let rows = |h| Rect::new(0.0, 2766.0, 1350.0, h);
        out.sprite(EXMENU, rows(120.0), 474.0, 642.0, a);
        out.sprite(EXMENU, rows(120.0), 474.0, 762.0, a);
        out.sprite(EXMENU, rows(68.0), 474.0, 882.0, a);
        let bar = Rect::new(0.0, 2646.0, 1350.0, 60.0);
        out.sprite(EXMENU, bar, 474.0, (self.cursor * 60 + 642) as f32, a);
        // Five movies fit: the scroll bar shows dimmed.
        out.sprite(EXMENU, THUMB_SRC, 1818.0, SCROLL_TOP_DRAW, a >> 1);
        let idle = vars.work(SW_MOVIE) == NO_MOVIE;
        if idle {
            out.hit(2, 2, Rect::new(1818.0, SCROLL_TOP_DRAW, 42.0, 78.0));
        }
        let i = self.cursor;
        if self.available[i] {
            let t = THUMBS[i];
            let (col, row) = (t % 2, t / 2);
            let src = Rect::new(
                (col * 486 + 1926) as f32,
                (row * 276 + 1800) as f32,
                480.0,
                270.0,
            );
            out.sprite(EXMENU, src, 908.0, 234.0, a);
        }
        for i in 0..COUNT {
            let y = (436 + 40 * i) as i32;
            let color = if i == self.cursor { WHITE } else { GREY };
            let mut buf = [0; 20];
            text::draw_ascii(out, row_number(i + 1, &mut buf), [356, y], 24, color, a);
            let run = |x, max_width| TextRun {
                font: crate::text::Font::Main,
                x,
                y,
                max_width,
                color,
                size: 24,
                alpha: a,
            };
            if !self.available[i] {
                if let Some(s) = strings.table(4, 3) {
                    text::draw(out, strings, s, run(400, 468));
                }
                continue;
            }
            // INVARIANT: i < 5.
            let n = i as u16 * 2;
            if let Some(s) = strings.table(5, n) {
                text::draw(out, strings, s, run(400, 306));
            }
            if let Some(s) = strings.table(5, n + 1) {
                text::draw(out, strings, s, run(724, 480));
            }
        }
        out.sprite(
            EXMENU,
            Rect::new(0.0, 2406.0, 1920.0, 78.0),
            0.0,
            GUIDE_Y,
            a,
        );
        if idle {
            out.hit(2, 0, Rect::new(474.0, 180.0, 1386.0, 768.0));
            out.hit(2, 1, Rect::new(1824.0, 180.0, 36.0, 768.0));
            for k in 0..ROWS {
                // INVARIANT: ROWS is 5.
                out.hit(
                    3,
                    k as u16,
                    Rect::new(480.0, (642 + 60 * k) as f32, 1338.0, 60.0),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::testing::Vars;

    #[test]
    fn locked_movies_cannot_be_picked() {
        let mut vars = Vars::new();
        vars.set_flag(903, true);
        let mut movies = Movies::default();
        movies.init(&mut vars);
        let accept = MenuInput {
            pressed: ACCEPT,
            ..MenuInput::default()
        };
        movies.cursor = 1;
        assert!(!movies.update(&mut vars, &accept, &[]));
        assert_eq!(vars.work(SW_MOVIE), NO_MOVIE);
        movies.cursor = 2;
        assert!(movies.update(&mut vars, &accept, &[]));
        assert_eq!(vars.work(SW_MOVIE), 2);
    }
}
