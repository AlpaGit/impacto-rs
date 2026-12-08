//! The game's sound through `sg0-audio`: the VM's sound events become requests for the Ogg
//! files, played by the [`Controller`] once they have arrived, with the volumes the scripts
//! and the player set.
//!
//! Sources answer later, while `Game.exe` reads a sound at once: each channel remembers the
//! request it waits for, and a file that arrives after its channel was stopped or given
//! another sound is dropped.

use std::sync::Arc;

use impacto_vm::save::config;
use impacto_vm::{Vm, VmEvent, vars};
use sg0_audio::{Channel, ConfigVolumes, Controller, Fade, Levels, LipSyncTable, ScriptVolumes};
use sg0_menus::extras::MusicStatus;

use crate::assets::{Archive, FileId, Request};

/// `SW_BGMVOL`, the sound effect channels' `SW_SEVOL`, the voice channels' volumes
/// (`sg0_audio::ScriptVolumes`).
const SW_BGMVOL: usize = 4314;
const SW_SEVOL: usize = 4315;
const SW_VOICEVOL: usize = 4324;

/// A request waiting for its file, by what it plays on, with the instruction's operands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wait {
    Bgm {
        mode: u8,
        fade: u32,
    },
    Se {
        n: u8,
        looped: bool,
        prepare: bool,
        fade: u32,
    },
    Voice {
        n: u8,
        looped: bool,
    },
    /// The extras' music player, on the music channel.
    Music {
        looped: bool,
    },
    /// A voice the backlog replays.
    Rev,
    /// The phone's ringtone picker, on the secondary BGM channel (`Game.exe` `[0xDDE0F0]`).
    Ring,
}

impl Wait {
    /// Index in [`Sound::waiting`]: the music, three effects, three voices, the backlog's
    /// voice, and the phone's ringtone.
    fn slot(self) -> usize {
        match self {
            Self::Bgm { .. } | Self::Music { .. } => 0,
            Self::Se { n, .. } => 1 + usize::from(n),
            Self::Voice { n, .. } => 4 + usize::from(n),
            Self::Rev => 7,
            Self::Ring => 8,
        }
    }

    fn archive(self) -> Archive {
        match self {
            Self::Bgm { .. } | Self::Music { .. } | Self::Ring => Archive::BGM,
            Self::Se { .. } => Archive::SE,
            Self::Voice { .. } | Self::Rev => Archive::VOICE,
        }
    }
}

/// Frames of a fade the VM gives; negative ones count as none.
fn frames(fade: i32) -> u32 {
    u32::try_from(fade).unwrap_or(0)
}

/// The sound side of the scene.
pub struct Sound {
    controller: Controller,
    /// `wavtable.dat`, once loaded: the mouths of the characters speaking.
    table: Option<LipSyncTable>,
    /// The request each slot of [`Wait::slot`] waits for, with its file.
    waiting: [Option<(Wait, u32)>; 9],
    /// The character speaking on each voice channel, then on the backlog's; [`NO_SPEAKER`]
    /// before any line.
    speakers: [i32; 4],
}

/// A voice channel nobody spoke on (`Game.exe` 0x487A50 leaves it silent).
const NO_SPEAKER: i32 = 0x20;

impl Sound {
    pub fn new(controller: Controller) -> Self {
        Self {
            controller,
            table: None,
            waiting: [None; 9],
            speakers: [NO_SPEAKER; 4],
        }
    }

