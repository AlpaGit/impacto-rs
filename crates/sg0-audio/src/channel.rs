//! The ten sound channels of `Game.exe`.

/// A channel, in the order `Game.exe` creates its XAudio2 voices (0x487090): three sound
/// effect channels, three voice channels, the backlog's voice replay, three music channels.
///
/// impacto adds four "system sound effect" channels (`AC_SSE0..3`); SG0 on PC has none: its
/// `SSEplay` is a stub (`Game.exe` 0x481380 calls 0x489c20, a bare `ret`) and no menu code
/// plays a sound, so the PC version has no system sound effects at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Channel {
    Se0,
    Se1,
    Se2,
    Voice0,
    Voice1,
    Voice2,
    /// The backlog replays voices here.
    Rev,
    Bgm0,
    Bgm1,
    /// Only `BGMduelPlay` uses it, which SG0 never starts (its scripts only restore it from
    /// a save): it stays silent.
    Bgm2,
}

/// What a channel plays, which decides its volume formula.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Se,
    Voice,
    Bgm,
}

impl Channel {
    pub const COUNT: usize = 10;

    pub const ALL: [Self; Self::COUNT] = [
        Self::Se0,
        Self::Se1,
        Self::Se2,
        Self::Voice0,
        Self::Voice1,
        Self::Voice2,
        Self::Rev,
        Self::Bgm0,
        Self::Bgm1,
        Self::Bgm2,
    ];

    /// Index in [`Self::ALL`], `Game.exe`'s channel number.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Sound effect channel `n` of the scripts' `SEplay(n, ...)`.
    pub const fn se(n: u8) -> Option<Self> {
        match n {
            0 => Some(Self::Se0),
            1 => Some(Self::Se1),
            2 => Some(Self::Se2),
            _ => None,
        }
    }

    /// Voice channel `n` of the scripts' `VoicePlay(n, ...)` and of dialogue pages.
    pub const fn voice(n: u8) -> Option<Self> {
        match n {
            0 => Some(Self::Voice0),
            1 => Some(Self::Voice1),
            2 => Some(Self::Voice2),
            _ => None,
        }
    }

    pub const fn group(self) -> Group {
        match self {
            Self::Se0 | Self::Se1 | Self::Se2 => Group::Se,
            Self::Voice0 | Self::Voice1 | Self::Voice2 | Self::Rev => Group::Voice,
            Self::Bgm0 | Self::Bgm1 | Self::Bgm2 => Group::Bgm,
        }
    }

    /// `SNDpause` holds every channel but these two (`Game.exe` 0x488a73 skips channels 6
    /// and 7). Music on [`Self::Bgm1`], where a crossfade moves it, is held too: the game
    /// does so.
    pub(crate) const fn follows_sound_pause(self) -> bool {
        !matches!(self, Self::Rev | Self::Bgm0)
    }
}
