//! The game side of the mixer: the sound instructions of `Game.exe`, turned into commands
//! for the audio thread, and what the audio thread reports back.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;

use rtrb::{Consumer, Producer, RingBuffer};

use crate::channel::{Channel, Group};
use crate::mixer::{Mixer, STATE_ENDED, STATE_IDLE, STATE_PLAYING};
use crate::sound::{Feeder, Reader, Sound};
use crate::volume::{DEFAULT_FADE_FRAMES, Levels};
use crate::wavtable::LipSyncTable;

/// Commands in flight to the audio thread. A frame sends a handful; the queue only fills up
/// if the audio thread stalls.
const COMMAND_CAPACITY: usize = 256;
/// Sounds in flight back to the game thread: at most two per channel per command.
const RETIRED_CAPACITY: usize = 2 * COMMAND_CAPACITY + 2 * Channel::COUNT;

pub(crate) enum Command {
    Play {
        channel: Channel,
        sound: Box<Reader>,
        /// Fade-in length in game frames, 0 for none.
        fade_in: u32,
        /// Start paused until [`Command::Resume`].
        hold: bool,
        /// Fade this channel out over `fade_in` frames when the sound starts.
        crossfade_from: Option<Channel>,
    },
    Stop {
        channel: Channel,
        fade: Fade,
    },
    Resume {
        channel: Channel,
    },
    /// Let the sound play to the end of its file instead of looping.
    EndLoop {
        channel: Channel,
    },
    /// Silence the sound at once and drop the channel's request.
    Cut {
        channel: Channel,
    },
    PauseAll(bool),
    Levels(Levels),
    Reset,
}

/// How a sound stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fade {
    /// The game's fade when nothing else is asked: 16 frames.
    Default,
    /// Over this many game frames (0 behaves as [`Fade::Default`]).
    Frames(u32),
    /// At once.
    Immediate,
}

/// What the audio thread hands back to be freed on the game thread.
pub(crate) type Retired = Box<Reader>;

/// What each channel plays, written by the audio thread after every block.
pub(crate) struct Shared {
    pub(crate) channels: [ChannelShared; Channel::COUNT],
}

#[derive(Default)]
pub(crate) struct ChannelShared {
    pub(crate) state: AtomicU8,
    pub(crate) file: AtomicU32,
    pub(crate) played: AtomicU64,
    /// Frames of the file, 0 when unknown.
    pub(crate) frames: AtomicU64,
    pub(crate) rate: AtomicU32,
    /// `f32` bits.
    pub(crate) rms: AtomicU32,
}

/// Creates the three parts of the sound system: the [`Controller`] stays with the game, the
/// [`Mixer`] goes to the audio thread (or stays in the web worker) and renders at
/// `output_rate` frames per second, the [`Decoders`] decode for it on a thread of their own
/// ([`Decoders::spawn`]) or wherever [`Decoders::pump`] is called.
pub fn engine(output_rate: u32) -> (Controller, Mixer, Decoders) {
    let (command_tx, command_rx) = RingBuffer::new(COMMAND_CAPACITY);
    let (retired_tx, retired_rx) = RingBuffer::new(RETIRED_CAPACITY);
    // Shared between the game and the audio thread.
    let shared = Arc::new(Shared {
        channels: Default::default(),
    });
    let mixer = Mixer::new(output_rate, command_rx, retired_tx, Arc::clone(&shared));
    let (feeder_tx, feeder_rx) = mpsc::channel();
    let controller = Controller {
        commands: command_tx,
        retired: retired_rx,
        feeders: feeder_tx,
        shared,
        requested: [None; Channel::COUNT],
        bgm: Channel::Bgm0,
        levels: None,
    };
    let decoders = Decoders {
        incoming: feeder_rx,
        active: Vec::new(),
    };
    (controller, mixer, decoders)
}

