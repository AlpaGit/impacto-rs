//! The player's keys, mouse and touches, turned into the game's pad and pointer once a frame.
//!
//! `Game.exe` reads the keyboard through actions, each bound to up to 8 keys (defaults at
//! 0x46B0C0), and folds the first 24 into the pad's bits every frame (0x46A600): a key held
//! sets the action's held bits, a key that went down sets its pressed bits. The mouse keeps
//! its own state, which the menus read beside the pad.

use impacto_vm::pad;
use sg0_menus::MenuInput;
use sg0_menus::input::PadRepeat;

/// An action of the game's keyboard (`Game.exe` table 0x197A350, 8 keys each).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Action(u8);

/// The actions the pad reads.
const PAD_ACTIONS: usize = 24;

/// Pad bits of actions 0 to 23 while held, then once pressed (`Game.exe` 0x46A600). The
/// directions also set their "direct" bits while held; the sticks' up and down (16 to 23)
/// also count as the directions.
const PAD_BITS: [(u32, u32); PAD_ACTIONS] = {
    let mut bits = [(0, 0); PAD_ACTIONS];
    let directions = [pad::UP, pad::DOWN, pad::LEFT, pad::RIGHT];
    let direct = [
        pad::UP_DIRECT,
        pad::DOWN_DIRECT,
        pad::LEFT_DIRECT,
        pad::RIGHT_DIRECT,
    ];
    let left_stick = [pad::UP_LS, pad::DOWN_LS, pad::LEFT_LS, pad::RIGHT_LS];
    let right_stick = [pad::UP_RS, pad::DOWN_RS, pad::LEFT_RS, pad::RIGHT_RS];
    let mut i = 0;
    while i < 4 {
        bits[i] = (direct[i] | directions[i], directions[i]);
        bits[16 + i] = (left_stick[i] | directions[i], left_stick[i] | directions[i]);
        bits[20 + i] = (
            right_stick[i] | directions[i],
            right_stick[i] | directions[i],
        );
        i += 1;
    }
    let buttons = [
        pad::A,
        pad::B,
        pad::X,
        pad::Y,
        pad::L1,
        pad::L2,
        pad::L3,
        pad::R1,
        pad::R2,
        pad::R3,
        pad::START,
        pad::SELECT,
    ];
    let mut b = 0;
    while b < buttons.len() {
        bits[4 + b] = (buttons[b], buttons[b]);
        b += 1;
    }
    bits
};

/// The game's default keys (`Game.exe` 0x46B0C0, DirectInput scan codes), by the names the
/// web and winit give physical keys (the W3C `code` values).
const KEYS: [(&str, u8); 56] = [
    ("ArrowUp", 0),
    ("Numpad8", 0),
    ("KeyW", 0),
    ("ArrowDown", 1),
    ("Numpad2", 1),
    ("KeyS", 1),
    ("ArrowLeft", 2),
    ("Numpad4", 2),
    ("KeyA", 2),
    ("ArrowRight", 3),
    ("Numpad6", 3),
    ("KeyD", 3),
    ("Enter", 4),
    ("NumpadEnter", 4),
    ("Space", 4),
    ("Backspace", 5),
    ("KeyX", 5),
    ("Numpad0", 5),
    ("Delete", 6),
    ("Insert", 7),
    ("KeyQ", 8),
    ("Numpad7", 8),
    ("Comma", 8),
    ("Home", 8),
    ("KeyZ", 9),
    ("Numpad1", 9),
    ("End", 9),
    ("KeyE", 11),
    ("Numpad9", 11),
    ("Period", 11),
    ("PageUp", 11),
    ("KeyC", 12),
    ("Numpad3", 12),
    ("PageDown", 12),
    ("F8", 13),
    ("Digit1", 14),
    ("NumpadDivide", 14),
    ("KeyR", 20),
    ("NumpadSubtract", 20),
    ("BracketLeft", 20),
    ("KeyF", 21),
    ("NumpadAdd", 21),
    ("BracketRight", 21),
    ("ControlLeft", 0x32),
    ("ControlRight", 0x32),
    ("F1", 0x33),
    ("F2", 0x34),
    ("F3", 0x35),
    ("F4", 0x36),
    ("F5", 0x37),
    ("F6", 0x38),
    ("F9", 0x39),
    ("F7", 0x3A),
    ("F11", 0x3B),
    ("Escape", 0x3C),
    ("F10", 0x3D),
];

