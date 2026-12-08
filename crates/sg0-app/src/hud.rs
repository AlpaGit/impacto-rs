//! The indicators over the story, draw type 6 (`Game.exe` 0x48ADB0): the turning AUTO and
//! SKIP marks while those modes are on, the save mark after a save, the scroll hint, and the
//! AUTO and SKIP buttons the mouse can click. Everything comes from `meswin.dds` but the hint
//! (`data01.dds`). The game steps the animations as it draws, so [`Hud::frame`] runs once
//! per frame while a thread of that type is drawn.

use impacto_vm::{Vm, hud, vars};
use sg0_menus::Surface;

use crate::render::{Blend, Quad, QuadBatch, TextureId};

/// A mark fades by 16 of 256 a frame.
const FADE: i32 = 16;
const OPAQUE: i32 = 256;
/// The HUD is not drawn while set; our name.
const SF_HUDHIDDEN: usize = 2487;
/// The mouse's buttons are not shown while set; our name.
const SF_NOHUDBUTTONS: usize = 2494;
/// The AUTO and SKIP buttons work while set (`Game.exe` 0x489E10 reads it too).
const SF_PLAYMODEKEYS: usize = 1842;
/// The scroll hint's opacity, in eighths of 256; our name.
const SW_SCROLLHINT: usize = 6501;

/// The AUTO and SKIP marks: 20 frames of 146 x 146 in rows of 4, 150 apart, one more every 3
/// frames; AUTO from (2473, 1), SKIP from (2473, 751); on screen at (1723, 859) and (49, 859).
const MARK_FRAMES: u32 = 20;
const MARK_TICKS: u32 = 3;
const MARK_SIZE: f32 = 146.0;
const MARK_PITCH: f32 = 150.0;
const AUTO_SRC: (f32, f32) = (2473.0, 1.0);
const SKIP_SRC: (f32, f32) = (2473.0, 751.0);
const AUTO_AT: (f32, f32) = (1723.0, 859.0);
const SKIP_AT: (f32, f32) = (49.0, 859.0);

/// The save mark: 30 frames of 228 x 138 in rows of 5 from (1260, 0), one more every 2
/// frames, held on the last; at (0, 768) for 150 frames, then fading out.
const SAVE_FRAMES: u32 = 30;
const SAVE_SIZE: (f32, f32) = (228.0, 138.0);
const SAVE_SRC_X: f32 = 1260.0;
const SAVE_AT: (f32, f32) = (0.0, 768.0);
/// How long the save mark stays (`Game.exe` 0x2EE56E4).
pub const SAVE_SHOWN: u32 = 150;

/// The scroll hint of `data01`, (0, 192) 300 x 66, at (1596, 988).
const HINT_SRC: [f32; 4] = [0.0, 192.0, 300.0, 66.0];
const HINT_AT: (f32, f32) = (1596.0, 988.0);

/// The buttons: 132 x 48 from x 2202, SKIP at (180, 1008) from y 1182 (1128 under the
/// pointer), AUTO at (30, 1008) from y 1074 (1020).
const BUTTON_SIZE: (f32, f32) = (132.0, 48.0);
const BUTTON_SRC_X: f32 = 2202.0;
const SKIP_BUTTON: (f32, f32) = (180.0, 1008.0);
const AUTO_BUTTON: (f32, f32) = (30.0, 1008.0);
const SKIP_BUTTON_Y: [f32; 2] = [1182.0, 1128.0];
const AUTO_BUTTON_Y: [f32; 2] = [1074.0, 1020.0];

/// The sheets the HUD draws from.
pub const MESWIN: Surface = Surface(74);
pub const DATA01: Surface = Surface(80);

/// A turning mark that fades in while its mode is on.
#[derive(Debug, Default, Clone, Copy)]
struct Mark {
    alpha: i32,
    tick: u32,
    frame: u32,
}