    /// Reacts to a sound event of the VM; `request` asks for a file.
    pub fn handle(&mut self, event: &VmEvent<'_>, mut request: impl FnMut(Request)) {
        let mut want = |sound: &mut Self, wait: Wait, file: i32| {
            let Ok(file) = u32::try_from(file) else {
                return;
            };
            sound.waiting[wait.slot()] = Some((wait, file));
            request(Request::Bytes(wait.archive(), FileId(file)));
        };
        // The VM already applies the game's rules on what to ignore (the track asked for,
        // a loop already playing, ids past 9999): every request here plays.
        match *event {
            VmEvent::Bgm { track, mode, fade } => {
                let fade = frames(fade);
                want(self, Wait::Bgm { mode, fade }, track);
            }
            VmEvent::BgmStop { immediate, fade } => {
                self.waiting[0] = None;
                self.controller.stop_bgm(frames(fade), immediate);
            }
            VmEvent::Se {
                channel,
                id,
                looped,
                prepare,
                fade,
            } if channel < 3 => {
                let fade = frames(fade);
                let wait = Wait::Se {
                    n: channel,
                    looped,
                    prepare,
                    fade,
                };
                want(self, wait, id);
            }
            // A prepared effect still loading starts as soon as it arrives.
            VmEvent::SeResume { channel } if channel < 3 => {
                let slot = 1 + usize::from(channel);
                match &mut self.waiting[slot] {
                    Some((Wait::Se { prepare, .. }, _)) => *prepare = false,
                    _ => self.controller.resume_se(channel),
                }
            }
            VmEvent::SeStop { channel, fade } => {
                let stopped = match channel {
                    0..=2 => channel..=channel,
                    10..=12 => channel - 10..=channel - 10,
                    255 => 0..=2,
                    _ => return,
                };
                for n in stopped {
                    self.waiting[1 + usize::from(n)] = None;
                }
                self.controller.stop_se(channel, frames(fade));
            }
            VmEvent::Voice {
                channel,
                file,
                looped,
            } if channel < 3 => {
                want(self, Wait::Voice { n: channel, looped }, file);
            }
            VmEvent::VoiceStop { channel, fade } if channel < 3 => {
                self.waiting[4 + usize::from(channel)] = None;
                self.controller.stop_voice(channel, frames(fade));
            }
            // The voice of a line plays on the voice channel of its page.
            VmEvent::Line(line) => {
                if let (Some(file), true) = (line.voice, line.page < 3) {
                    self.speakers[usize::from(line.page)] = line.character;
                    let wait = Wait::Voice {
                        n: line.page,
                        looped: false,
                    };
                    want(self, wait, file);
                }
            }
            VmEvent::SoundPause(paused) => self.controller.pause_sound(paused),
            // A movie starts (0x47DDCB): the voices stop dead, and the effects unless the
            // scripts keep them; their files on the way are dropped.
            VmEvent::SoundCut { effects } => {
                for n in 0..3u8 {
                    self.waiting[Wait::Voice { n, looped: false }.slot()] = None;
                    if let Some(voice) = Channel::voice(n) {
                        self.controller.cut(voice);
                    }
                    if effects {
                        let effect = Wait::Se {
                            n,
                            looped: false,
                            prepare: false,
                            fade: 0,
                        };
                        self.waiting[effect.slot()] = None;
                        if let Some(se) = Channel::se(n) {
                            self.controller.cut(se);
                        }
                    }
                }
            }
            VmEvent::SoundReset => {
                self.waiting = [None; 9];
                self.controller.reset();
            }
            _ => {}
        }
    }

    /// The file of `archive` asked for arrived: plays it if its channel still wants it.
    /// Returns whether it was one of the sound's requests.
    pub fn loaded(&mut self, archive: Archive, file: u32, bytes: Vec<u8>) -> bool {
        let Some(slot) = self
            .waiting
            .iter()
            .position(|w| matches!(w, Some((wait, f)) if wait.archive() == archive && *f == file))
        else {
            return matches!(archive, Archive::BGM | Archive::SE | Archive::VOICE);
        };
        let Some((wait, _)) = self.waiting[slot].take() else {
            return true;
        };
        // The decoder keeps the compressed file, shared with the decoding thread: one copy
        // into the shared buffer, once per sound played.
        let load = move || match sg0_audio::Sound::vorbis(file, Arc::from(bytes)) {
            Ok(sound) => Some(sound),
            Err(error) => {
                tracing::warn!(?archive, file, %error, "sound not played");
                None
            }
        };
        tracing::debug!(?wait, file, "sound");
        match wait {
            Wait::Bgm { mode, fade } => self.controller.play_bgm(file, mode, fade, load),
            Wait::Se {
                n,
                looped,
                prepare,
                fade,
            } => self
                .controller
                .play_se(n, file, looped, prepare, fade, load),
            Wait::Voice { n, looped } => self.controller.play_voice(n, file, looped, load),
            Wait::Rev => self.controller.play_backlog_voice(file, load),
            Wait::Music { looped } => {
                if let Some(sound) = load() {
                    let channel = self.controller.bgm_channel();
                    self.controller.play(channel, file, sound, looped, 0, false);
                }
            }
            Wait::Ring => {
                if let Some(sound) = load() {
                    let channel = self.ring_channel();
                    self.controller.play(channel, file, sound, true, 0, false);
                }
            }
        }
        true
    }

