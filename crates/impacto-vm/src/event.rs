//! What the VM tells the presentation layer, and what the player tells the VM.
//!
//! The VM draws, plays and waits for nothing itself: graphics, sound and video instructions
//! become [`VmEvent`]s, and the instructions that wait for the player (the end of a line, a
//! choice, the title menu) read the frame's [`Input`].

use crate::decode::Op;
use crate::save::{SaveKind, StorageRequest};
use crate::script::ScriptId;
use crate::text::Text;

/// Pad bits, impacto's `PADinput`; [`Input::held`] and [`Input::pressed`] use them.
pub mod pad {
    pub const UP: u32 = 0x1_0000;
    pub const DOWN: u32 = 0x2_0000;
    pub const LEFT: u32 = 0x4_0000;
    pub const RIGHT: u32 = 0x8_0000;
    pub const START: u32 = 0x10;
    pub const SELECT: u32 = 0x20;
    pub const L3: u32 = 0x40;
    pub const R3: u32 = 0x80;
    pub const L1: u32 = 0x100;
    pub const R1: u32 = 0x200;
    pub const L2: u32 = 0x400;
    pub const R2: u32 = 0x800;
    pub const A: u32 = 0x1000;
    pub const B: u32 = 0x2000;
    pub const X: u32 = 0x4000;
    pub const Y: u32 = 0x8000;
    pub const UP_LS: u32 = 0x10_0000;
    pub const DOWN_LS: u32 = 0x20_0000;
    pub const LEFT_LS: u32 = 0x40_0000;
    pub const RIGHT_LS: u32 = 0x80_0000;
    pub const UP_RS: u32 = 0x100_0000;
    pub const DOWN_RS: u32 = 0x200_0000;
    pub const LEFT_RS: u32 = 0x400_0000;
    pub const RIGHT_RS: u32 = 0x800_0000;
    pub const UP_DIRECT: u32 = 0x1;
    pub const DOWN_DIRECT: u32 = 0x2;
    pub const LEFT_DIRECT: u32 = 0x4;
    pub const RIGHT_DIRECT: u32 = 0x8;
    const ALL_DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT;

    /// Logical buttons the scripts test by number: the game's defaults (`Game.exe` 0x46B320,
    /// table 0x197A1C0), which are impacto's `PADcustomA` except entry 22, `L2 | R2` here
    /// and 0 in impacto.
    pub const CUSTOM: [u32; 43] = [
        UP,
        DOWN,
        LEFT,
        RIGHT,
        A | START,
        A,
        B,
        L1,
        R1,
        X,
        START,
        0,
        Y,
        R3,
        A | B,
        A,
        B,
        X,
        Y,
        0,
        0,
        SELECT,
        L2 | R2,
        A,
        0,
        0,
        0,
        0,
        UP_LS | UP_DIRECT,
        DOWN_LS | DOWN_DIRECT,
        LEFT_LS | LEFT_DIRECT,
        RIGHT_LS | RIGHT_DIRECT,
        UP_RS,
        DOWN_RS,
        LEFT_RS,
        RIGHT_RS,
        L2,
        R2,
        LEFT | L2,
        RIGHT | R2,
        ALL_DIRECTIONS | A,
        L1,
        R1,
    ];
}

/// The player's input for one frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Input {
    /// Pad buttons held down, [`pad`] bits.
    pub held: u32,
    /// Pad buttons pressed this frame.
    pub pressed: u32,
    /// The player read what is shown (a line, a system message) and asks to go on.
    pub advance: bool,
    /// The item picked in the menu shown: a choice index ([`VmEvent::Choices`],
    /// [`VmEvent::SystemMessage`]) or a title menu item id ([`VmEvent::TitleMenu`]).
    pub answer: Option<i32>,
    /// Where the movie started by [`VmEvent::Movie`] is; `None` once it has ended (or
    /// when none plays). The scripts follow its frames.
    pub movie: Option<MoviePosition>,
    /// Auto mode is on: the scripts' own waits (phone messages) go on by themselves
    /// (`GetSystemStatus(10)`).
    pub auto_mode: bool,
    /// Fast forward is held: `Mwait` and `SkipWait` end at once, `GetSystemStatus(5)` says so
    /// (the game's 0x2EE565C).
    pub skip: bool,
}