impl Mark {
    /// One frame; whether the mark shows.
    fn step(&mut self, on: bool) -> bool {
        if on {
            self.alpha = (self.alpha + FADE).min(OPAQUE);
        } else if self.alpha == 0 {
            return false;
        } else {
            self.alpha -= FADE;
            if self.alpha == 0 {
                return false;
            }
        }
        self.tick += 1;
        if self.tick >= MARK_TICKS {
            self.tick = 0;
            self.frame = (self.frame + 1) % MARK_FRAMES;
        }
        true
    }
}

#[derive(Debug, Default)]
pub struct Hud {
    shown: bool,
    hint: i32,
    auto: Mark,
    skip: Mark,
    auto_shown: bool,
    skip_shown: bool,
    /// Frames the save mark stays, then its fade and animation.
    save_left: u32,
    save_alpha: i32,
    save_tick: u32,
    save_frame: u32,
    /// The buttons' opacity, and which one the pointer was over at the last draw.
    buttons: i32,
    hover: u8,
}

impl Hud {
    /// A slot was written with its save mark.
    pub fn saved(&mut self) {
        self.save_left = SAVE_SHOWN;
    }

    /// The buttons under the pointer at the last draw, or under `pointer` right now (so a
    /// touch tap without prior hover hits AUTO/SKIP on the same frame).
    pub fn hover_at(&self, pointer: Option<[f32; 2]>) -> u8 {
        if !(self.shown && self.buttons != 0) {
            return 0;
        }
        let Some(p) = pointer else {
            return self.hover;
        };
        let mut bits = 0;
        if inside(SKIP_BUTTON, p) {
            bits |= hud::SKIP;
        }
        if inside(AUTO_BUTTON, p) {
            bits |= hud::AUTO;
        }
        bits
    }

    /// One frame of the HUD (`Game.exe` 0x48ADB0). `mouse` is the game's mouse mode
    /// (0x2EE5386: the mouse moved or clicked since the keys were last used), `pointer`
    /// where it is. Returns whether anything shown changed.
    pub fn frame(&mut self, vm: &Vm, mouse: bool, pointer: Option<[f32; 2]>) -> bool {
        let flag = |f| vm.flag(f).unwrap_or(false);
        self.shown = !flag(vars::SF_UIHIDDEN) && !flag(SF_HUDHIDDEN);
        if !self.shown {
            return false;
        }
        let before = (self.hint, self.auto_shown, self.skip_shown, self.buttons);
        self.hint = vm.global(SW_SCROLLHINT).unwrap_or(0) & 0xFF_FFFF;
        let mode = vm.play_mode();
        self.auto_shown = self.auto.step(mode & 4 != 0);
        self.skip_shown = self.skip.step(mode & 3 != 0);

        if self.save_left == 0 {
            if self.save_alpha != 0 {
                self.save_alpha -= FADE;
            }
        } else {
            self.save_left -= 1;
            self.save_alpha = (self.save_alpha + FADE).min(OPAQUE);
        }
        if self.save_alpha == 0 {
            (self.save_tick, self.save_frame) = (0, 0);
        } else {
            self.save_tick += 1;
            if self.save_tick > 1 {
                if self.save_frame < SAVE_FRAMES - 1 {
                    self.save_frame += 1;
                }
                self.save_tick = 0;
            }
        }

        let buttons = mouse && flag(SF_PLAYMODEKEYS) && !flag(SF_NOHUDBUTTONS);
        self.buttons = if buttons {
            (self.buttons + FADE).min(OPAQUE)
        } else {
            (self.buttons - FADE).max(0)
        };
        self.hover = 0;
        if self.buttons != 0
            && let Some(p) = pointer
        {
            if inside(SKIP_BUTTON, p) {
                self.hover |= hud::SKIP;
            }
            if inside(AUTO_BUTTON, p) {
                self.hover |= hud::AUTO;
            }
        }
        // The marks and the save mark turn every frame they show.
        before != (self.hint, self.auto_shown, self.skip_shown, self.buttons)
            || self.auto_shown
            || self.skip_shown
            || self.save_alpha != 0
    }