/// Decodes the sounds playing, ahead of the mixer.
pub struct Decoders {
    incoming: mpsc::Receiver<Feeder>,
    active: Vec<Feeder>,
}

/// How often the decoder thread tops up the rings: they hold 170 ms.
#[cfg(not(target_arch = "wasm32"))]
const DECODE_PERIOD: std::time::Duration = std::time::Duration::from_millis(10);

impl Decoders {
    /// Decodes until every playing sound's ring is full; forgets the sounds that ended or
    /// that the mixer let go. On the web, call it before each
    /// [`Mixer::render_interleaved`].
    pub fn pump(&mut self) {
        self.active.extend(self.incoming.try_iter());
        self.fill();
    }

    fn fill(&mut self) {
        for feeder in &mut self.active {
            if let Err(error) = feeder.fill() {
                tracing::warn!(%error, "sound stopped: decoding failed");
            }
        }
        self.active.retain(Feeder::is_active);
    }

    /// Runs the decoders on a thread of their own, until the [`Controller`] is dropped and
    /// the last sound ends.
    ///
    /// # Errors
    /// The system's, when it cannot start a thread.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn spawn(mut self) -> std::io::Result<std::thread::JoinHandle<()>> {
        std::thread::Builder::new()
            .name("sg0-audio-decoder".into())
            .spawn(move || {
                loop {
                    self.fill();
                    match self.incoming.recv_timeout(DECODE_PERIOD) {
                        Ok(feeder) => self.active.push(feeder),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            if self.active.is_empty() {
                                return;
                            }
                            std::thread::sleep(DECODE_PERIOD);
                        }
                    }
                }
            })
    }
}

/// The game's sound instructions, with `Game.exe`'s rules: which channel plays, when a
/// request is ignored, how sounds fade.
///
/// Sounds are loaded through a closure, called only when the request goes through: an
/// unchanged track is not read again.
pub struct Controller {
    commands: Producer<Command>,
    retired: Consumer<Retired>,
    feeders: mpsc::Sender<Feeder>,
    shared: Arc<Shared>,
    /// File requested on each channel (`+0x00` of Game.exe's channel records).
    requested: [Option<u32>; Channel::COUNT],
    /// The music channel in use, [`Channel::Bgm0`] or [`Channel::Bgm1`]: crossfades swap
    /// them (`Game.exe` 0xdde0ec).
    bgm: Channel,
    levels: Option<Levels>,
}

impl Controller {
    /// `BGMplay`: plays track `track` of `bgm.mpk` (`Game.exe` 0x480a40).
    ///
    /// `mode` is the instruction's first byte: 0 plays once, 1 and 2 loop, 3 and 4 crossfade
    /// from the music playing (3 once, 4 looping). `fade` is `SW_BGMFADE` (`$W[2190]`), in
    /// frames, 0 for none: the crossfade length (16 frames by default), else a fade-in.
    pub fn play_bgm(
        &mut self,
        track: u32,
        mode: u8,
        fade: u32,
        load: impl FnOnce() -> Option<Sound>,
    ) {
        self.maintain();
        if track > 9999 {
            // The game's way of stopping the music from BGMplay.
            self.requested[self.bgm.index()] = None;
            self.send(Command::Stop {
                channel: self.bgm,
                fade: Fade::Default,
            });
            return;
        }
        if self.requested[self.bgm.index()] == Some(track) {
            return;
        }
        let crossfade = matches!(mode, 3 | 4) && self.state(self.bgm) != STATE_IDLE;
        let Some(sound) = load() else { return };
        if crossfade {
            let frames = if fade != 0 { fade } else { DEFAULT_FADE_FRAMES };
            let old = self.bgm;
            self.bgm = if old == Channel::Bgm0 {
                Channel::Bgm1
            } else {
                Channel::Bgm0
            };
            self.requested[old.index()] = None;
            self.requested[self.bgm.index()] = Some(track);
            let sound = self.start_decoding(sound, mode == 4);
            self.send(Command::Play {
                channel: self.bgm,
                sound,
                fade_in: frames,
                hold: false,
                crossfade_from: Some(old),
            });
        } else {
            // Without a crossfade, modes 3 and 4 both loop: the game keeps the byte as the
            // loop flag.
            self.play(self.bgm, track, sound, mode != 0, fade, false);
        }
    }

