//! The real-time mixer: the per-frame channel logic of `Game.exe` (0x487a50) and the
//! sample-level rendering.
//!
//! The game updates its channels once per frame, at 60 Hz: volumes, fades and requests
//! become one integer volume per channel that XAudio2 applies. The mixer runs the same update
//! in sample time, every `rate / 60` output frames, so fades last exactly as many frames as in
//! the game whatever the audio buffer size. Between two updates the gain moves linearly from
//! one frame's volume to the next: the game steps it once per frame, which XAudio2 smooths
//! over its 10 ms processing pass; a ramp over the frame does the same without clicks.
//!
//! impacto fades over seconds along a cubic curve (`gain * t^3`) and plays a new request at
//! once; `Game.exe` steps the volume linearly once per frame (16 frames unless the script
//! sets a length) and lets the sound in place fade out before the next one starts.
//!
//! [`Mixer::render_interleaved`] never allocates, locks, decodes or does I/O: sounds arrive
//! with their buffers sized and read decoded PCM from a ring the decoders fill, and leave
//! through a queue so that the game thread frees them.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use rtrb::{Consumer, Producer};

use crate::channel::{Channel, Group};
use crate::engine::{Command, Fade, Retired, Shared};
use crate::sound::Reader;
use crate::volume::{self, DEFAULT_FADE_FRAMES, Levels};

/// Game frames per second: fades and requests advance once per frame.
pub const FRAME_RATE: u32 = 60;

/// Renders the game's ten channels into stereo frames. Lives on the audio thread (or in the
/// web worker, which hands the frames to an `AudioWorklet`).
pub struct Mixer {
    rate: u32,
    commands: Consumer<Command>,
    retired: Producer<Retired>,
    shared: Arc<Shared>,
    slots: [Slot; Channel::COUNT],
    levels: Levels,
    /// `SNDpause` is on (`Game.exe` flag 1208).
    sound_paused: bool,
    /// A voice channel holds a sound, which ducks the music (`Game.exe` 0x2ee70e0).
    voice_playing: bool,
    /// Game frames run so far, to place the next one.
    frames_run: u64,
    /// Output frames until the next game frame.
    until_frame: u32,
    /// Output frames in the current game frame, for the gain ramps and the RMS.
    frame_len: u32,
}

/// One channel: what plays, what is requested next, and the game's volume state.
#[derive(Default)]
struct Slot {
    current: Option<Playing>,
    request: Request,
    /// Volume in 16.16 fixed point (`+0x70` of Game.exe's channel record).
    level: u32,
    /// `level >> 16` as of the last game frame (`+0x68`).
    volume: u32,
    /// The volume the channel should have (`+0x6c`).
    target: u32,
    /// Fade-in step per frame, 16.16 (`+0x48`, `+0x4c`).
    fade_in: Option<u32>,
    /// Fade-out step per frame, 16.16 (`+0x50`, `+0x54`).
    fade_out: Option<u32>,
    /// A sound effect loaded paused by `SEplay` type 1, until type 2 (`+0x44`).
    hold: bool,
    /// Gain applied to the next output frame and its change per frame.
    gain: f32,
    gain_step: f32,
    /// Sum of squares of the samples played in this game frame, before gain.
    energy: f32,
}

struct Playing {
    sound: Box<Reader>,
    /// Source frames per output frame, 32.32.
    step: u64,
    /// A sound that does not loop played to its end. As in `Game.exe` (`+0x3c`), the channel
    /// stays busy until the next request, and a request then waits for the usual fade.
    ended: bool,
}

#[derive(Default)]
enum Request {
    /// Keep what plays.
    #[default]
    Keep,
    /// Fade out what plays, then stay silent.
    Stop,
    /// Fade out what plays, then start this.
    Play(Pending),
}

struct Pending {
    sound: Box<Reader>,
    /// When this starts, fade out that channel over that many frames: a music crossfade.
    crossfade: Option<(Channel, u32)>,
}

impl Mixer {
    pub(crate) fn new(
        rate: u32,
        commands: Consumer<Command>,
        retired: Producer<Retired>,
        shared: Arc<Shared>,
    ) -> Self {
        Self {
            rate: rate.max(FRAME_RATE),
            commands,
            retired,
            shared,
            slots: Default::default(),
            levels: Levels::default(),
            sound_paused: false,
            voice_playing: false,
            frames_run: 0,
            until_frame: 0,
            frame_len: 1,
        }
    }