    /// The backlog replays `voice`, spoken by `character`, whose voice volume it takes
    /// (`Game.exe` 0x465194).
    pub fn play_backlog_voice(
        &mut self,
        voice: u32,
        character: u32,
        mut request: impl FnMut(Request),
    ) {
        self.speakers[3] = i32::try_from(character).unwrap_or(NO_SPEAKER);
        self.waiting[Wait::Rev.slot()] = Some((Wait::Rev, voice));
        request(Request::Bytes(Archive::VOICE, FileId(voice)));
    }

    /// `MesRev(5)`: the backlog's voice stops (`Game.exe` 0x47CF41 sets its request to
    /// -1).
    pub fn stop_backlog_voice(&mut self) {
        self.waiting[Wait::Rev.slot()] = None;
        self.controller.stop(Channel::Rev, Fade::Default);
    }

    /// Stops all playing and pending voice channels (dialogue voices and backlog replay),
    /// without disturbing BGM or sound effects. Used when switching the active voice language.
    pub fn stop_voices(&mut self) {
        for n in 0..3u8 {
            self.waiting[Wait::Voice { n, looped: false }.slot()] = None;
            if let Some(voice) = Channel::voice(n) {
                self.controller.cut(voice);
            }
        }
        self.waiting[Wait::Rev.slot()] = None;
        self.controller.cut(Channel::Rev);
    }

    /// The secondary BGM channel (`Game.exe` `[0xDDE0F0]`), opposite the active BGM channel.
    fn ring_channel(&self) -> Channel {
        if self.controller.bgm_channel() == Channel::Bgm0 {
            Channel::Bgm1
        } else {
            Channel::Bgm0
        }
    }

    /// Plays phone ringtone `id` from `bgm.mpk` looping on the secondary BGM channel
    /// (`Game.exe` `[0xDDE0F0]`).
    pub fn play_ringtone(&mut self, id: u16, mut request: impl FnMut(Request)) {
        let file = u32::from(id);
        self.waiting[Wait::Ring.slot()] = Some((Wait::Ring, file));
        request(Request::Bytes(Archive::BGM, FileId(file)));
    }

    /// Stops the phone ringtone channel with the default 16-frame fade.
    pub fn stop_ringtone(&mut self) {
        self.waiting[Wait::Ring.slot()] = None;
        self.controller.stop(self.ring_channel(), Fade::Default);
    }

    /// Voice channels whose voice still loads or plays, bit `n` for channel `n`
    /// ([`impacto_vm::Input::voices`]): auto mode waits for them (`Game.exe` 0x47CA88).
    pub fn voices(&self) -> u8 {
        (0..3u8).fold(0, |bits, n| {
            let loading = self.waiting[Wait::Voice { n, looped: false }.slot()].is_some();
            let playing = Channel::voice(n).is_some_and(|channel| {
                self.controller.is_playing(channel) || self.controller.is_pending(channel)
            });
            bits | u8::from(loading || playing) << n
        })
    }

