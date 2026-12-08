//! The frame's message input as `Game.exe` reads it (0x489E10, run each frame by 0x48A980
//! and again by `Mes` as it shows a line): the auto and skip modes and their buttons, the
//! HUD's SKIP, AUTO and phone buttons, the mouse turned into pad buttons, and what the
//! waits read (advance, fast forward, the auto rate).

use crate::event::{hud, pad};
use crate::vars;
use crate::vm::{FAST_RATE, MessageInput, Vm};

/// Bits of the play mode (0x2EE56D8).
pub mod play_mode {
    /// Skip read text (1) or all text (2): the settings' skip kind plus one.
    pub const SKIP: u32 = 3;
    pub const SKIP_ALL: u32 = 2;
    pub const AUTO: u32 = 4;
}

/// Keyboard actions of the key table this reads (defaults 0x46B0C0).
mod key {
    /// Ctrl: skip while held (0x48A12F).
    pub const SKIP: usize = 0x32;
    /// What the wheel toward the screen presses: the backlog (F2).
    pub const BACKLOG: usize = 0x34;
    /// F3: auto mode.
    pub const AUTO: usize = 0x35;
    /// Stops auto and skip; no key by default.
    pub const STOP: usize = 0x3F;
}

/// Flags and words of 0x489E10, our names.
mod engine {
    /// Follows the settings' word 0x2EE76BC each frame.
    pub const SF_CONFIG76BC: usize = 1920;
    /// The HUD's buttons take no clicks.
    pub const SF_HUDLOCK: usize = 1223;
    /// The HUD's phone button takes no clicks.
    pub const SF_HUDPHONELOCK: usize = 2607;
    /// RINE asked to close (`Phone(4)`).
    pub const SF_RINECLOSE: usize = 2609;
    /// The auto and skip buttons work.
    pub const SF_PLAYMODEKEYS: usize = 1842;
    /// What the frame's input says: the line shown was read, advance, fast forward.
    pub const SF_LINEREAD: usize = 1235;
    pub const SF_ADVANCE: usize = 1233;
    pub const SF_SKIP: usize = 1234;
    /// 0 while the HUD stands; the scripts fade it with steps of 16 to 256.
    pub const SW_HUDFADE: usize = 2143;
    /// The phone's screen (7 RINE, 8 its replies) and its conversation's state.
    pub const SW_PHONEMODE: usize = 6602;
    pub const SW_CONVERSATION: usize = 6656;
    /// 1 keeps the wheel from opening the backlog.
    pub const SW_NOWHEELBACKLOG: usize = 6502;
}

impl Vm {
    /// The auto and skip modes (`Game.exe` 0x2EE56D8): bit 2 auto, bits 0 and 1 skip, 1
    /// for read text and 2 for all, as the settings' skip kind says. The HUD draws its AUTO
    /// and SKIP buttons from it.
    pub fn play_mode(&self) -> u32 {
        self.play_mode
    }

    /// Sets the auto and skip modes, as the game's system menu and its window do (0 when
    /// the window is minimized, 0x48E737).
    pub fn set_play_mode(&mut self, mode: u32) {
        self.play_mode = mode;
    }

    /// This frame fast-forwards (0x2EE565C): the skip mode on a read line, skipping all
    /// text, or the skip button held.
    pub fn skipping(&self) -> bool {
        self.message.skip
    }

    /// `SetPlayMode(mode)` (0x4860A0): 4 starts the skip mode the settings pick.
    pub(crate) fn op_set_play_mode(&mut self, mode: i32) {
        self.play_mode = if mode == 4 {
            u32::from(self.config().skip_kind()) + 1
        } else {
            // The game keeps the whole word.
            mode as u32
        };
    }

