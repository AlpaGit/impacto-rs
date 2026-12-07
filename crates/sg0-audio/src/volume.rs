//! Volumes as `Game.exe` computes them, once per frame (0x487a50).
//!
//! Everything is integer arithmetic on the game's scale, where 128 is unity gain: the player's
//! settings (0..128), the volumes the scripts write (0..100) and each character's voice volume
//! (0..128) combine into a channel volume of 0..128, which becomes the linear gain
//! `volume / 128` (0x489830, constant 0.0078125 at 0x54944c). It is not a decibel curve.
//!
//! At the default settings (64) a sound effect plays at 0.5, a voice at 0.5 and music at 0.25:
//! music has half the weight of the other groups (`* 50` instead of `* 100`). impacto plays
//! effects at `SW_SEVOL / 100 * 0.3` and everything else at full volume.

use crate::channel::{Channel, Group};

/// The highest channel volume, unity gain.
pub const UNITY: u32 = 128;

/// The player's sound settings, as the config menu stores them (`Game.exe` 0x452e10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigVolumes {
    /// 0..=128, default 64.
    pub bgm: u8,
    /// 0..=128, default 64. Applies to the three sound effect channels.
    pub se: u8,
    /// 0..=128, default 64.
    pub voice: u8,
    /// Music drops to 85 % while a voice plays (default on).
    pub duck_bgm: bool,
}

impl Default for ConfigVolumes {
    /// The game's defaults (`Game.exe` 0x4527b0).
    fn default() -> Self {
        Self {
            bgm: 64,
            se: 64,
            voice: 64,
            duck_bgm: true,
        }
    }
}

/// The volumes the scripts write, 0..=100 (`Game.exe` clamps them to 100).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScriptVolumes {
    /// `SW_BGMVOL`, `$W[4314]`.
    pub bgm: u8,
    /// `SW_SEVOL`, `$W[4315..=4317]`, one per sound effect channel.
    pub se: [u8; 3],
    /// `$W[4324..=4326]`, one per voice channel.
    pub voice: [u8; 3],
}

impl Default for ScriptVolumes {
    fn default() -> Self {
        Self {
            bgm: 100,
            se: [100; 3],
            voice: [100; 3],
        }
    }
}

/// Everything the volumes depend on, sent to the mixer whenever it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Levels {
    pub config: ConfigVolumes,
    pub script: ScriptVolumes,
    /// Volume of the character speaking on each voice channel, then on [`Channel::Rev`]:
    /// the config's volume for that character (0..=128, default 128), 0 when the player
    /// muted them. `Game.exe` reads it through `SW_CHARACTERIDMAPPING`; a channel with no
    /// speaker (character 0x20) is silent there, so pass 0.
    pub character: [u8; 4],
    /// `SW_GAMESTATE` is not 0. Outside the game (title), `Game.exe` keeps the last "a voice
    /// plays" state for ducking instead of updating it (0x487a7d).
    pub in_game: bool,
}

impl Default for Levels {
    fn default() -> Self {
        Self {
            config: ConfigVolumes::default(),
            script: ScriptVolumes::default(),
            character: [128; 4],
            in_game: true,
        }
    }
}

impl Levels {
    /// The volume of every channel, 0..=128, for one frame.
    ///
    /// `voice_playing`: a voice plays on [`Channel::Voice0`] to [`Channel::Voice2`], which
    /// ducks the music.
    pub fn targets(&self, voice_playing: bool) -> [u32; Channel::COUNT] {
        let config = self.config;
        let script = self.script;
        let script_se = script.se.map(|v| u32::from(v.min(100)));
        let script_voice = script.voice.map(|v| u32::from(v.min(100)));

        let mut bgm = u32::from(script.bgm.min(100)) * u32::from(config.bgm) * 50 / 10_000;
        if voice_playing && config.voice != 0 && config.duck_bgm {
            bgm = bgm * 85 / 100;
        }
        // impacto has a dead second ducking factor of 40 % under a flag Game.exe never sets
        // (0x2ee70e4, read once at 0x487c8c and never written): left out.
        let character = |slot: usize| {
            u32::from(self.character[slot].min(128)) * u32::from(config.voice) * 100 / 12_800
        };

        let mut out = [0; Channel::COUNT];
        for channel in Channel::ALL {
            out[channel.index()] = match channel {
                Channel::Se0 | Channel::Se1 | Channel::Se2 => {
                    script_se[channel.index()] * u32::from(config.se) * 100 / 10_000
                }
                Channel::Voice0 | Channel::Voice1 | Channel::Voice2 => {
                    let slot = channel.index() - Channel::Voice0.index();
                    script_voice[slot] * character(slot) / 100
                }
                Channel::Rev => character(3),
                Channel::Bgm0 | Channel::Bgm1 => bgm,
                // Only the duel mode, which SG0 never starts, gives it a volume.
                Channel::Bgm2 => 0,
            };
        }
        out
    }
}