    /// Draws the HUD from `sheet` (`meswin`) and `hint` (`data01`), once they are loaded.
    pub fn draw(
        &self,
        batch: &mut QuadBatch,
        sheet: Option<(TextureId, u32, u32)>,
        hint: Option<(TextureId, u32, u32)>,
    ) {
        if !self.shown {
            return;
        }
        if let (Some((texture, w, h)), true) = (hint, self.hint != 0) {
            let [sx, sy, sw, sh] = HINT_SRC;
            let alpha = self.hint << 3;
            push(batch, texture, (w, h), [sx, sy, sw, sh], HINT_AT, alpha);
        }
        let Some((texture, w, h)) = sheet else {
            return;
        };
        let size = (w, h);
        for (mark, shown, src, at) in [
            (self.auto, self.auto_shown, AUTO_SRC, AUTO_AT),
            (self.skip, self.skip_shown, SKIP_SRC, SKIP_AT),
        ] {
            if !shown {
                continue;
            }
            let (column, row) = ((mark.frame % 4) as f32, (mark.frame / 4) as f32);
            let src = [
                src.0 + column * MARK_PITCH,
                src.1 + row * MARK_PITCH,
                MARK_SIZE,
                MARK_SIZE,
            ];
            push(batch, texture, size, src, at, mark.alpha);
        }
        if self.save_alpha != 0 {
            let (column, row) = ((self.save_frame % 5) as f32, (self.save_frame / 5) as f32);
            let src = [
                SAVE_SRC_X + column * SAVE_SIZE.0,
                row * SAVE_SIZE.1,
                SAVE_SIZE.0,
                SAVE_SIZE.1,
            ];
            let alpha = if self.save_left == 0 {
                self.save_alpha
            } else {
                OPAQUE
            };
            push(batch, texture, size, src, SAVE_AT, alpha);
        }
        if self.buttons != 0 {
            for (at, y, bit) in [
                (SKIP_BUTTON, SKIP_BUTTON_Y, hud::SKIP),
                (AUTO_BUTTON, AUTO_BUTTON_Y, hud::AUTO),
            ] {
                let y = y[usize::from(self.hover & bit != 0)];
                let src = [BUTTON_SRC_X, y, BUTTON_SIZE.0, BUTTON_SIZE.1];
                push(batch, texture, size, src, at, self.buttons);
            }
        }
    }
}

fn inside((x, y): (f32, f32), [px, py]: [f32; 2]) -> bool {
    (x..x + BUTTON_SIZE.0).contains(&px) && (y..y + BUTTON_SIZE.1).contains(&py)
}

/// `src` of a `w` x `h` sheet at `at`, at the game's opacity `alpha` (0 to 256).
fn push(
    batch: &mut QuadBatch,
    texture: TextureId,
    (w, h): (u32, u32),
    [sx, sy, sw, sh]: [f32; 4],
    (x, y): (f32, f32),
    alpha: i32,
) {
    let (w, h) = (w as f32, h as f32);
    let alpha = alpha.clamp(0, 255) as u8;
    let quad = Quad::rect(
        [x, y, sw, sh],
        [sx / w, sy / h, sw / w, sh / h],
        [255, 255, 255, alpha],
    );
    batch.push(texture, Blend::Alpha, quad);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_fades_in_turns_and_fades_out() {
        let mut mark = Mark::default();
        for _ in 0..16 {
            assert!(mark.step(true));
        }
        assert_eq!(mark.alpha, OPAQUE);
        // 16 frames: one more frame of the turn every 3.
        assert_eq!(mark.frame, 5);
        for _ in 0..15 {
            assert!(mark.step(false));
        }
        assert!(!mark.step(false));
        assert_eq!(mark.alpha, 0);
    }

    #[test]
    fn the_mark_turns_through_its_twenty_frames() {
        let mut mark = Mark::default();
        for _ in 0..MARK_TICKS * MARK_FRAMES {
            mark.step(true);
        }
        assert_eq!(mark.frame, 0);
    }
}
