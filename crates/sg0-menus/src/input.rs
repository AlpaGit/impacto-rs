//! The frame's input as the menus read it: pad buttons, and a pointer for the mouse and for
//! touch screens.

use impacto_vm::pad;

use crate::draw::{DrawList, HitRect, Rect};

/// Logical buttons, the game's `PADcustom` masks (`Game.exe` 0x197A1C0 to 0x197A1D8, the
/// defaults of [`pad::CUSTOM`]).
pub const UP: u32 = pad::CUSTOM[0];
pub const DOWN: u32 = pad::CUSTOM[1];
pub const LEFT: u32 = pad::CUSTOM[2];
pub const RIGHT: u32 = pad::CUSTOM[3];
/// Starts the game from "press start": Enter or the pad's A or Start.
pub const START: u32 = pad::CUSTOM[4];
pub const ACCEPT: u32 = pad::CUSTOM[5];
pub const CANCEL: u32 = pad::CUSTOM[6];
/// Y: protects a save against overwriting.
pub const LOCK: u32 = pad::CUSTOM[18];
/// X (Delete on the keyboard): the options page back to its defaults, after the script's
/// question (`KeyOnJump(3, 17)`).
pub const RESET: u32 = pad::CUSTOM[17];
/// X: a pad button the options screen keeps from the scripts while it changes page.
pub const X: u32 = pad::X;
/// L1, R1, L2, R2: change the options page.
pub const SHOULDERS: u32 = pad::L1 | pad::R1 | pad::L2 | pad::R2;
pub const NEXT_PAGE: u32 = pad::R1 | pad::R2;

/// Hit layer of the footers' hints a tap can use (not in `Game.exe`, whose footers only
/// name keys): index [`FOOTER_BACK`] for "back", which every footer ends with.
pub const LAYER_FOOTER: u8 = 0x7E;
pub const FOOTER_BACK: u16 = 0;
/// The footers' band and the right end of their last hint.
const FOOTER_TOP: f32 = 982.0;
const FOOTER_HEIGHT: f32 = 60.0;
const FOOTER_END: f32 = 1880.0;

/// Registers footer hint `index` from x `left` to `right`, so a finger can use it.
pub fn footer_hint(out: &mut DrawList, index: u16, left: f32, right: f32) {
    let rect = Rect::new(left, FOOTER_TOP, right - left, FOOTER_HEIGHT);
    out.hit(LAYER_FOOTER, index, rect);
}

/// Registers the footer's "back" hint, from x `left` to the footer's end.
pub fn footer_back(out: &mut DrawList, left: f32) {
    footer_hint(out, FOOTER_BACK, left, FOOTER_END);
}

/// One frame of input. The menus consume what they act on by clearing its bits, as the game
/// does, so that the scripts run after them do not act on it twice.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MenuInput {
    /// [`pad`] bits held down (`Game.exe` 0x1979F14).
    pub held: u32,
    /// [`pad`] bits pressed this frame (`Game.exe` 0x1979F10).
    pub pressed: u32,
    /// Pressed this frame or repeating while held (0x1979F18): cursor moves use these.
    pub repeated: u32,
    /// The same, repeating faster the longer the button is held (0x1979F1C).
    pub fast: u32,
    /// Where the pointer is, in design pixels: the mouse, or a finger while it touches.
    pub pointer: Option<[f32; 2]>,
    /// The primary mouse button or a tap went down this frame (bit 0 of 0x32FC7A0).
    pub click: bool,
    /// The primary mouse button or a finger is down (bit 0 of 0x32FC7A8): sliders follow it.
    pub pointer_held: bool,
    /// The secondary mouse button went down (bit 1 of 0x32FC7A0): cancels, like the pad's B.
    pub right_click: bool,
    /// The middle mouse button went down (bit 2 of 0x32FC7A0): the CG viewer's zoom to 1x.
    pub middle_click: bool,
    /// The mouse moved this frame (`Game.exe` 0x2EE5386): the phone's home drops its pad
    /// selection.
    pub pointer_moved: bool,
    /// Mouse wheel notches this frame, positive away from the user (0x32FC7E0).
    pub wheel: i32,
}

impl MenuInput {
    /// Whether the pointer is over the rectangle registered as `(layer, index)` last frame
    /// (`Game.exe` 0x4B1210).
    pub fn over(&self, hits: &[HitRect], layer: u8, index: u16) -> bool {
        let Some(p) = self.pointer else {
            return false;
        };
        hits.iter()
            .any(|h| h.layer == layer && h.index == index && h.rect.contains(p))
    }

    /// A tap on footer hint `index` (see [`footer_hint`]): the tap is used up.
    pub fn tap_footer(&mut self, hits: &[HitRect], index: u16) -> bool {
        let tapped = self.click && self.over(hits, LAYER_FOOTER, index);
        if tapped {
            self.click = false;
        }
        tapped
    }

    /// A tap on the footer's "back" hint becomes the right click, which every screen
    /// takes as cancel. Not in `Game.exe`: touch screens have no other way back but the
    /// system's.
    pub fn tap_footer_back(&mut self, hits: &[HitRect]) {
        if self.tap_footer(hits, FOOTER_BACK) {
            self.right_click = true;
        }
    }

