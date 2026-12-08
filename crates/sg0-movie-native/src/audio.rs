//! Real-time movie audio delivery: wait-free stereo `f32` ring buffer (`rtrb`), atomic A/V
//! sync sample counter, lock-free audio-thread tap (`AudioControl` / `AudioTap`), and
//! zero-allocation linear resampling when the movie's sample rate differs from the output
//! device.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};

use rtrb::{Consumer, Producer, RingBuffer};

/// Sentinel value for an unset audio base PTS.
pub(crate) const NO_PTS: i64 = i64::MIN;

/// Default audio ring buffer length in milliseconds (~500 ms at 48 kHz stereo = 192 KiB),
/// comfortably exceeding the decoded video queue (~333 ms) so audio never blocks video decoding
/// or underruns during brief mobile VPU/network jitter.
const AUDIO_RING_MS: usize = 500;

/// Shared atomic A/V sync and playback state between the decoder thread, render thread, and
/// audio callback thread.
pub(crate) struct AudioShared {
    pub sample_rate: u32,
    /// Total stereo frames actually read (not silence-padded) by the audio consumer.
    pub frames_consumed: AtomicU64,
    /// Playback timeline PTS (in microseconds) of the very first sample pushed to the ring.
    pub base_pts_us: AtomicI64,
    /// Gate kept `false` by `MoviePlayer` until the first video frame is presented so audio
    /// cannot race ahead during `Loading` and trigger startup video frame drops.
    pub started: AtomicBool,
    /// Set once the audio stream has reached EOF on a non-looping movie.
    pub eof: AtomicBool,
    /// Set while playback is paused: consumer outputs silence without advancing the clock.
    pub paused: AtomicBool,
    /// Linear gain bits (`f32::to_bits`), updated atomically from the main thread.
    pub gain_bits: AtomicU32,
    /// Set when the decoder thread has exited or the player has been dropped.
    pub closed: AtomicBool,
}

impl AudioShared {
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            frames_consumed: AtomicU64::new(0),
            base_pts_us: AtomicI64::new(NO_PTS),
            started: AtomicBool::new(true),
            eof: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            gain_bits: AtomicU32::new(1.0f32.to_bits()),
            closed: AtomicBool::new(false),
        }
    }

    pub fn set_gain(&self, gain: f32) {
        self.gain_bits
            .store(gain.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
    }

    /// Current audio playback clock in monotonic timeline microseconds, if audio has started.
    pub fn clock_us(&self) -> Option<i64> {
        let base = self.base_pts_us.load(Ordering::Acquire);
        if base == NO_PTS {
            return None;
        }
        let frames = self.frames_consumed.load(Ordering::Acquire);
        let elapsed_us = (u128::from(frames) * 1_000_000) / u128::from(self.sample_rate);
        Some(base.saturating_add(i64::try_from(elapsed_us).unwrap_or(i64::MAX)))
    }
}

/// Creates a bounded stereo `f32` ring buffer sized for `sample_rate`.
pub(crate) fn create_ring(sample_rate: u32) -> (Producer<f32>, Consumer<f32>, Arc<AudioShared>) {
    let rate = sample_rate.max(8_000);
    let stereo_frames = (rate as usize * AUDIO_RING_MS / 1_000).max(2048);
    // Single allocation per opened movie; never reallocated during playback.
    let (prod, cons) = RingBuffer::new(stereo_frames * 2);
    // Shared across decoder thread, render thread, and audio callback thread.
    let shared = Arc::new(AudioShared::new(rate));
    (prod, cons, shared)
}

/// Consumer half of a playing movie's audio stream.
///
/// `Send`, wait-free, and zero-allocation: safe to move onto the real-time `cpal` audio
/// callback thread (either directly or through [`AudioControl::attach`]).
pub struct MovieAudio {
    consumer: Consumer<f32>,
    shared: Arc<AudioShared>,
}

impl std::fmt::Debug for MovieAudio {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MovieAudio")
            .field("sample_rate", &self.shared.sample_rate)
            .field("available_frames", &self.available_frames())
            .finish()
    }
}

impl MovieAudio {
    pub(crate) fn new(consumer: Consumer<f32>, shared: Arc<AudioShared>) -> Self {
        Self { consumer, shared }
    }