    /// Output frames per second.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Fills `out` with interleaved stereo frames (left, right), in -1..1. A trailing odd
    /// sample is set to 0.
    pub fn render_interleaved(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        while let Ok(command) = self.commands.pop() {
            self.apply(command);
        }
        let frames = out.len() / 2;
        let mut done = 0;
        while done < frames {
            if self.until_frame == 0 {
                self.run_frame();
            }
            let n = (frames - done).min(self.until_frame as usize);
            let block = &mut out[2 * done..2 * (done + n)];
            for (index, slot) in self.slots.iter_mut().enumerate() {
                let channel = Channel::ALL[index];
                let paused = channel.follows_sound_pause() && (self.sound_paused || slot.hold);
                slot.render(block, paused);
            }
            done += n;
            // Lossless: `n <= until_frame`.
            self.until_frame -= n as u32;
        }
        for sample in out.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
        self.publish();
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Play {
                channel,
                sound,
                fade_in,
                hold,
                crossfade_from,
            } => {
                let slot = &mut self.slots[channel.index()];
                // The game sets the fade-in when the request is made, from the channel's
                // volume then; a sound still playing may use it up (0x480e30, 0x48829f).
                if let Some(step) = (slot.target << 16).checked_div(fade_in) {
                    slot.fade_in = Some(step);
                }
                slot.hold = hold;
                let pending = Pending {
                    sound,
                    crossfade: crossfade_from.map(|from| (from, fade_in)),
                };
                let old = std::mem::replace(&mut slot.request, Request::Play(pending));
                retire_request(&mut self.retired, old);
            }
            Command::Stop { channel, fade } => {
                let slot = &mut self.slots[channel.index()];
                let old = std::mem::replace(&mut slot.request, Request::Stop);
                retire_request(&mut self.retired, old);
                match fade {
                    Fade::Default => {}
                    Fade::Frames(frames) => {
                        // Only a sound still playing takes the explicit fade (0x481080).
                        // Game.exe's BGMstop sets it unconditionally, which leaves a pending
                        // fade on an idle channel for the next track: not reproduced.
                        if frames != 0 && slot.current.as_ref().is_some_and(|p| !p.ended) {
                            let step = (slot.volume << 16) / frames;
                            slot.fade_out = Some(step.max(channel.group().min_fade_step()));
                        }
                    }
                    Fade::Immediate => {
                        let current = slot.current.take();
                        slot.reset_fades();
                        if let Some(playing) = current {
                            retire(&mut self.retired, playing.sound);
                        }
                    }
                }
            }
            Command::EndLoop { channel } => {
                // Game.exe also clears the loop flag of the request (0x480d30).
                let slot = &mut self.slots[channel.index()];
                if let Some(playing) = &mut slot.current {
                    playing.sound.end_loop();
                }
                if let Request::Play(pending) = &mut slot.request {
                    pending.sound.end_loop();
                }
            }
            Command::Cut { channel } => {
                let slot = &mut self.slots[channel.index()];
                if let Some(playing) = &mut slot.current {
                    playing.ended = true;
                }
                let old = std::mem::replace(&mut slot.request, Request::Stop);
                retire_request(&mut self.retired, old);
            }
            Command::Resume { channel } => {
                // SEplay type 2 (0x480e30) also drops a pending fade-in.
                let slot = &mut self.slots[channel.index()];
                slot.hold = false;
                slot.fade_in = None;
            }
            Command::PauseAll(paused) => self.sound_paused = paused,
            Command::Levels(levels) => self.levels = levels,
            Command::Reset => {
                for slot in &mut self.slots {
                    let current = slot.current.take();
                    let request = std::mem::take(&mut slot.request);
                    *slot = Slot::default();
                    if let Some(playing) = current {
                        retire(&mut self.retired, playing.sound);
                    }
                    retire_request(&mut self.retired, request);
                }
            }
        }
    }

    /// One game frame of `Game.exe` 0x487a50: volumes, fades, then requests.
    fn run_frame(&mut self) {
        let rate = u64::from(self.rate);
        let start = self.frames_run * rate / u64::from(FRAME_RATE);
        self.frames_run += 1;
        let end = self.frames_run * rate / u64::from(FRAME_RATE);
        // Lossless: at most `rate / 60 + 1`.
        let len = (end - start) as u32;

        if self.levels.in_game {
            self.voice_playing = [Channel::Voice0, Channel::Voice1, Channel::Voice2]
                .iter()
                .any(|c| self.slots[c.index()].current.is_some());
        }
        let targets = self.levels.targets(self.voice_playing);
        let previous_len = self.frame_len;
        let mut crossfade = None;

        for (index, slot) in self.slots.iter_mut().enumerate() {
            let channel = Channel::ALL[index];
            let rms = (slot.energy / (2 * previous_len) as f32).sqrt();
            let shared = &self.shared.channels[index];
            shared.rms.store(rms.to_bits(), Ordering::Relaxed);
            slot.energy = 0.0;

            let target = targets[index];
            // A voice request silences the voice playing at once (0x487d00): the new line
            // cuts the old one instead of fading it.
            let cut = channel.group() == Group::Voice && matches!(slot.request, Request::Play(..));
            slot.target = if cut { 0 } else { target };
            let paused = channel.follows_sound_pause() && (self.sound_paused || slot.hold);
            let started = slot.run_frame(target, paused, self.rate, &mut self.retired);
            if let Some(from) = started {
                crossfade = crossfade.or(from);
            }
            let started = started.is_some();

            let gain = volume::gain(slot.volume);
            if started {
                slot.gain = gain;
                slot.gain_step = 0.0;
            } else {
                slot.gain_step = (gain - slot.gain) / len as f32;
            }
        }
        // The music fading out starts moving on the same frame as the one fading in
        // (0x480a40 preloads the new track, then swaps both channels at once).
        if let Some((from, frames)) = crossfade {
            let slot = &mut self.slots[from.index()];
            let old = std::mem::replace(&mut slot.request, Request::Stop);
            retire_request(&mut self.retired, old);
            if slot.current.as_ref().is_some_and(|p| !p.ended) {
                slot.fade_out = Some((slot.volume << 16) / frames.max(1));
            }
        }
        self.frame_len = len;
        self.until_frame = len;
    }

    /// Publishes what each channel plays for the game thread.
    fn publish(&self) {
        for (slot, shared) in self.slots.iter().zip(&self.shared.channels) {
            let (file, state, played, frames, rate) = match &slot.current {
                Some(p) => (
                    p.sound.file(),
                    if p.ended { STATE_ENDED } else { STATE_PLAYING },
                    p.sound.played(),
                    p.sound.frames(),
                    p.sound.rate(),
                ),
                None => (u32::MAX, STATE_IDLE, 0, 0, 0),
            };
            shared.file.store(file, Ordering::Relaxed);
            shared.played.store(played, Ordering::Relaxed);
            shared.frames.store(frames, Ordering::Relaxed);
            shared.rate.store(rate, Ordering::Relaxed);
            shared.state.store(state, Ordering::Relaxed);
        }
    }
}