impl Action {
    pub const UP: Self = Self(0);
    pub const DOWN: Self = Self(1);
    /// The pad's A: Enter and Space.
    pub const ACCEPT: Self = Self(4);

    /// The action a physical key is bound to by default; `code` is its W3C name ("KeyW",
    /// "ArrowUp", "NumpadEnter").
    pub fn of_key(code: &str) -> Option<Self> {
        KEYS.iter()
            .find(|(name, _)| *name == code)
            .map(|&(_, action)| Self(action))
    }

    fn bit(self) -> u64 {
        1 << self.0
    }
}

/// Mouse buttons as the game numbers them (bits of 0x32FC7A0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Primary,
    Secondary,
    Middle,
}

/// What the player did since the last frame, and what is held.
#[derive(Debug, Default)]
pub struct Controls {
    /// Actions held down, one bit each.
    held: u64,
    /// Actions that went down since the last frame, even if already released: a short tap
    /// between two frames still counts.
    went_down: u64,
    pointer: Option<[f32; 2]>,
    pointer_moved: bool,
    /// [`Button`] bits held, and gone down since the last frame.
    buttons: u8,
    clicked: u8,
    wheel: i32,
    repeat: PadRepeat,
    /// The game's mouse mode (`Game.exe` 0x2EE5386): the pointer moved or clicked since the
    /// directions, Enter or Backspace were last held.
    mouse_mode: bool,
}

/// One frame of input: the pad, the keyboard actions and the mouse as the scripts read them,
/// and what the menus read.
#[derive(Debug, Clone, Copy, Default)]
pub struct Frame {
    pub held: u32,
    pub pressed: u32,
    /// Keyboard actions held and pressed, a bit each (`Game.exe` 0x46AFD0, 0x46B010).
    pub keys_held: u64,
    pub keys_pressed: u64,
    /// Mouse buttons pressed, [`Button`] bits (0x32FC7A0).
    pub mouse_pressed: u8,
    pub menu: MenuInput,
}

impl Controls {
    pub fn key(&mut self, action: Action, down: bool) {
        if down {
            if self.held & action.bit() == 0 {
                self.went_down |= action.bit();
            }
            self.held |= action.bit();
        } else {
            self.held &= !action.bit();
        }
    }

    /// Whether `action` is held.
    pub fn held(&self, action: Action) -> bool {
        self.held & action.bit() != 0
    }

    /// Where the pointer is, in design pixels.
    pub fn pointer(&self) -> Option<[f32; 2]> {
        self.pointer
    }

    /// The pointer moved to `at` in design pixels, or left the game (`None`).
    pub fn point(&mut self, at: Option<[f32; 2]>) {
        let moved = at != self.pointer;
        self.mouse_mode |= moved && at.is_some();
        self.pointer_moved |= moved;
        self.pointer = at;
    }

    pub fn button(&mut self, button: Button, down: bool) {
        let bit = 1 << button as u8;
        if down {
            self.clicked |= bit;
            self.buttons |= bit;
            self.mouse_mode = true;
        } else {
            self.buttons &= !bit;
        }
    }

    /// Wheel notches, positive away from the player.
    pub fn wheel(&mut self, notches: i32) {
        self.wheel += notches;
    }

    /// Everything released: the window lost the focus.
    pub fn release_all(&mut self) {
        self.held = 0;
        self.buttons = 0;
        self.mouse_mode = false;
    }

    /// The game's mouse mode, which shows the HUD's buttons.
    pub fn mouse_mode(&self) -> bool {
        self.mouse_mode
    }

