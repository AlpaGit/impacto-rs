//! What the menus share with the scripts: work variables (`$W`) and flags, read and written
//! as the game's native code does, and the game's `rand()`.

/// The variables of the SC3 virtual machine. The VM implements it; the menus call it from
/// the instructions that run them (`TitleMenuNew`, `SystemMenu`, `SystemMes`) and while
/// drawing.
pub trait ScriptVars {
    fn work(&self, index: usize) -> i32;
    fn set_work(&mut self, index: usize, value: i32);
    fn flag(&self, index: usize) -> bool;
    fn set_flag(&mut self, index: usize, on: bool);
}

/// The game's `rand()` (MSVC: 15 bits). The title's flicker draws from the same sequence as
/// the scripts' `Rnd`, so the VM lends its generator.
pub trait GameRand {
    fn rand(&mut self) -> u32;
}

/// `Game.exe` 0x42F970: a number from 0 to `n - 1`.
pub fn rand_below(rng: &mut impl GameRand, n: u32) -> u32 {
    ((rng.rand() & 0x7FFF) * n) >> 15
}

// Work variables. Names follow impacto where it has one (`SW_*`); the others are ours.

/// Title screen state: 0 blank, 1 "press start", 2 start pressed, 3 menu, 4 leaving the
/// menu, 5 a menu opened from the title, 11 logo fading in.
pub const SW_TITLEMODE: usize = 2115;
/// Frames of "press start" without input; the script plays the demo movie at 2400.
pub const SW_TITLEMOVIECT: usize = 2116;
/// The title's fade counter (0 to 32 for most states).
pub const SW_TITLEDISPCT: usize = 2119;
/// The answer of a message box with choices, 255 before one is made.
pub const SW_SYSSEL: usize = 2128;
/// The title item picked: 0 new game, 10 quick load, 11 load, 20 to 24 the extras,
/// 30 options, 40 help.
pub const SW_TITLECUR: usize = 2139;
/// The system menu's opening counter: 0 closed, 96 open (+3 a frame).
pub const SW_SYSMENUCT: usize = 2142;
/// Nonzero while the system menu layer is shown.
pub const SW_SYSMENUSHOW: usize = 2143;
/// Fade counter of the screen opened over the system menu (save, backlog, options...).
pub const SW_SCREENCT: usize = 2147;
/// Opacity of the screen of layer `$W[2148]` (backlog, clear list), 0 to 256.
pub const SW_LAYERALPHA: usize = 2149;
/// Play time in seconds.
pub const SW_PLAYTIME: usize = 2001;
/// The system menu item under the cursor, 0 to 11.
pub const SW_SYSMENUCUR: usize = 3338;
/// Opacity of the message box (0 to 256).
pub const SW_SYSMESALPHA: usize = 3340;

// Flags.

/// Set by the title menu when an item is picked or "press start" is pressed.
pub const SF_TITLEEND: usize = 1241;
/// Hides the title and the system menu (`Game.exe` tests it before drawing them).
pub const SF_MENUHIDE: usize = 1267;
/// The title's Extra item and its five entries are shown; without it the item is skipped.
pub const SF_EXTRA: usize = 860;
/// Set when the scripts leave a message box for the title screen.
pub const SF_TOTITLE: usize = 1805;
/// Quick load is refused.
pub const SF_NOQUICKLOAD: usize = 1282;
/// Quick save is allowed.
pub const SF_QUICKSAVE: usize = 1285;
/// The backlog is refused (two flags, either one).
pub const SF_NOBACKLOG1: usize = 1837;
pub const SF_NOBACKLOG2: usize = 1287;
/// Every quick save slot is in use: set when the system menu opens.
pub const SF_QUICKSAVEFULL: usize = 1246;

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Variables for tests: plain arrays.
    pub struct Vars {
        pub work: Vec<i32>,
        pub flags: Vec<bool>,
    }

    impl Vars {
        pub fn new() -> Self {
            Self {
                work: vec![0; 8000],
                flags: vec![false; 8000],
            }
        }
    }

    impl ScriptVars for Vars {
        fn work(&self, index: usize) -> i32 {
            self.work[index]
        }
        fn set_work(&mut self, index: usize, value: i32) {
            self.work[index] = value;
        }
        fn flag(&self, index: usize) -> bool {
            self.flags[index]
        }
        fn set_flag(&mut self, index: usize, on: bool) {
            self.flags[index] = on;
        }
    }

    /// MSVC's `rand()`.
    pub struct Msvc(pub u32);

    impl GameRand for Msvc {
        fn rand(&mut self) -> u32 {
            self.0 = self.0.wrapping_mul(214_013).wrapping_add(2_531_011);
            (self.0 >> 16) & 0x7FFF
        }
    }
}