pub(crate) const STATE_IDLE: u8 = 0;
pub(crate) const STATE_PLAYING: u8 = 1;
pub(crate) const STATE_ENDED: u8 = 2;

impl Slot {
    /// Volumes and fades, then requests, for one game frame. Returns `Some` when a sound
    /// started (it takes its volume at once instead of ramping to it), with the channel it
    /// crossfades from.
    ///
    /// `natural` is the channel's volume before a voice cut forced `self.target` to 0.
    fn run_frame(
        &mut self,
        natural: u32,
        paused: bool,
        rate: u32,
        retired: &mut Producer<Retired>,
    ) -> Option<Option<(Channel, u32)>> {
        let target = self.target << 16;
        if self.target == 0 {
            self.volume = 0;
            if let Some(step) = &mut self.fade_out {
                *step = 0;
            }
            self.level = 0;
        } else {
            self.level = self.level.min(target);
        }

        if self.current.is_some() {
            match self.fade_out {
                None => {
                    self.level = match self.fade_in {
                        Some(step) if self.level + step < target => self.level + step,
                        _ => {
                            self.fade_in = None;
                            target
                        }
                    };
                }
                Some(_) if self.level == 0 => {
                    self.reset_fades();
                    if let Some(playing) = self.current.take() {
                        retire(retired, playing.sound);
                    }
                }
                Some(step) => {
                    self.level = if step < self.level && step != 0 {
                        self.level - step
                    } else {
                        0
                    };
                }
            }
            self.volume = self.level >> 16;
        }

        let change = !matches!(self.request, Request::Keep);
        match &self.current {
            None => match std::mem::take(&mut self.request) {
                Request::Play(Pending { sound, crossfade }) => {
                    // Lossless: both rates fit in 32 bits.
                    let step = (u64::from(sound.rate()) << 32) / u64::from(rate);
                    self.current = Some(Playing {
                        sound,
                        step,
                        ended: false,
                    });
                    self.fade_out = None;
                    // A new voice starts at its volume. In Game.exe it starts at the 0 of
                    // the cut and reaches its volume a frame later, which would fade in the
                    // first 17 ms of every line.
                    self.level = if self.fade_in.is_some() {
                        0
                    } else {
                        natural << 16
                    };
                    self.volume = self.level >> 16;
                    return Some(crossfade);
                }
                Request::Keep | Request::Stop => {}
            },
            Some(_) if !change => {}
            Some(_) if paused => {
                // A held channel stops at once (0x488306).
                self.reset_fades();
                if let Some(playing) = self.current.take() {
                    retire(retired, playing.sound);
                }
            }
            Some(_) => {
                if self.fade_out.is_none() {
                    // 16 frames from the volume, or from where a fade-in got (0x48848c).
                    let step = match self.fade_in.take() {
                        Some(_) => self.level >> 4,
                        None => (self.volume << 16) / DEFAULT_FADE_FRAMES,
                    };
                    self.fade_out = Some(step);
                }
            }
        }
        None
    }