/// Position of a playing movie, in the movie's own frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoviePosition {
    pub frame: i32,
    pub frames: i32,
}

/// A dialogue line, shown on a page until the player advances.
#[derive(Debug, Clone, Copy)]
pub struct Line<'a> {
    pub page: u8,
    pub script: ScriptId,
    /// String number of the line in its script, which identifies it (read marks, backlog).
    pub line: u16,
    /// The line was read before (`Game.exe` 0x46A2B0): skipping read text goes past it.
    pub read: bool,
    /// Character id, which picks the name plate and the lip-sync sprite.
    pub character: i32,
    /// Voice file in `voice.mpk`.
    pub voice: Option<i32>,
    pub animation: Option<i32>,
    /// The whole string; [`Text::split_name`] separates the speaker's name.
    pub text: Text<'a>,
}

#[derive(Debug, Clone, Copy)]
pub enum VmEvent<'a> {
    /// A line of dialogue.
    Line(Line<'a>),
    /// Choices to offer; the VM waits for [`Input::answer`], the index of the one picked.
    Choices(&'a [Text<'a>]),
    /// A system message box, with buttons when `choices` is not empty; the VM waits for
    /// [`Input::answer`] (with buttons) or [`Input::advance`].
    SystemMessage {
        messages: &'a [Text<'a>],
        choices: &'a [Text<'a>],
    },
    /// The title screen waits: in "press start" mode for [`pad::A`] in [`Input::pressed`],
    /// in main mode for [`Input::answer`], the id of the item picked (0 starts a new game).
    TitleMenu {
        mode: i32,
    },
    /// The message window of a page opens or closes.
    Window {
        page: u8,
        open: bool,
    },
    /// Load background `id` of `bg.mpk` into layer `slot`.
    Background {
        slot: u8,
        id: i32,
    },
    BackgroundRelease {
        slot: u8,
    },
    /// Exchange two background layers.
    BackgroundSwap {
        a: u8,
        b: u8,
    },
    /// Load character sprite `id` of `chara.mpk` into layer `slot`, with expression `face`
    /// when not 0.
    Character {
        slot: u8,
        id: i32,
        face: i32,
    },
    CharacterRelease {
        slot: u8,
    },
    CharacterSwap {
        a: u8,
        b: u8,
    },
    /// Load picture `file` of archive `archive` into surface `surface`.
    Picture {
        surface: i32,
        archive: i32,
        file: i32,
    },
    PictureRelease {
        surface: i32,
    },
    /// Play track `track` of `bgm.mpk`.
    Bgm {
        track: i32,
        looped: bool,
    },
    BgmStop,
    /// Play sound effect `id` of `se.mpk` on `channel`.
    Se {
        channel: u8,
        id: i32,
        looped: bool,
    },
    SeStop {
        channel: u8,
    },
    /// A system sound effect (cursor, confirm).
    SystemSe {
        id: i32,
    },
    /// Play voice `file` of `voice.mpk` on `channel`.
    Voice {
        channel: u8,
        file: i32,
    },
    VoiceStop {
        channel: u8,
    },
    /// Play movie `id`: the id-th file of `movie/<resolution>/` in name order. Until the
    /// host reports its end ([`Input::movie`] back to `None`), scripts that wait for it wait.
    Movie {
        id: i32,
        mode: u8,
        view: u8,
        cancelable: bool,
    },
    MovieStop,
    /// The scripts wait for storage (with [`crate::Vm::set_host_storage`] on): do what the
    /// request says, then answer with [`crate::Vm::storage_done`].
    Storage(StorageRequest),
    /// A slot was written: capture its thumbnail from the screen shown (`Game.exe` 0x44B230,
    /// 240x135). With `icon`, the game shows its save icon for 150 frames (0x2EE56E4).
    SlotWritten {
        kind: SaveKind,
        slot: u8,
        icon: bool,
    },
    /// A TIP was unlocked and the settings ask to announce it (`Game.exe` 0x451260); its
    /// name is in the table of [`crate::Vm::tips_table`].
    TipUnlocked {
        tip: u16,
    },
    /// A screen of the game interface the presentation layer draws (system menu, save
    /// menu, backlog, phone, tips...): the instruction and its first operand.
    Screen {
        op: Op,
        kind: u8,
    },
}
