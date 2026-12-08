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
    /// Where the movie started by [`VmEvent::Movie`] is, from its first decoded frame;
    /// `None` before that (the scripts wait for the first frame) and again once it has
    /// ended, which ends it for the scripts. A movie the host cannot play: report one
    /// position, then `None`.
    pub movie: Option<MoviePosition>,
    /// Fast forward is held, besides the pad's L1 and Ctrl ([`Vm::skipping`]).
    ///
    /// [`Vm::skipping`]: crate::Vm::skipping
    pub skip: bool,
    /// The HUD's buttons under the pointer, [`hud`] bits, as the last HUD draw registered
    /// them (hit layer 6, `Game.exe` 0x4B1210): a click there presses the button instead of
    /// advancing.
    pub hud_hover: u8,
    /// Keyboard actions held, bit `n` for action `n` of the game's key table (0x197A350,
    /// [`KEY_ACTIONS`] actions of up to 8 keys each; 0x46AFD0).
    pub keys_held: u128,
    /// Keyboard actions pressed this frame (0x46B010). A script's test that sees one takes
    /// it for the rest of the frame, as the game clears the action's keys (0x46B04B).
    pub keys_pressed: u128,
    /// Mouse buttons pressed this frame (0x32FC7A0): bit 0 primary, 1 secondary, 2 middle.
    pub mouse_pressed: u8,
    /// Mouse wheel notches this frame, positive away from the user (0x32FC7E0).
    pub wheel: i32,
    /// A picture the VM asked for ([`VmEvent::Background`], [`VmEvent::Character`],
    /// [`VmEvent::Picture`]) is still on its way. The instruction that asked holds its
    /// thread until it is in, as the game's do while they read and decode the file
    /// (`Game.exe` 0x4844D0, 0x485030, 0x47AF80), so the scripts show nothing half loaded.
    /// A host that loads at once leaves it false: the load then takes one frame.
    pub loading: bool,
    /// Voices still playing, bit `n` for voice channel `n`, the page of the line that asked
    /// for it ([`Line::voice`]): auto mode waits for the voice to end (`MesMain`, 0x47CA88).
    pub voices: u8,
}

/// Bits of [`Input::hud_hover`].
pub mod hud {
    /// SKIP (hit layer 6, index 0).
    pub const SKIP: u8 = 1;
    /// AUTO (6, 1).
    pub const AUTO: u8 = 2;
    /// The phone (6, 10).
    pub const PHONE: u8 = 4;
}

/// Keyboard actions of the game's key table (0x197A350, 0x20 bytes each, 0x6400 bytes
/// cleared by 0x46B0C0).
pub const KEY_ACTIONS: usize = 100;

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
    /// Voice file in `voice.mpk`, played on voice channel `page` (`Game.exe` gives page 0
    /// voice channel 0, 0x4646D2). `None` also when the settings turn the speaker's voice
    /// off.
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
    /// Play track `track` of `bgm.mpk` (`BGMplay`, `Game.exe` 0x480A40): `mode` is the
    /// instruction's byte (0 once, 1 and 2 looping, 3 and 4 a crossfade once or looping),
    /// `fade` the frames of `$W[2190]` the instruction took. Not sent for the track already
    /// asked for.
    Bgm {
        track: i32,
        mode: u8,
        fade: i32,
    },
    /// Stop the music (`BGMstop`, 0x480D30; also `BGMplay` with a track past 9999): fading
    /// over `fade` frames (0 for the player's default), or, despite its name, with
    /// `immediate` letting the track stop looping and play to the end of its file
    /// (0x4868D0).
    BgmStop {
        immediate: bool,
        fade: i32,
    },
    /// Play sound effect `id` of `se.mpk` on `channel` (`SEplay`, 0x480E30), fading in over
    /// `fade` frames; with `prepare`, load it paused until [`VmEvent::SeResume`]. Not sent
    /// for a loop the channel already plays.
    Se {
        channel: u8,
        id: i32,
        looped: bool,
        prepare: bool,
        fade: i32,
    },
    /// Start the effect prepared on `channel`.
    SeResume {
        channel: u8,
    },
    /// Stop effects (`SEstop`, 0x481080), `channel` as the script gives it: 0 to 2 fade that
    /// channel out over `fade` frames, 10 to 12 let channel `channel - 10` stop looping and
    /// play out (0x486A30), 255 stops all three.
    SeStop {
        channel: u8,
        fade: i32,
    },
    /// Pause or resume every sound (`SNDpause`, 0x482230).
    SoundPause(bool),
    /// Every channel back to rest (`ResetSoundAll`, 0x488F90).
    SoundReset,
    /// A movie starts (`PlayMovie`, 0x47DDCB): the voice players stop dead (0x4C7AF0), and
    /// the effect players too when `effects` (flag 2488 keeps them otherwise). No fade.
    SoundCut {
        effects: bool,
    },
    /// A system sound effect (cursor, confirm).
    SystemSe {
        id: i32,
    },
    /// Play voice `file` of `voice.mpk` on voice channel `channel` (`VoicePlay`,
    /// 0x481D80).
    Voice {
        channel: u8,
        file: i32,
        looped: bool,
    },
    /// Stop voice channel `channel`, fading over `fade` frames (`VoiceStop`, 0x481E20).
    VoiceStop {
        channel: u8,
        fade: i32,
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
    /// A line enters the backlog (`Game.exe` 0x468230): once its page is committed, or
    /// from `SetRevMes` ([`crate::backlog`]). `voice` is the line's voice operand,
    /// `character` its speaker for the voice (capped at 31; 0 without a voice).
    Backlog {
        text: Text<'a>,
        voice: Option<i32>,
        character: i32,
    },
    /// The choice picked enters the backlog (0x468620), laid out as a choice.
    BacklogChoice {
        text: Text<'a>,
    },
    /// `ScreenChange` (10:40, `Game.exe` 0x483200): full screen and window swap places
    /// (the system menu's item); the game flips 0x2EE5384 and applies it (0x4906F0).
    ScreenChange,
    /// `ExitGame` (10:41, 0x483220): the game closes its window (0x490550); the script
    /// halts after it.
    Exit,
    /// A screen of the game interface the presentation layer draws (system menu, save
    /// menu, backlog, phone, tips...): the instruction and its first operand.
    Screen {
        op: Op,
        kind: u8,
    },
}