/// Linear gain of a channel volume: `min(volume, 128) / 128` (`Game.exe` 0x489830).
pub fn gain(volume: u32) -> f32 {
    // Lossless: at most 128.
    volume.min(UNITY) as f32 / UNITY as f32
}

/// Fade length when a request replaces or stops a sound without one: 16 frames, from the
/// game's `volume << 12` step in 16.16 fixed point (0x48848c).
pub const DEFAULT_FADE_FRAMES: u32 = 16;

impl Group {
    /// Explicit fade-outs of sound effects and voices drop at least one volume step per
    /// frame (`SEstop` 0x481080, `VoiceStop` 0x481e20); music has no floor (`BGMstop`).
    pub(crate) const fn min_fade_step(self) -> u32 {
        match self {
            Self::Se | Self::Voice => 0x1_0000,
            Self::Bgm => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_give_half_gain_and_music_a_quarter() {
        let targets = Levels::default().targets(false);
        assert_eq!(targets[Channel::Se0.index()], 64);
        assert_eq!(targets[Channel::Voice1.index()], 64);
        assert_eq!(targets[Channel::Rev.index()], 64);
        assert_eq!(targets[Channel::Bgm0.index()], 32);
        assert_eq!(targets[Channel::Bgm2.index()], 0);
        assert_eq!(gain(64), 0.5);
        assert_eq!(gain(200), 1.0);
    }

    #[test]
    fn script_and_character_volumes_scale_with_integer_truncation() {
        let mut levels = Levels {
            config: ConfigVolumes {
                bgm: 128,
                se: 100,
                voice: 90,
                duck_bgm: true,
            },
            ..Levels::default()
        };
        levels.script.bgm = 30;
        levels.script.se = [50, 30, 101];
        levels.script.voice = [100, 0, 30];
        levels.character = [128, 128, 77, 0];
        let t = levels.targets(false);
        // 30 * 128 * 50 / 10000 = 19.2
        assert_eq!(t[Channel::Bgm0.index()], 19);
        assert_eq!(t[Channel::Bgm1.index()], 19);
        // 50 * 100 * 100 / 10000; values above 100 are clamped.
        assert_eq!(t[Channel::Se0.index()], 50);
        assert_eq!(t[Channel::Se2.index()], 100);
        // 128 * 90 * 100 / 12800 = 90
        assert_eq!(t[Channel::Voice0.index()], 90);
        assert_eq!(t[Channel::Voice1.index()], 0);
        // 77 * 90 * 100 / 12800 = 54.1, then 54 * 30 / 100 = 16.2
        assert_eq!(t[Channel::Voice2.index()], 16);
        assert_eq!(t[Channel::Rev.index()], 0);
    }

    #[test]
    fn a_voice_ducks_the_music_to_85_percent_when_enabled() {
        let mut levels = Levels::default();
        levels.config.bgm = 128;
        assert_eq!(levels.targets(true)[Channel::Bgm0.index()], 54);
        levels.config.duck_bgm = false;
        assert_eq!(levels.targets(true)[Channel::Bgm0.index()], 64);
        levels.config.duck_bgm = true;
        levels.config.voice = 0;
        assert_eq!(levels.targets(true)[Channel::Bgm0.index()], 64);
    }
}