    /// `BGMstop` (`Game.exe` 0x480d30). With the instruction's byte at 0, fades the music
    /// out over `fade` frames (`SW_BGMFADE`), 16 when 0. With any other byte, the track keeps
    /// its request and plays on to the end of its file, then stops: the game only clears a
    /// player's loop flag (0x4868d0 calls 0x4c7b20 with 0), and always the player of
    /// [`Channel::Bgm0`], even when a crossfade moved the music to [`Channel::Bgm1`].
    pub fn stop_bgm(&mut self, fade: u32, at_end_of_file: bool) {
        self.maintain();
        if at_end_of_file {
            self.send(Command::EndLoop {
                channel: Channel::Bgm0,
            });
            return;
        }
        self.requested[self.bgm.index()] = None;
        self.send(Command::Stop {
            channel: self.bgm,
            fade: Fade::Frames(fade),
        });
    }

    /// `SEplay`: plays sound effect `id` of `se.mpk` on channel `n` (0..=2) (`Game.exe`
    /// 0x480e30). `prepare` is type 1: the sound loads paused until [`Self::resume_se`].
    /// `fade` is `SW_SEFADE` (`$W[2191]`), a fade-in in frames, 0 for none.
    ///
    /// A looping effect already requested on the channel goes on untouched; anything else
    /// replaces what plays after the usual 16-frame fade.
    pub fn play_se(
        &mut self,
        n: u8,
        id: u32,
        looped: bool,
        prepare: bool,
        fade: u32,
        load: impl FnOnce() -> Option<Sound>,
    ) {
        self.maintain();
        let Some(channel) = Channel::se(n) else {
            return;
        };
        if id >= 10_000 || (looped && self.requested[channel.index()] == Some(id)) {
            return;
        }
        if let Some(sound) = load() {
            self.play(channel, id, sound, looped, fade, prepare);
        }
    }

    /// `SEplay` type 2: starts the effect prepared on channel `n`.
    pub fn resume_se(&mut self, n: u8) {
        self.maintain();
        if let Some(channel) = Channel::se(n) {
            self.send(Command::Resume { channel });
        }
    }

    /// `SEstop` (`Game.exe` 0x481080): `n` 0..=2 fades channel `n` out over `fade` frames
    /// (`SW_SEFADE`, 16 when 0), 10..=12 lets the effect on channel `n - 10` play to the end
    /// of its file instead of looping (0x486a30 clears its player's loop flag), 255 fades all
    /// three.
    pub fn stop_se(&mut self, n: u8, fade: u32) {
        self.maintain();
        match n {
            0..=2 => {
                if let Some(channel) = Channel::se(n) {
                    self.stop(channel, Fade::Frames(fade));
                }
            }
            10..=12 => {
                if let Some(channel) = Channel::se(n - 10) {
                    self.send(Command::EndLoop { channel });
                }
            }
            255 => {
                for channel in [Channel::Se0, Channel::Se1, Channel::Se2] {
                    self.stop(channel, Fade::Default);
                }
            }
            _ => {}
        }
    }

    /// `VoicePlay`, and the voice of a dialogue line: plays `file` of `voice.mpk` on voice
    /// channel `n` (0..=2), cutting the voice playing there (`Game.exe` 0x481d80, 0x47bfd0).
    pub fn play_voice(
        &mut self,
        n: u8,
        file: u32,
        looped: bool,
        load: impl FnOnce() -> Option<Sound>,
    ) {
        self.maintain();
        let Some(channel) = Channel::voice(n) else {
            return;
        };
        if let Some(sound) = load() {
            self.play(channel, file, sound, looped, 0, false);
        }
    }