    /// The extras' music player plays track `id` of `bgm.mpk`, `looped` or once
    /// (`sg0_menus::extras::MusicChannel::play`): with `after_fade`, what plays fades out
    /// over 64 frames first, else over the channel's usual 16 once the track is in.
    /// Unlike `BGMplay`, the track the channel already plays starts again.
    pub fn play_music(
        &mut self,
        id: u8,
        looped: bool,
        after_fade: bool,
        mut request: impl FnMut(Request),
    ) {
        if after_fade {
            let channel = self.controller.bgm_channel();
            self.controller.stop(channel, Fade::Frames(64));
        }
        let file = u32::from(id);
        self.waiting[0] = Some((Wait::Music { looped }, file));
        request(Request::Bytes(Archive::BGM, FileId(file)));
    }

    /// The extras' music player stops the music: with `fade`, over 32 frames, else over
    /// the usual 16.
    pub fn stop_music(&mut self, fade: bool) {
        self.waiting[0] = None;
        let channel = self.controller.bgm_channel();
        let fade = if fade {
            Fade::Frames(32)
        } else {
            Fade::Default
        };
        self.controller.stop(channel, fade);
    }

    /// The music channel as the extras' player reads it each frame (`Game.exe` 0x42E390).
    /// A track asked for keeps the channel busy until it plays, and the sound before it no
    /// longer counts as ended: the game's request clears that field at once.
    pub fn music_status(&self) -> MusicStatus {
        let channel = self.controller.bgm_channel();
        let busy = self.waiting[0].is_some() || self.controller.is_pending(channel);
        MusicStatus {
            busy,
            playing: self.controller.is_playing(channel),
            ended: !busy && self.controller.is_ended(channel),
            looped: self.controller.has_looped(channel),
        }
    }

    /// A file asked for could not be read: its channel stops waiting.
    pub fn failed(&mut self, archive: Archive, file: u32) {
        if let Some(slot) = self
            .waiting
            .iter()
            .position(|w| matches!(w, Some((wait, f)) if wait.archive() == archive && *f == file))
        {
            self.waiting[slot] = None;
        }
    }

    /// `wavtable.dat` arrived.
    pub fn set_table(&mut self, bytes: Vec<u8>) {
        match LipSyncTable::new(Arc::from(bytes)) {
            Ok(table) => self.table = Some(table),
            Err(error) => tracing::warn!(%error, "wavtable.dat: no lip-sync"),
        }
    }

    /// After a VM frame: the volumes the scripts set, and the sounds the audio thread is
    /// done with.
    pub fn follow(&mut self, vm: &Vm) {
        // Every index here is a constant below `vars::GLOBALS`, so the reads always answer.
        let volume = |i: usize| vm.global(i).unwrap_or(100).clamp(0, 100) as u8;
        // The player's settings, read live as `Game.exe` 0x487A50 reads their globals.
        let bytes = &vm.config().0;
        let [v, o] = [config::VOLUMES, config::OPTIONS];
        let state = vm.global(vars::SW_GAMESTATE).unwrap_or(0);
        // A speaker's own volume, through the scripts' map of characters to settings
        // ($W[2068 + character]), 0 while their voice is off in the game.
        let speaker = |character: i32| {
            if character == NO_SPEAKER {
                return 0;
            }
            let entry = vm.global(vars::SW_VOICEMAP + character.clamp(0, 31) as usize);
            let Some(entry) = entry
                .and_then(|e| usize::try_from(e).ok())
                .filter(|&e| e < 33)
            else {
                return 0;
            };
            let on = bytes[config::VOICE_ON + entry] != 0;
            if state != 0 && !on {
                0
            } else {
                bytes[config::VOICE_VOLUME + entry]
            }
        };
        let levels = Levels {
            config: ConfigVolumes {
                voice: bytes[v + 1],
                bgm: bytes[v + 2],
                se: bytes[v + 3],
                duck_bgm: bytes[o + 5] != 0,
            },
            script: ScriptVolumes {
                bgm: volume(SW_BGMVOL),
                se: std::array::from_fn(|n| volume(SW_SEVOL + n)),
                voice: std::array::from_fn(|n| volume(SW_VOICEVOL + n)),
            },
            character: self.speakers.map(speaker),
            in_game: state != 0,
        };
        self.controller.set_levels(levels);
        self.controller.maintain();
    }