    /// The input of the next frame (`Game.exe` 0x46A600 then 0x46A2F0 for the repeats).
    pub fn frame(&mut self) -> Frame {
        // The directions, Enter and Backspace held leave the mouse mode (0x490C40).
        if self.held & 0x3F != 0 {
            self.mouse_mode = false;
        }
        let (mut held, mut pressed) = (0, 0);
        for (i, &(held_bits, pressed_bits)) in PAD_BITS.iter().enumerate() {
            if self.held & (1 << i) != 0 {
                held |= held_bits;
            }
            if self.went_down & (1 << i) != 0 {
                pressed |= pressed_bits;
            }
        }
        let (repeated, fast) = self.repeat.frame(held);
        let primary = 1 << Button::Primary as u8;
        let (keys_held, keys_pressed, mouse_pressed) = (self.held, self.went_down, self.clicked);
        let menu = MenuInput {
            held,
            pressed,
            repeated,
            fast,
            pointer: self.pointer,
            click: self.clicked & primary != 0,
            pointer_held: self.buttons & primary != 0,
            right_click: self.clicked & (1 << Button::Secondary as u8) != 0,
            middle_click: self.clicked & (1 << Button::Middle as u8) != 0,
            pointer_moved: self.pointer_moved,
            wheel: self.wheel,
        };
        self.went_down = 0;
        self.clicked = 0;
        self.wheel = 0;
        self.pointer_moved = false;
        Frame {
            held,
            pressed,
            keys_held,
            keys_pressed,
            mouse_pressed,
            menu,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(code: &str) -> Action {
        Action::of_key(code).unwrap()
    }

    #[test]
    fn a_key_is_pressed_on_its_first_frame_then_held() {
        let mut controls = Controls::default();
        controls.key(action("Enter"), true);
        let first = controls.frame();
        assert_eq!((first.held, first.pressed), (pad::A, pad::A));
        let second = controls.frame();
        assert_eq!((second.held, second.pressed), (pad::A, 0));
    }

    #[test]
    fn a_tap_between_two_frames_still_presses() {
        let mut controls = Controls::default();
        controls.key(action("Space"), true);
        controls.key(action("Space"), false);
        let frame = controls.frame();
        assert_eq!((frame.held, frame.pressed), (0, pad::A));
    }

    #[test]
    fn held_directions_set_their_direct_bits_but_pressed_ones_do_not() {
        let mut controls = Controls::default();
        controls.key(action("KeyW"), true);
        let frame = controls.frame();
        assert_eq!(frame.held, pad::UP | pad::UP_DIRECT);
        assert_eq!(frame.pressed, pad::UP);
        assert_eq!(frame.menu.repeated & pad::UP, pad::UP);
    }

    #[test]
    fn the_right_stick_keys_also_move_the_cursor() {
        let mut controls = Controls::default();
        controls.key(action("KeyR"), true);
        assert_eq!(controls.frame().pressed, pad::UP_RS | pad::UP);
    }

    #[test]
    fn clicks_last_one_frame_while_the_button_stays_held() {
        let mut controls = Controls::default();
        controls.point(Some([10.0, 20.0]));
        controls.button(Button::Primary, true);
        let first = controls.frame().menu;
        assert!(first.click && first.pointer_held && first.pointer_moved);
        assert_eq!(first.pointer, Some([10.0, 20.0]));
        let second = controls.frame().menu;
        assert!(!second.click && second.pointer_held && !second.pointer_moved);
    }

    #[test]
    fn ctrl_is_a_keyboard_action_without_pad_bits() {
        let mut controls = Controls::default();
        controls.key(action("ControlLeft"), true);
        let frame = controls.frame();
        // Action 0x32, which the VM reads as fast forward (`Game.exe` 0x48A12F).
        assert_eq!(frame.keys_held, 1 << 0x32);
        assert_eq!(frame.held, 0);
    }
}