    /// `VoiceStop`: fades voice channel `n` out over `fade` frames, 16 when 0 (`Game.exe`
    /// 0x481e20).
    pub fn stop_voice(&mut self, n: u8, fade: u32) {
        self.maintain();
        if let Some(channel) = Channel::voice(n) {
            self.stop(channel, Fade::Frames(fade));
        }
    }

    /// Replays a voice from the backlog on [`Channel::Rev`].
    pub fn play_backlog_voice(&mut self, file: u32, load: impl FnOnce() -> Option<Sound>) {
        self.maintain();
        if let Some(sound) = load() {
            self.play(Channel::Rev, file, sound, false, 0, false);
        }
    }

    /// `SNDpause`: holds (or releases) every channel but the backlog voice and
    /// [`Channel::Bgm0`] (`Game.exe` 0x482230, 0x488a4c).
    pub fn pause_sound(&mut self, paused: bool) {
        self.maintain();
        self.send(Command::PauseAll(paused));
    }

    /// `ResetSoundAll` (`Game.exe` 0x482430): every channel stops at once.
    pub fn reset(&mut self) {
        self.maintain();
        self.requested = [None; Channel::COUNT];
        self.send(Command::Reset);
    }

    /// Plays `sound` (file `file`) on `channel`, replacing what plays there after its fade:
    /// the building block of the instructions above, for the game's own screens (music
    /// mode, backlog).
    pub fn play(
        &mut self,
        channel: Channel,
        file: u32,
        sound: Sound,
        looped: bool,
        fade_in: u32,
        hold: bool,
    ) {
        self.requested[channel.index()] = Some(file);
        let sound = self.start_decoding(sound, looped);
        self.send(Command::Play {
            channel,
            sound,
            fade_in,
            hold,
            crossfade_from: None,
        });
    }

    /// Stops `channel`. A fade in frames drops at least one volume step per frame for
    /// effects and voices, as the game's `SEstop` and `VoiceStop` do.
    pub fn stop(&mut self, channel: Channel, fade: Fade) {
        self.requested[channel.index()] = None;
        let fade = match fade {
            Fade::Frames(0) => Fade::Default,
            fade => fade,
        };
        self.send(Command::Stop { channel, fade });
    }

    /// Stops the player of `channel` at once and forgets its request, as `PlayMovie` does
    /// to the effect and voice channels (`Game.exe` 0x47db70: 0x486b20 then 0x4c82f0 stop
    /// the player, 0x47dde6 and 0x47de52 set the requests to -1). The channel holds its
    /// ended sound through the usual silent 16-frame fade, then frees up.
    pub fn cut(&mut self, channel: Channel) {
        self.maintain();
        self.requested[channel.index()] = None;
        self.send(Command::Cut { channel });
    }

    /// Volumes from the config and the scripts, sent when they change.
    pub fn set_levels(&mut self, levels: Levels) {
        if self.levels != Some(levels) {
            self.levels = Some(levels);
            self.send(Command::Levels(levels));
        }
    }

    /// The music channel in use.
    pub fn bgm_channel(&self) -> Channel {
        self.bgm
    }

    /// The file a channel plays, if any, ended or not.
    pub fn file(&self, channel: Channel) -> Option<u32> {
        let shared = &self.shared.channels[channel.index()];
        (shared.state.load(Ordering::Relaxed) != STATE_IDLE)
            .then(|| shared.file.load(Ordering::Relaxed))
    }

    /// A sound plays on `channel` and has not reached its end.
    pub fn is_playing(&self, channel: Channel) -> bool {
        self.state(channel) == STATE_PLAYING
    }