    /// The game's "clear the pad" (`Game.exe` 0x45C477): nothing this frame reaches the
    /// scripts.
    pub fn consume_all(&mut self) {
        self.pressed = 0;
        self.repeated = 0;
    }
}

/// Auto-repeat of held buttons (`Game.exe` 0x46A2F0), one counter set per pad bit: a
/// button repeats on its first frame, then from its 30th frame every 4 frames; the fast
/// repeat follows, then goes every 2 frames from the 90th frame and every frame from the
/// 180th.
#[derive(Debug, Clone, Default)]
pub struct PadRepeat {
    held: [u32; 32],
    slow: [u32; 32],
    medium: [u32; 32],
}

impl PadRepeat {
    /// Advances one frame with the [`pad`] bits `held` down; returns the repeated and the
    /// fast-repeated bits ([`MenuInput::repeated`], [`MenuInput::fast`]).
    pub fn frame(&mut self, held: u32) -> (u32, u32) {
        let (mut repeated, mut fast) = (0, 0);
        for bit in 0..32 {
            let mask = 1 << bit;
            if held & mask == 0 {
                self.held[bit] = 0;
                self.slow[bit] = 0;
                self.medium[bit] = 0;
                continue;
            }
            self.held[bit] += 1;
            let n = self.held[bit];
            if n == 1 {
                repeated |= mask;
                fast |= mask;
                continue;
            }
            if n > 29 {
                self.slow[bit] += 1;
                if self.slow[bit] > 3 {
                    self.slow[bit] = 0;
                    repeated |= mask;
                    if n < 90 {
                        fast |= mask;
                    }
                }
            }
            if n > 89 {
                if n < 180 {
                    self.medium[bit] += 1;
                    if self.medium[bit] > 1 {
                        self.medium[bit] = 0;
                        fast |= mask;
                    }
                } else {
                    // The game counts to one and resets: every frame.
                    fast |= mask;
                }
            }
        }
        (repeated, fast)
    }
}

/// A finger's tap at the centre of hit `(layer, index)` of the last draw, and nothing else:
/// the click a host sends as a short touch ends.
///
/// # Panics
/// The draw registered no such rectangle.
#[cfg(test)]
pub(crate) fn tap_on(hits: &[HitRect], layer: u8, index: u16) -> MenuInput {
    let r = hits
        .iter()
        .find(|h| h.layer == layer && h.index == index)
        .map(|h| h.rect)
        .expect("the draw registers this rectangle");
    MenuInput {
        pointer: Some([r.x + r.w / 2.0, r.y + r.h / 2.0]),
        click: true,
        ..MenuInput::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tap_on_the_footers_back_is_the_right_click() {
        let mut out = DrawList::with_capacity(1);
        footer_back(&mut out, 1700.0);
        let mut input = tap_on(out.hits(), LAYER_FOOTER, FOOTER_BACK);
        input.tap_footer_back(out.hits());
        assert!(input.right_click && !input.click, "the tap is used up");
        let mut elsewhere = MenuInput {
            pointer: Some([100.0, 1000.0]),
            click: true,
            ..MenuInput::default()
        };
        elsewhere.tap_footer_back(out.hits());
        assert!(elsewhere.click && !elsewhere.right_click);
    }

    #[test]
    fn pointer_is_over_the_rectangle_of_its_layer_and_index_only() {
        let hits = [
            HitRect {
                layer: 0,
                index: 1,
                rect: Rect::new(10.0, 10.0, 20.0, 20.0),
            },
            HitRect {
                layer: 1,
                index: 1,
                rect: Rect::new(100.0, 10.0, 20.0, 20.0),
            },
        ];
        let input = MenuInput {
            pointer: Some([15.0, 29.0]),
            ..MenuInput::default()
        };
        assert!(input.over(&hits, 0, 1));
        assert!(!input.over(&hits, 1, 1));
        assert!(!input.over(&hits, 0, 0));
        assert!(!MenuInput::default().over(&hits, 0, 1));
    }

    #[test]
    fn held_buttons_repeat_then_speed_up() {
        let mut pad = PadRepeat::default();
        let frames: Vec<(u32, u32)> = (1..=200).map(|_| pad.frame(1)).collect();
        let at = |n: usize| frames[n - 1];
        assert_eq!(at(1), (1, 1));
        assert_eq!(at(2), (0, 0));
        assert_eq!(at(33), (1, 1), "every 4 frames from the 30th");
        assert_eq!(at(34), (0, 0));
        assert_eq!(at(91), (0, 1), "from the 90th frame, fast every 2 frames");
        assert_eq!(at(92), (0, 0));
        assert_eq!(at(93), (1, 1));
        assert_eq!(at(181), (1, 1), "from the 180th frame, fast every frame");
        assert_eq!(at(182), (0, 1));
        assert_eq!(pad.frame(0), (0, 0));
        assert_eq!(pad.frame(1), (1, 1));
    }
}
