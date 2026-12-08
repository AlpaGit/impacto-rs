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
use sg0_audio::{Channel, ConfigVolumes, Controller, Levels, LipSyncTable, ScriptVolumes};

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
}

impl Wait {
    /// Index in [`Sound::waiting`]: the music, three effects, three voices.
    fn slot(self) -> usize {
        match self {
            Self::Bgm { .. } => 0,
            Self::Se { n, .. } => 1 + usize::from(n),
            Self::Voice { n, .. } => 4 + usize::from(n),
        }
    }

    fn archive(self) -> Archive {
        match self {
            Self::Bgm { .. } => Archive::BGM,
            Self::Se { .. } => Archive::SE,
            Self::Voice { .. } => Archive::VOICE,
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
    waiting: [Option<(Wait, u32)>; 7],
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
            waiting: [None; 7],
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
            VmEvent::SoundReset => {
                self.waiting = [None; 7];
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
        }
        true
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
}