    /// The sound on `channel` played to its end and holds the channel until the next
    /// request (`+0x3c` of `Game.exe`'s channel record).
    pub fn is_ended(&self, channel: Channel) -> bool {
        self.state(channel) == STATE_ENDED
    }

    /// A sound requested on `channel` has not started yet: it waits for the sound in place
    /// to fade out (`+0x0c` and `+0x20` of the game's channel record).
    pub fn is_pending(&self, channel: Channel) -> bool {
        self.requested[channel.index()].is_some_and(|file| self.file(channel) != Some(file))
    }

    /// The sound on `channel` played past the end of its file at least once: a looping
    /// track came back to its loop start. The music player of the extras reads this to
    /// move to the next track (`Game.exe` 0x487a30 from 0x42e390).
    pub fn has_looped(&self, channel: Channel) -> bool {
        let shared = &self.shared.channels[channel.index()];
        let frames = shared.frames.load(Ordering::Relaxed);
        shared.state.load(Ordering::Relaxed) != STATE_IDLE
            && frames != 0
            && shared.played.load(Ordering::Relaxed) >= frames
    }

    /// Source frames played on `channel` and their rate.
    pub fn position(&self, channel: Channel) -> Option<(u64, u32)> {
        let shared = &self.shared.channels[channel.index()];
        (shared.state.load(Ordering::Relaxed) != STATE_IDLE).then(|| {
            (
                shared.played.load(Ordering::Relaxed),
                shared.rate.load(Ordering::Relaxed),
            )
        })
    }

    /// The mouth level (0 closed to 3 open) of the voice on `channel`, as `Game.exe` reads
    /// it from `wavtable.dat` (0x486fe0): only voice channels, only while the voice has not
    /// ended.
    pub fn lip_level(&self, channel: Channel, table: &LipSyncTable) -> u8 {
        if channel.group() != Group::Voice || !self.is_playing(channel) {
            return 0;
        }
        let shared = &self.shared.channels[channel.index()];
        table.level(
            shared.file.load(Ordering::Relaxed),
            shared.played.load(Ordering::Relaxed),
            shared.rate.load(Ordering::Relaxed),
        )
    }

    /// Root mean square of the samples `channel` played during the last game frame, before
    /// volume: 0 for silence, about 0.1 to 0.3 for speech. An envelope for animating mouths
    /// beyond the four levels of the table.
    pub fn amplitude(&self, channel: Channel) -> f32 {
        if self.state(channel) != STATE_PLAYING {
            return 0.0;
        }
        f32::from_bits(
            self.shared.channels[channel.index()]
                .rms
                .load(Ordering::Relaxed),
        )
    }

    /// Frees the sounds the audio thread is done with. The other methods call it; call it
    /// once per frame when they are not called.
    pub fn maintain(&mut self) {
        while let Ok(sound) = self.retired.pop() {
            drop(sound);
        }
    }

    /// Hands the decoding half of `sound` to the decoders and returns the half the mixer
    /// plays.
    fn start_decoding(&mut self, sound: Sound, looped: bool) -> Box<Reader> {
        let Sound { reader, mut feeder } = sound;
        feeder.set_looped(looped);
        // A sound shorter than its ring is complete now, loop decision included.
        if let Err(error) = feeder.fill() {
            tracing::warn!(file = reader.file(), %error, "sound cut short: decoding failed");
        }
        if feeder.is_active() && self.feeders.send(feeder).is_err() {
            tracing::warn!("the sound decoders stopped: sound cut short");
        }
        // Boxed so that moving it through the queues copies a pointer.
        Box::new(reader)
    }

    fn state(&self, channel: Channel) -> u8 {
        self.shared.channels[channel.index()]
            .state
            .load(Ordering::Relaxed)
    }

    fn send(&mut self, command: Command) {
        if self.commands.push(command).is_err() {
            tracing::warn!("the audio thread does not keep up: sound command dropped");
        }
    }
}

const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<Mixer>();
    assert_send::<Controller>();
};