    /// 0x489E10.
    pub(crate) fn read_message_input(&mut self) {
        use engine::*;
        let config = *self.config();
        let mut m = MessageInput::default();
        self.set_engine_flag(SF_CONFIG76BC, config.word_76bc() != 0);
        if self.play_mode & play_mode::SKIP != 0 {
            self.play_mode = u32::from(config.skip_kind()) + 1 + (self.play_mode & play_mode::AUTO);
        }
        let phone_open = self.engine_flag(vars::SF_PHONEOPEN);
        let phone_use = self.engine_flag(vars::SF_PHONEUSE);
        let rine = self.globals[vars::SW_PHONEANIM] != 0
            && self.engine_flag(SF_RINECLOSE)
            && self.globals[SW_PHONEMODE] == 7;
        let advance_button = if !config.directions_advance() || rine {
            pad::CUSTOM[23]
        } else {
            pad::CUSTOM[40]
        };
        // `Input::advance` is the host's own way on, beside the pad's.
        let mut advance = self.input.pressed & advance_button != 0 || self.input.advance;
        let click = self.input.mouse_pressed & 1 != 0;

        // The HUD's buttons (0x489EA0): the pointer over one takes the click from the
        // message.
        let state = self.globals[vars::SW_GAMESTATE];
        let mut on_hud = false;
        if self.globals[SW_HUDFADE] == 0
            && state & 4 == 0
            && state != 0
            && !self.engine_flag(SF_HUDLOCK)
        {
            let hover = self.input.hud_hover;
            let phone = !self.engine_flag(SF_HUDPHONELOCK) && (!phone_open || phone_use);
            on_hud = hover & (hud::SKIP | hud::AUTO) != 0 || (phone && hover & hud::PHONE != 0);
            if click && hover & hud::AUTO != 0 {
                self.input.pressed |= pad::CUSTOM[9];
            } else if click && hover & hud::SKIP != 0 {
                self.input.pressed |= pad::CUSTOM[8];
            }
            // The middle button opens the phone too.
            if phone && ((click && hover & hud::PHONE != 0) || self.input.mouse_pressed & 4 != 0) {
                self.input.pressed |= pad::CUSTOM[22];
            }
        }
        if click && !on_hud {
            advance = true;
        }
        // The secondary button opens the system menu, unless the phone is in use outside
        // the replies being played.
        let replies = self.globals[SW_PHONEMODE] == 8 && self.globals[SW_CONVERSATION] == 3;
        if self.input.mouse_pressed & 2 != 0 && (!(phone_use && phone_open) || replies) {
            self.input.pressed |= pad::CUSTOM[10];
        }
        if self.input.wheel > 0 {
            let free = !phone_open || (!phone_use && !self.engine_flag(SF_RINECLOSE));
            if free && self.globals[SW_NOWHEELBACKLOG] != 1 {
                self.input.keys_pressed |= 1 << key::BACKLOG;
            }
        }
        let system_message = self.globals[vars::SW_GLOBALSYSMES];
        if system_message != 0xFF {
            self.play_mode = 0;
        }
        // TEMP: drop `Input::skip` once sg0-app sends Ctrl as keyboard action 0x32 (waits
        // for: sg0-app's controls).
        if self.input.keys_held & 1 << key::SKIP != 0 || self.input.skip {
            self.input.held |= pad::CUSTOM[7];
        }

        if state & 5 == 1 && system_message == 0xFF && !self.engine_flag(vars::SF_UIHIDDEN) {
            let mut skip_held = false;
            if self.engine_flag(SF_PLAYMODEKEYS) {
                if self.input.held & pad::CUSTOM[7] != 0 {
                    skip_held = true;
                    self.play_mode = 0;
                    m.skip = true;
                }
                if self.input.pressed & pad::CUSTOM[8] != 0 {
                    self.input.pressed &= !pad::CUSTOM[8];
                    self.play_mode = if self.play_mode & play_mode::SKIP == 0 {
                        (self.play_mode & play_mode::AUTO) + u32::from(config.skip_kind()) + 1
                    } else {
                        self.play_mode & play_mode::AUTO
                    };
                }
                if self.input.pressed & pad::CUSTOM[9] != 0 || self.take_key(key::AUTO) {
                    self.input.pressed &= !pad::CUSTOM[9];
                    self.play_mode = if self.play_mode & play_mode::AUTO == 0 {
                        self.play_mode | play_mode::AUTO
                    } else {
                        self.play_mode & play_mode::SKIP
                    };
                }
                if self.play_mode & play_mode::AUTO != 0 {
                    m.rate = u32::from(config.auto_speed());
                }
                let stop = self.input.pressed & (pad::CUSTOM[6] | pad::CUSTOM[11]) != 0
                    || self.take_key(key::STOP);
                if stop && !(phone_use && phone_open) {
                    self.play_mode = 0;
                }
                // The game also stops both while 0x2EDAC04 is set, a word written through
                // a pointer that this port has not traced.
            }
            let fast = if self.play_mode & play_mode::SKIP_ALL != 0 || skip_held {
                m.skip |= self.play_mode & play_mode::SKIP_ALL != 0;
                true
            } else if self.play_mode & 1 != 0 && self.line_read {
                m.skip = true;
                true
            } else {
                false
            };
            if fast || advance {
                m.advance = true;
                m.rate = FAST_RATE;
            }
            // 0x48A445: the game keeps three pages; the fourth follows them here.
            for (p, page) in m.page_advance.iter_mut().enumerate() {
                let conf = self.globals[vars::SW_MESWINDOWCONF0 + 10 * p];
                *page = fast || (advance && conf & 0x10 == 0);
            }
        }
        self.set_engine_flag(SF_LINEREAD, self.line_read);
        self.set_engine_flag(SF_ADVANCE, m.advance);
        self.set_engine_flag(SF_SKIP, m.skip);
        self.message = m;
    }
}