    /// Output sample rate of this stream in Hz (matches [`crate::OpenOptions::audio_sample_rate`]).
    pub fn sample_rate(&self) -> u32 {
        self.shared.sample_rate
    }

    /// Sets the linear gain applied by [`Self::mix_into_with_current_gain`].
    pub fn set_gain(&self, gain: f32) {
        self.shared.set_gain(gain);
    }

    /// Mixes interleaved stereo `f32` movie samples into `out` scaled by `gain`.
    ///
    /// Never locks or allocates. Returns the number of stereo frames actually read from the
    /// movie (the remainder of `out` is left unchanged if the ring buffer is temporarily empty
    /// or playback is paused). Advances the A/V sync clock by the frames consumed.
    pub fn mix_into(&mut self, out: &mut [f32], gain: f32) -> usize {
        if self.shared.paused.load(Ordering::Relaxed)
            || !self.shared.started.load(Ordering::Acquire)
        {
            return 0;
        }
        let samples_wanted = out.len() & !1;
        if samples_wanted == 0 {
            return 0;
        }
        let avail = self.consumer.slots() & !1;
        let count = samples_wanted.min(avail);
        if count == 0 {
            return 0;
        }
        let mut read = 0usize;
        if let Ok(chunk) = self.consumer.read_chunk(count) {
            let (first, second) = chunk.as_slices();
            for (dst, &src) in out[..first.len()].iter_mut().zip(first) {
                *dst += src * gain;
            }
            let off = first.len();
            for (dst, &src) in out[off..off + second.len()].iter_mut().zip(second) {
                *dst += src * gain;
            }
            read = first.len() + second.len();
            chunk.commit_all();
        }
        let frames = read / 2;
        if frames > 0 {
            self.shared
                .frames_consumed
                .fetch_add(frames as u64, Ordering::Release);
        }
        frames
    }

    /// Like [`Self::mix_into`], using the player's current atomic gain.
    pub fn mix_into_with_current_gain(&mut self, out: &mut [f32]) -> usize {
        let gain = self.shared.gain();
        self.mix_into(out, gain)
    }

    /// Reads interleaved stereo `f32` movie samples into `out`, zero-filling any shortfall.
    ///
    /// Never locks or allocates. Returns the number of stereo frames actually read from the
    /// movie and advances the A/V sync clock.
    pub fn read_into(&mut self, out: &mut [f32]) -> usize {
        out.fill(0.0);
        self.mix_into(out, 1.0)
    }

    /// Number of stereo frames currently buffered and ready to read.
    pub fn available_frames(&self) -> usize {
        self.consumer.slots() / 2
    }

    /// Returns true once the movie has closed and no buffered samples remain.
    pub fn is_finished(&self) -> bool {
        self.shared.closed.load(Ordering::Acquire) && self.consumer.slots() < 2
    }
}

enum TapCommand {
    Attach(MovieAudio),
    Clear,
}

/// Main-thread handle for swapping active [`MovieAudio`] streams into a long-lived
/// [`AudioTap`] on the real-time audio thread without locks or deallocations in the callback.
pub struct AudioControl {
    commands: Producer<TapCommand>,
    retired: Consumer<MovieAudio>,
    current_shared: Option<Arc<AudioShared>>,
}

/// Audio-thread handle paired with [`AudioControl`]. Lives inside the `cpal` output callback
/// and mixes the currently playing movie (if any) into the stereo output buffer.
pub struct AudioTap {
    commands: Consumer<TapCommand>,
    retired: Producer<MovieAudio>,
    current: Option<MovieAudio>,
}

/// Creates a lock-free `(AudioControl, AudioTap)` pair for integrating movie audio into a
/// persistent real-time audio callback (such as `sg0-audio`'s `cpal` stream).
pub fn audio_channel() -> (AudioControl, AudioTap) {
    // Small fixed queues allocated once at app startup.
    let (cmd_tx, cmd_rx) = RingBuffer::new(8);
    let (ret_tx, ret_rx) = RingBuffer::new(8);
    (
        AudioControl {
            commands: cmd_tx,
            retired: ret_rx,
            current_shared: None,
        },
        AudioTap {
            commands: cmd_rx,
            retired: ret_tx,
            current: None,
        },
    )
}

