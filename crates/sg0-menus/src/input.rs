//! The frame's input as the menus read it: pad buttons, and a pointer for the mouse and for
//! touch screens.

use impacto_vm::pad;

use crate::draw::HitRect;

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

/// One frame of input. The menus consume what they act on by clearing its bits, as the game
/// does, so that the scripts run after them do not act on it twice.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MenuInput {
    /// [`pad`] bits pressed this frame (`Game.exe` 0x1979F10).
    pub pressed: u32,
    /// Pressed this frame or repeating while held (0x1979F18): cursor moves use these.
    pub repeated: u32,
    /// Where the pointer is, in design pixels: the mouse, or a finger while it touches.
    pub pointer: Option<[f32; 2]>,
    /// The primary mouse button or a tap went down this frame (bit 0 of 0x32FC7A0).
    pub click: bool,
    /// The secondary mouse button went down (bit 1 of 0x32FC7A0): cancels, like the pad's B.
    pub right_click: bool,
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

    /// The game's "clear the pad" (`Game.exe` 0x45C477): nothing this frame reaches the
    /// scripts.
    pub fn consume_all(&mut self) {
        self.pressed = 0;
        self.repeated = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::Rect;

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
}