    /// How open the mouth of the voice on voice channel `n` is, 0 (closed) to 2, from
    /// `wavtable.dat` (`Game.exe` 0x486FE0).
    pub fn lip_level(&self, n: usize) -> u8 {
        match (&self.table, Channel::voice(n as u8)) {
            (Some(table), Some(channel)) => self.controller.lip_level(channel, table),
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use impacto_vm::{Line, ScriptId, Text};

    use super::*;

    /// The requests `events` make, in order.
    fn requests(events: &[VmEvent<'_>]) -> Vec<Request> {
        let (controller, _mixer, _decoders) = sg0_audio::engine(48_000);
        let mut sound = Sound::new(controller);
        let mut out = Vec::new();
        for event in events {
            sound.handle(event, |r| out.push(r));
        }
        out
    }

    #[test]
    fn music_effects_and_voices_ask_for_their_files() {
        let text = [0xFF];
        let line = Line {
            page: 1,
            script: ScriptId(16),
            line: 9,
            read: false,
            character: 0,
            voice: Some(5),
            animation: None,
            text: Text::new(&text),
        };
        let asked = requests(&[
            VmEvent::Bgm {
                track: 25,
                mode: 1,
                fade: 0,
            },
            VmEvent::Se {
                channel: 0,
                id: 298,
                looped: false,
                prepare: false,
                fade: 0,
            },
            // No fourth effect channel.
            VmEvent::Se {
                channel: 3,
                id: 12,
                looped: false,
                prepare: false,
                fade: 0,
            },
            VmEvent::Voice {
                channel: 2,
                file: 7,
                looped: false,
            },
            VmEvent::Line(line),
        ]);
        assert_eq!(
            asked,
            [
                Request::Bytes(Archive::BGM, FileId(25)),
                Request::Bytes(Archive::SE, FileId(298)),
                Request::Bytes(Archive::VOICE, FileId(7)),
                Request::Bytes(Archive::VOICE, FileId(5)),
            ]
        );
    }

    #[test]
    fn the_extras_track_keeps_the_music_busy_until_it_arrives() {
        let (controller, _mixer, _decoders) = sg0_audio::engine(48_000);
        let mut sound = Sound::new(controller);
        let mut asked = Vec::new();
        sound.play_music(57, true, false, |r| asked.push(r));
        assert_eq!(asked, [Request::Bytes(Archive::BGM, FileId(57))]);
        let status = sound.music_status();
        assert!(status.busy && !status.ended);
        // The file could not be read: the player is free to go on.
        sound.failed(Archive::BGM, 57);
        assert!(!sound.music_status().busy);
        sound.play_music(58, false, true, |_| {});
        sound.stop_music(true);
        assert_eq!(sound.music_status(), MusicStatus::default());
    }

    #[test]
    fn stop_voices_clears_voice_and_backlog_waits_without_touching_bgm_or_se() {
        let (controller, _mixer, _decoders) = sg0_audio::engine(48_000);
        let mut sound = Sound::new(controller);
        let mut asked = Vec::new();
        sound.handle(
            &VmEvent::Bgm {
                track: 10,
                mode: 1,
                fade: 0,
            },
            |r| asked.push(r),
        );
        sound.handle(
            &VmEvent::Se {
                channel: 0,
                id: 20,
                looped: false,
                prepare: false,
                fade: 0,
            },
            |r| asked.push(r),
        );
        sound.handle(
            &VmEvent::Voice {
                channel: 0,
                file: 100,
                looped: false,
            },
            |r| asked.push(r),
        );
        sound.play_backlog_voice(101, 0, |r| asked.push(r));
        assert_eq!(sound.voices(), 1);
        assert!(sound.music_status().busy);

        sound.stop_voices();
        assert_eq!(sound.voices(), 0, "dialogue voices cleared");
        assert!(
            sound.waiting[Wait::Rev.slot()].is_none(),
            "backlog voice cleared"
        );
        assert!(sound.music_status().busy, "BGM stays untouched");
        assert!(sound.waiting[1].is_some(), "SE stays untouched");
    }
}