impl AudioControl {
    /// Drops any previous [`MovieAudio`] handles returned by the audio thread.
    /// Call periodically on the main thread (also called automatically by [`Self::attach`] and
    /// [`Self::clear`]).
    pub fn reclaim(&mut self) {
        while self.retired.pop().is_ok() {}
    }

    /// Sends a newly opened movie's [`MovieAudio`] to the audio thread with initial linear
    /// `gain`. Returns `Err(audio)` only if the control queue is full (e.g. the audio thread
    /// is stopped and 8 unconsumed commands have piled up).
    pub fn attach(&mut self, audio: MovieAudio, gain: f32) -> Result<(), MovieAudio> {
        self.reclaim();
        audio.set_gain(gain);
        let shared = Arc::clone(&audio.shared);
        match self.commands.push(TapCommand::Attach(audio)) {
            Ok(()) => {
                self.current_shared = Some(shared);
                Ok(())
            }
            Err(rtrb::PushError::Full(TapCommand::Attach(audio))) => Err(audio),
            Err(rtrb::PushError::Full(TapCommand::Clear)) => unreachable!(),
        }
    }

    /// Updates the linear gain of the currently attached movie atomically.
    pub fn set_gain(&self, gain: f32) {
        if let Some(shared) = &self.current_shared {
            shared.set_gain(gain);
        }
    }

    /// Detaches the current movie from the audio thread.
    pub fn clear(&mut self) {
        self.reclaim();
        self.current_shared = None;
        let _ = self.commands.push(TapCommand::Clear);
    }
}

impl AudioTap {
    /// Applies pending attach/clear commands and mixes the active movie's stereo `f32` audio
    /// into `out` at its current gain. Wait-free and allocation-free.
    pub fn mix_interleaved(&mut self, out: &mut [f32]) -> usize {
        while let Ok(cmd) = self.commands.pop() {
            let old = match cmd {
                TapCommand::Attach(audio) => self.current.replace(audio),
                TapCommand::Clear => self.current.take(),
            };
            if let Some(old) = old {
                // Hand back to main thread for dropping; if retired queue is full we keep
                // no leak (drop only as last resort when main thread stopped reclaiming).
                let _ = self.retired.push(old);
            }
        }
        match &mut self.current {
            Some(audio) => audio.mix_into_with_current_gain(out),
            None => 0,
        }
    }
}

/// Stereo linear resampler with a zero-overhead pass-through when `src_rate == dst_rate`.
/// Reuses its output scratch buffer across packets.
pub(crate) struct StereoResampler {
    src_rate: u32,
    dst_rate: u32,
    /// Last stereo frame from the previous packet for smooth interpolation across boundaries.
    prev: [f32; 2],
    has_prev: bool,
    /// Fractional source frame position in `[0.0, 1.0)` relative to the next input packet.
    frac: f64,
}

impl StereoResampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate: src_rate.max(1),
            dst_rate: dst_rate.max(1),
            prev: [0.0, 0.0],
            has_prev: false,
            frac: 0.0,
        }
    }

    pub fn reset(&mut self, src_rate: u32, dst_rate: u32) {
        self.src_rate = src_rate.max(1);
        self.dst_rate = dst_rate.max(1);
        self.prev = [0.0, 0.0];
        self.has_prev = false;
        self.frac = 0.0;
    }

    /// Resamples interleaved stereo `input` into `output` (appending to `output`).
    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        let in_frames = input.len() / 2;
        if in_frames == 0 {
            return;
        }
        if self.src_rate == self.dst_rate {
            output.extend_from_slice(&input[..in_frames * 2]);
            self.prev = [input[(in_frames - 1) * 2], input[(in_frames - 1) * 2 + 1]];
            self.has_prev = true;
            return;
        }

        let step = f64::from(self.src_rate) / f64::from(self.dst_rate);
        let mut pos = self.frac;
        if !self.has_prev {
            self.prev = [input[0], input[1]];
            self.has_prev = true;
        }

        let max_pos = in_frames as f64;
        while pos < max_pos {
            let idx = pos.floor() as isize;
            let t = (pos - idx as f64) as f32;
            let s0 = if idx <= 0 {
                self.prev
            } else {
                let i = ((idx - 1) as usize).min(in_frames - 1);
                [input[i * 2], input[i * 2 + 1]]
            };
            let s1 = {
                let i = (idx.max(0) as usize).min(in_frames - 1);
                [input[i * 2], input[i * 2 + 1]]
            };
            output.push(s0[0] + (s1[0] - s0[0]) * t);
            output.push(s0[1] + (s1[1] - s0[1]) * t);
            pos += step;
        }
        self.frac = pos - max_pos;
        self.prev = [input[(in_frames - 1) * 2], input[(in_frames - 1) * 2 + 1]];
    }
}