    fn reset_fades(&mut self) {
        self.fade_in = None;
        self.fade_out = None;
    }

    /// Mixes this channel into `out`.
    fn render(&mut self, out: &mut [f32], paused: bool) {
        let frames = out.len() / 2;
        let gain = self.gain;
        // Lossless enough: at most a few thousand frames.
        self.gain += self.gain_step * frames as f32;
        if let Some(playing) = self.current.as_mut().filter(|p| !p.ended && !paused) {
            let step = playing.step;
            if !playing
                .sound
                .mix(out, step, gain, self.gain_step, &mut self.energy)
            {
                playing.ended = true;
            }
        }
    }
}

fn retire_request(retired: &mut Producer<Retired>, request: Request) {
    if let Request::Play(pending) = request {
        retire(retired, pending.sound);
    }
}

/// Hands a sound back to the game thread to be freed there. If the queue is full (the game
/// thread stopped collecting), it is freed here: an allocator call on the audio thread is
/// better than a leak.
fn retire(retired: &mut Producer<Retired>, sound: Box<Reader>) {
    if let Err(rtrb::PushError::Full(sound)) = retired.push(sound) {
        drop(sound);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Controller, Decoders, Fade, engine};
    use crate::sound::Sound;
    use crate::volume::ConfigVolumes;

    /// 100 output frames per game frame.
    const RATE: u32 = 6000;
    const FRAME: usize = (RATE / FRAME_RATE) as usize;

    /// A constant signal of `value`, `seconds` long.
    fn dc(file: u32, value: f32, seconds: u32) -> Sound {
        let samples: Arc<[f32]> = vec![value; (RATE * seconds) as usize].into();
        Sound::pcm(file, samples, RATE, 1, 0, 64)
    }

    /// Full-scale levels: every channel at gain 1 (music at 0.5).
    fn unity(controller: &mut Controller) {
        controller.set_levels(Levels {
            config: ConfigVolumes {
                bgm: 128,
                se: 128,
                voice: 128,
                duck_bgm: true,
            },
            ..Levels::default()
        });
    }

    /// Left samples of the next `frames` game frames, decoding before each.
    fn run(mixer: &mut Mixer, decoders: &mut Decoders, frames: usize) -> Vec<f32> {
        let mut out = vec![0.0; 2 * FRAME * frames];
        for frame in out.chunks_mut(2 * FRAME) {
            decoders.pump();
            mixer.render_interleaved(frame);
        }
        out.iter().step_by(2).copied().collect()
    }

    /// Value at the start of each game frame: where the previous frame's ramp ended.
    fn per_frame(samples: &[f32]) -> Vec<f32> {
        samples.chunks(FRAME).map(|f| f[0]).collect()
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn a_stop_fades_over_16_frames_then_frees_the_channel() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_se(0, 7, false, false, 0, || Some(dc(7, 1.0, 10)));
        // Starts at its volume on the first frame.
        let first = run(&mut m, &mut d, 2);
        assert!(close(first[0], 1.0));
        assert!(c.is_playing(Channel::Se0));
        c.stop_se(0, 0);
        let fade = per_frame(&run(&mut m, &mut d, 18));
        // The request starts the fade on frame 0; then 16 steps of 8 volume units, each
        // reached at the end of its frame.
        assert!(close(fade[0], 1.0) && close(fade[1], 1.0), "{fade:?}");
        for (k, v) in fade[2..=17].iter().enumerate() {
            let expected = (120 - 8 * k as u32) as f32 / 128.0;
            assert!(close(*v, expected), "frame {k}: {v} != {expected}");
        }
        assert_eq!(c.file(Channel::Se0), None);
    }

    #[test]
    fn an_explicit_fade_drops_at_least_one_step_per_frame() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_se(1, 3, true, false, 0, || Some(dc(3, 1.0, 10)));
        run(&mut m, &mut d, 1);
        // 200 frames would be 0.64 steps per frame: clamped to 1, so 128 frames.
        c.stop_se(1, 200);
        let fade = per_frame(&run(&mut m, &mut d, 130));
        assert!(close(fade[1], 127.0 / 128.0), "{}", fade[1]);
        assert!(close(fade[127], 1.0 / 128.0));
        assert!(close(fade[128], 0.0));
    }

    #[test]
    fn a_fade_in_from_silence_ramps_to_the_volume() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        run(&mut m, &mut d, 1);
        c.play_se(2, 1, false, false, 4, || Some(dc(1, 1.0, 10)));
        let fade = per_frame(&run(&mut m, &mut d, 6));
        // Silent on the frame it starts, then 32 units per frame.
        let expected = [0.0, 0.0, 0.25, 0.5, 0.75, 1.0];
        for (v, e) in fade.iter().zip(expected) {
            assert!(close(*v, e), "{fade:?}");
        }
    }

    #[test]
    fn a_new_effect_waits_for_the_old_ones_fade_even_once_it_ended() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        // 1/60 s long: ends during the first frame.
        let short: Arc<[f32]> = vec![1.0; FRAME / 2].into();
        c.play_se(0, 1, false, false, 0, || {
            Some(Sound::pcm(1, short, RATE, 1, 0, 64))
        });
        run(&mut m, &mut d, 3);
        assert!(!c.is_playing(Channel::Se0));
        assert_eq!(c.file(Channel::Se0), Some(1));
        c.play_se(0, 2, false, false, 0, || Some(dc(2, 0.5, 10)));
        let wait = per_frame(&run(&mut m, &mut d, 18));
        // The game fades the ended sound out over 16 frames before starting the new one.
        assert!(wait[..17].iter().all(|v| *v == 0.0), "{wait:?}");
        assert!(close(wait[17], 0.5), "{wait:?}");
    }

    #[test]
    fn a_new_line_cuts_the_voice_within_two_frames() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_voice(0, 10, false, || Some(dc(10, 1.0, 10)));
        run(&mut m, &mut d, 2);
        c.play_voice(0, 11, false, || Some(dc(11, -0.5, 10)));
        let cut = run(&mut m, &mut d, 3);
        let ends = per_frame(&cut);
        // Frame 0: the old voice ramps to silence; frame 1: the new one at its volume.
        assert!(
            close(ends[0], 1.0) && close(cut[FRAME - 1], 0.01),
            "{ends:?}"
        );
        assert!(close(ends[1], -0.5) && close(ends[2], -0.5), "{ends:?}");
        assert_eq!(c.file(Channel::Voice0), Some(11));
    }

    #[test]
    fn a_crossfade_moves_the_music_to_the_other_channel() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_bgm(5, 1, 0, || Some(dc(5, 1.0, 10)));
        run(&mut m, &mut d, 1);
        assert_eq!(c.bgm_channel(), Channel::Bgm0);
        // The same track again changes nothing.
        c.play_bgm(5, 1, 0, || panic!("not loaded again"));
        c.play_bgm(6, 4, 8, || Some(dc(6, 1.0, 10)));
        assert_eq!(c.bgm_channel(), Channel::Bgm1);
        let mix = per_frame(&run(&mut m, &mut d, 10));
        // Music volume 64 (0.5): one track fades out by 8 units a frame while the other
        // fades in by 8, so the sum holds at 0.5 throughout.
        for v in &mix {
            assert!(close(*v, 0.5), "{mix:?}");
        }
        assert_eq!(c.file(Channel::Bgm0), None);
        assert_eq!(c.file(Channel::Bgm1), Some(6));
    }

    #[test]
    fn a_voice_ducks_the_music_until_its_channel_is_freed() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_bgm(5, 1, 0, || Some(dc(5, 1.0, 10)));
        run(&mut m, &mut d, 1);
        let short: Arc<[f32]> = vec![0.0; FRAME].into();
        c.play_voice(1, 9, false, || Some(Sound::pcm(9, short, RATE, 1, 0, 64)));
        let ducked = per_frame(&run(&mut m, &mut d, 4));
        // 64 * 85 / 100 = 54, reached at the end of the frame after the voice starts.
        assert!(close(ducked[2], 54.0 / 128.0), "{ducked:?}");
        // The voice ended but holds its channel: still ducked, as in the game.
        assert!(!c.is_playing(Channel::Voice1));
        c.stop_voice(1, 0);
        let back = per_frame(&run(&mut m, &mut d, 20));
        assert!(close(back[19], 0.5), "{back:?}");
    }

    #[test]
    fn sound_pause_holds_effects_but_not_the_first_music_channel() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_bgm(5, 1, 0, || Some(dc(5, 1.0, 10)));
        c.play_se(0, 1, true, false, 0, || Some(dc(1, 0.25, 10)));
        assert!(close(run(&mut m, &mut d, 1)[0], 0.75));
        c.pause_sound(true);
        assert!(close(run(&mut m, &mut d, 1)[0], 0.5));
        c.pause_sound(false);
        assert!(close(run(&mut m, &mut d, 1)[0], 0.75));
    }

    #[test]
    fn a_prepared_effect_waits_for_its_resume() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_se(0, 1, false, true, 0, || Some(dc(1, 1.0, 10)));
        assert!(run(&mut m, &mut d, 2).iter().all(|v| *v == 0.0));
        c.resume_se(0);
        assert!(close(run(&mut m, &mut d, 1)[0], 1.0));
    }

    #[test]
    fn an_immediate_stop_and_a_reset_silence_at_once() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_se(0, 1, true, false, 0, || Some(dc(1, 1.0, 10)));
        c.play_voice(2, 4, false, || Some(dc(4, 1.0, 10)));
        run(&mut m, &mut d, 1);
        c.stop(Channel::Se0, Fade::Immediate);
        assert!(close(run(&mut m, &mut d, 1)[0], 1.0));
        c.reset();
        assert!(run(&mut m, &mut d, 1).iter().all(|v| *v == 0.0));
        assert_eq!(c.file(Channel::Voice2), None);
    }

    #[test]
    fn ending_the_loop_plays_the_file_out_and_reports_the_first_wrap() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        // 3 game frames long, looping.
        let short: Arc<[f32]> = vec![1.0; 3 * FRAME].into();
        c.play_se(1, 8, true, false, 0, || {
            Some(Sound::pcm(8, short, RATE, 1, 0, 64))
        });
        run(&mut m, &mut d, 2);
        assert!(!c.has_looped(Channel::Se1));
        run(&mut m, &mut d, 2);
        assert!(c.has_looped(Channel::Se1) && c.is_playing(Channel::Se1));
        // SEstop(11), one frame into the second pass: the two frames left of it play,
        // although the decoder has looped many times ahead.
        c.stop_se(11, 0);
        let rest = run(&mut m, &mut d, 4);
        assert!(close(rest[2 * FRAME - 1], 1.0));
        assert!(
            rest[2 * FRAME..].iter().all(|v| *v == 0.0),
            "played past the end"
        );
        assert!(c.is_ended(Channel::Se1));
    }

    #[test]
    fn a_cut_silences_at_once_and_forgets_the_request() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_se(0, 3, true, false, 0, || Some(dc(3, 1.0, 10)));
        run(&mut m, &mut d, 1);
        c.cut(Channel::Se0);
        assert!(run(&mut m, &mut d, 1).iter().all(|v| *v == 0.0));
        assert!(c.is_ended(Channel::Se0));
        // The same loop asked for again plays, after the silent fade of the cut sound.
        c.play_se(0, 3, true, false, 0, || Some(dc(3, 0.5, 10)));
        let after = run(&mut m, &mut d, 18);
        assert!(close(after[17 * FRAME], 0.5));
        assert_eq!(c.file(Channel::Se0), Some(3));
    }

    #[test]
    fn a_request_is_pending_while_the_old_sound_fades() {
        let (mut c, mut m, mut d) = engine(RATE);
        unity(&mut c);
        c.play_se(2, 1, true, false, 0, || Some(dc(1, 1.0, 10)));
        run(&mut m, &mut d, 1);
        assert!(!c.is_pending(Channel::Se2));
        c.play_se(2, 2, false, false, 0, || Some(dc(2, 1.0, 10)));
        run(&mut m, &mut d, 10);
        assert!(c.is_pending(Channel::Se2));
        run(&mut m, &mut d, 8);
        assert!(!c.is_pending(Channel::Se2));
        assert_eq!(c.file(Channel::Se2), Some(2));
    }
}