/// Converts interleaved `channels`-channel IEEE 754 `f32` little-endian bytes into
/// interleaved stereo `f32` in `out`.
pub(crate) fn mixdown_f32_le_to_stereo(src_bytes: &[u8], channels: u16, out: &mut Vec<f32>) {
    let ch = usize::from(channels.max(1));
    let frame_bytes = ch * 4;
    let frames = src_bytes.len() / frame_bytes;
    out.reserve(frames * 2);
    for frame in src_bytes.chunks_exact(frame_bytes) {
        let l = f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]);
        let r = if ch >= 2 {
            f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]])
        } else {
            l
        };
        out.push(l);
        out.push(r);
    }
}

/// Converts interleaved `channels`-channel signed 16-bit PCM (`i16` little-endian bytes) into
/// interleaved stereo `f32` in `out`.
#[cfg_attr(
    not(target_os = "android"),
    allow(
        dead_code,
        reason = "used by Android MediaCodec PCM16 output and unit tests"
    )
)]
pub(crate) fn mixdown_i16_le_to_stereo(src_bytes: &[u8], channels: u16, out: &mut Vec<f32>) {
    const SCALE: f32 = 1.0 / 32768.0;
    let ch = usize::from(channels.max(1));
    let frame_bytes = ch * 2;
    let frames = src_bytes.len() / frame_bytes;
    out.reserve(frames * 2);
    for frame in src_bytes.chunks_exact(frame_bytes) {
        let l = i16::from_le_bytes([frame[0], frame[1]]) as f32 * SCALE;
        let r = if ch >= 2 {
            i16::from_le_bytes([frame[2], frame[3]]) as f32 * SCALE
        } else {
            l
        };
        out.push(l);
        out.push(r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_tap_mixes_and_advances_clock_without_overwriting() {
        let (mut prod, cons, shared) = create_ring(48_000);
        shared.base_pts_us.store(0, Ordering::Release);
        // Push 480 stereo frames (10 ms at 48 kHz) of constant 0.5 / -0.5.
        for _ in 0..480 {
            prod.push(0.5).unwrap();
            prod.push(-0.5).unwrap();
        }
        let audio = MovieAudio::new(cons, Arc::clone(&shared));
        let (mut ctrl, mut tap) = audio_channel();
        ctrl.attach(audio, 0.5).unwrap();

        let mut mix = vec![0.25f32; 480 * 2];
        let frames = tap.mix_interleaved(&mut mix);
        assert_eq!(frames, 480);
        assert!((mix[0] - 0.5).abs() < 1e-6);
        assert!((mix[1] - 0.0).abs() < 1e-6);
        // 480 frames at 48 kHz == 10_000 us.
        assert_eq!(shared.clock_us(), Some(10_000));

        ctrl.clear();
        let mut silence = vec![0.0f32; 64];
        assert_eq!(tap.mix_interleaved(&mut silence), 0);
        ctrl.reclaim();
    }

    #[test]
    fn resampler_preserves_length_ratio() {
        let mut rs = StereoResampler::new(48_000, 44_100);
        let input = vec![0.5f32; 4800 * 2]; // 100 ms at 48 kHz
        let mut out = Vec::new();
        rs.process(&input, &mut out);
        let out_frames = out.len() / 2;
        assert!((4408..=4412).contains(&out_frames), "got {out_frames}");
        assert!(out.iter().all(|&s| (s - 0.5).abs() < 1e-5));
    }

    #[test]
    fn mixdown_i16_mono_and_stereo() {
        let mut out = Vec::new();
        let bytes = [
            0x00, 0x40, // +16384 = +0.5
            0x00, 0xC0, // -16384 = -0.5
        ];
        mixdown_i16_le_to_stereo(&bytes, 2, &mut out);
        assert_eq!(out, [0.5, -0.5]);

        out.clear();
        mixdown_i16_le_to_stereo(&bytes[0..2], 1, &mut out);
        assert_eq!(out, [0.5, 0.5]);
    }
}
