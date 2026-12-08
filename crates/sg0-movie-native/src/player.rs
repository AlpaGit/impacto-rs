//! Background-threaded movie player with bounded NV12 frame pooling, lock-free stereo audio
//! delivery, A/V synchronization, looping, and clean teardown.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rtrb::Producer;
use sg0_movies::{MovieInfo, Position};

use crate::audio::{AudioShared, MovieAudio, NO_PTS, StereoResampler, create_ring};
use crate::backend::{DecodedItem, PlatformDecoder};
use crate::nv12::{Nv12Frame, VideoInfo};
use crate::{MovieError, MovieSource, OpenOptions};

/// Maximum number of decoded NV12 frames buffered ahead of presentation (~333 ms at 30 fps,
/// ~30 MB recycled pool at 1080p). Absorbs mobile VPU reordering and network jitter without
/// blocking audio decoding or causing frame underruns.
const MAX_QUEUED_VIDEO_FRAMES: usize = 10;

/// Small presentation lead (4 ms) on the live clock so 30 fps frames (33.33 ms) landing just
/// past a 60 Hz tick boundary (16.67 ms) are not delayed by a full extra vblank (eliminates
/// 3-1-3-1 judder on 60/120 Hz displays).
const PRESENT_LEAD_US: i64 = 4_000;

/// Deadband (18 ms) within which discrete audio callback bursts (typically 10-20 ms on Android
/// AAudio/cpal) do not perturb the smooth monotonic clock.
const AUDIO_SYNC_DEADBAND_US: i64 = 18_000;

/// Drift threshold (180 ms) above which the clock snaps forward (or holds if audio is far behind)
/// instead of taking several seconds to slew back into sync.
const AUDIO_SYNC_SNAP_US: i64 = 180_000;

/// Result of polling [`MoviePlayer::poll_frame`] on the render thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollStatus {
    /// Decoder is still opening or decoding the very first frame (scripts wait).
    Loading,
    /// A new decoded frame became active; upload [`MoviePlayer::current_frame`] to the GPU.
    NewFrame,
    /// The previously uploaded frame is still current; no GPU upload is needed this tick.
    KeepFrame,
    /// A non-looping movie finished playing all of its frames.
    Ended,
    /// Decoding failed; inspect [`MoviePlayer::error`] for details.
    Failed,
}

#[derive(Debug, Default)]
struct FrameQueue {
    /// Decoded frames waiting for their presentation time (bounded by `MAX_QUEUED_VIDEO_FRAMES`).
    ready: VecDeque<Nv12Frame>,
    /// Recycled frame buffers returned by the render thread so the decoder never reallocates.
    pool: Vec<Nv12Frame>,
    /// Populated once the backend has opened the container and queried stream metadata.
    info: Option<VideoInfo>,
    /// True once a non-looping decoder has reached EOF and pushed its last frame.
    eof: bool,
    /// Fatal open or decode error from the background thread, if any.
    error: Option<String>,
}

struct SharedState {
    queue: Mutex<FrameQueue>,
    cv: Condvar,
    /// Shared with the HTTP Range reader on Android so `Drop` aborts blocked I/O promptly.
    stop: Arc<AtomicBool>,
}

/// Hardware-accelerated native MP4 player running on a dedicated background decode thread.
///
/// Steady-state playback performs zero heap allocations on both the render thread and the
/// audio callback thread: NV12 frame buffers are recycled through a bounded pool and stereo
/// `f32` audio flows through a wait-free ring buffer.
pub struct MoviePlayer {
    shared: Arc<SharedState>,
    audio_shared: Arc<AudioShared>,
    /// Consumer half of the audio stream until moved out via [`Self::take_audio`].
    audio: Option<MovieAudio>,
    /// Currently displayed frame, owned by the render thread between polls.
    current: Option<Nv12Frame>,
    looping: bool,
    /// Playback clock state (render thread only).
    clock: PlaybackClock,
    /// Cached stream metadata once opened.
    info: Option<VideoInfo>,
    /// True after transitioning into [`PollStatus::Ended`].
    ended: bool,
    /// Cached error string once failed.
    error: Option<String>,
    thread: Option<JoinHandle<()>>,
}

struct PlaybackClock {
    /// Smooth strictly-monotonic playback timestamp in timeline microseconds and the `Instant`
    /// at which it was last updated. `None` until the first video frame is presented.
    cursor: Option<(i64, Instant)>,
    /// Frozen clock value while paused.
    paused_at_us: Option<i64>,
    paused: bool,
}

impl PlaybackClock {
    fn new() -> Self {
        Self {
            cursor: None,
            paused_at_us: None,
            paused: false,
        }
    }

    fn set_paused(
        &mut self,
        paused: bool,
        now: Instant,
        audio_shared: &AudioShared,
        has_audio: bool,
    ) {
        if self.paused == paused {
            return;
        }
        if paused {
            let current = self.now_us(now, audio_shared, has_audio);
            self.paused_at_us = current;
            self.paused = true;
            audio_shared.paused.store(true, Ordering::Release);
        } else {
            self.paused = false;
            audio_shared.paused.store(false, Ordering::Release);
            if let Some(at) = self.paused_at_us.take() {
                self.cursor = Some((at, now));
            }
        }
    }

    fn start_if_unset(&mut self, start_pts_us: i64, now: Instant) {
        if self.cursor.is_none() {
            self.cursor = Some((start_pts_us, now));
        }
    }

    fn now_us(&mut self, now: Instant, audio_shared: &AudioShared, has_audio: bool) -> Option<i64> {
        if self.paused {
            return self.paused_at_us;
        }
        let (prev_us, prev_inst) = self.cursor?;
        let dt_us =
            i64::try_from(now.saturating_duration_since(prev_inst).as_micros()).unwrap_or(0);
        if dt_us == 0 {
            return Some(prev_us);
        }
        let advanced = prev_us.saturating_add(dt_us);
        let mut smooth_us = advanced;

        if has_audio
            && !audio_shared.eof.load(Ordering::Acquire)
            && audio_shared.frames_consumed.load(Ordering::Acquire) > 0
            && let Some(audio_us) = audio_shared.clock_us()
        {
            let drift = audio_us.saturating_sub(advanced);
            if drift > AUDIO_SYNC_SNAP_US {
                // Audio jumped far ahead (e.g. render thread stalled): snap forward to resync.
                smooth_us = audio_us;
            } else if drift < -AUDIO_SYNC_SNAP_US {
                // Audio fell far behind (e.g. device stall): hold video without moving backwards.
                smooth_us = prev_us;
            } else if drift.abs() > AUDIO_SYNC_DEADBAND_US {
                // Gentle proportional slew outside the callback-jitter deadband, clamped to at
                // most ~10% rate adjustment and strictly non-decreasing.
                let excess = if drift > 0 {
                    drift - AUDIO_SYNC_DEADBAND_US
                } else {
                    drift + AUDIO_SYNC_DEADBAND_US
                };
                let max_adj = dt_us / 10;
                let adj = (excess / 8).clamp(-max_adj, max_adj);
                smooth_us = advanced.saturating_add(adj).max(prev_us);
            }
        }

        self.cursor = Some((smooth_us, now));
        Some(smooth_us)
    }
}

impl MoviePlayer {
    /// Opens `source` and starts hardware-accelerated decoding on a background thread.
    ///
    /// Opening happens asynchronously on the decoder thread so HTTP(S) streams and codec
    /// initialization never stall the render thread. Call [`Self::poll_frame`] each frame;
    /// it reports [`PollStatus::Loading`] until the first frame is ready, then
    /// [`PollStatus::NewFrame`].
    ///
    /// # Errors
    /// Returns [`MovieError::Thread`] if the OS cannot spawn the decoder thread.
    pub fn open(source: MovieSource, options: OpenOptions) -> Result<Self, MovieError> {
        let sample_rate = options.audio_sample_rate.max(8_000);
        let (audio_prod, audio_cons, audio_shared) = create_ring(sample_rate);
        // Hold audio playback until the first video frame is presented so audio decoded while
        // the video codec warms up cannot race ahead and trigger startup video frame drops.
        audio_shared.started.store(false, Ordering::Release);
        let audio = options
            .decode_audio
            .then(|| MovieAudio::new(audio_cons, Arc::clone(&audio_shared)));

        // Shared between render thread and background decoder thread.
        let shared = Arc::new(SharedState {
            queue: Mutex::new(FrameQueue {
                ready: VecDeque::with_capacity(MAX_QUEUED_VIDEO_FRAMES + 1),
                pool: Vec::with_capacity(MAX_QUEUED_VIDEO_FRAMES + 2),
                info: None,
                eof: false,
                error: None,
            }),
            cv: Condvar::new(),
            // Shared with platform decoder (e.g. Android HttpRangeReader) to abort I/O on drop.
            stop: Arc::new(AtomicBool::new(false)),
        });

        let bg_shared = Arc::clone(&shared);
        let bg_audio = Arc::clone(&audio_shared);
        let looping = options.looping;
        let decode_audio = options.decode_audio;

        let thread = thread::Builder::new()
            .name("sg0-movie-dec".into())
            .spawn(move || {
                decoder_loop(
                    source,
                    sample_rate,
                    looping,
                    decode_audio,
                    bg_shared,
                    audio_prod,
                    bg_audio,
                );
            })
            .map_err(MovieError::Thread)?;

        Ok(Self {
            shared,
            audio_shared,
            audio,
            current: None,
            looping,
            clock: PlaybackClock::new(),
            info: None,
            ended: false,
            error: None,
            thread: Some(thread),
        })
    }

    /// Takes ownership of the [`MovieAudio`] consumer to move it onto the audio thread
    /// (for example via [`crate::AudioControl::attach`]). Returns `None` if already taken
    /// or if [`OpenOptions::decode_audio`] was false.
    pub fn take_audio(&mut self) -> Option<MovieAudio> {
        self.audio.take()
    }

    /// Discards the internal [`MovieAudio`] consumer if it was not taken, letting the decoder
    /// skip audio buffering on silent playback.
    pub fn discard_audio(&mut self) {
        self.audio = None;
    }

    /// Mixes movie stereo `f32` audio into `out` scaled by `gain` if [`Self::take_audio`] has
    /// not been called. Wait-free and allocation-free.
    pub fn mix_audio(&mut self, out: &mut [f32], gain: f32) -> usize {
        match &mut self.audio {
            Some(audio) => audio.mix_into(out, gain),
            None => 0,
        }
    }

    /// Reads movie stereo `f32` audio into `out` (zero-filling any shortfall) if
    /// [`Self::take_audio`] has not been called. Wait-free and allocation-free.
    pub fn read_audio(&mut self, out: &mut [f32]) -> usize {
        match &mut self.audio {
            Some(audio) => audio.read_into(out),
            None => {
                out.fill(0.0);
                0
            }
        }
    }

    /// Sets the linear volume gain used by [`MovieAudio::mix_into_with_current_gain`].
    pub fn set_gain(&self, gain: f32) {
        self.audio_shared.set_gain(gain);
    }

    /// Pauses or resumes playback clock and audio consumption.
    pub fn set_paused(&mut self, paused: bool) {
        let has_audio = self.info.is_some_and(|i| i.has_audio);
        self.clock
            .set_paused(paused, Instant::now(), &self.audio_shared, has_audio);
    }

    /// Stream metadata, available once the decoder has opened the media container.
    pub fn video_info(&self) -> Option<VideoInfo> {
        self.info
    }

    /// Fatal error message if [`Self::poll_frame`] returned [`PollStatus::Failed`].
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Currently active decoded NV12 frame, if any frame has been presented.
    pub fn current_frame(&self) -> Option<&Nv12Frame> {
        self.current.as_ref()
    }

    /// Media presentation time of the current frame in whole milliseconds.
    pub fn pts_ms(&self) -> Option<u64> {
        if self.ended {
            return None;
        }
        self.current.as_ref().map(Nv12Frame::pts_ms)
    }

    /// Media presentation time of the current frame in seconds.
    pub fn pts_seconds(&self) -> Option<f64> {
        if self.ended {
            return None;
        }
        self.current.as_ref().map(Nv12Frame::pts_seconds)
    }

    /// Converts the current playback timestamp into the 30 fps frame position seen by
    /// STEINS;GATE 0's SC3 scripts (`sg0_movies::MovieInfo::position`).
    ///
    /// Follows the VM's three-state movie contract: `None` while loading, `Some(Position)`
    /// from the first decoded frame, and `None` once the movie ends.
    pub fn position(&self, info: &MovieInfo) -> Option<Position> {
        let seconds = self.pts_seconds()?;
        let shown = info.frame_at(seconds);
        info.position(shown, self.looping)
    }

    /// Polls for the frame due at the current playback time (audio clock when audio is active,
    /// monotonic wall clock otherwise). Never blocks or allocates.
    pub fn poll_frame(&mut self) -> PollStatus {
        self.poll_with_clock(None)
    }

    /// Polls for the frame due at an explicit monotonic playback timestamp `target_pts_us`
    /// (in microseconds). Useful for deterministic testing or externally driven clocks.
    pub fn poll_frame_at(&mut self, target_pts_us: i64) -> PollStatus {
        self.poll_with_clock(Some(target_pts_us))
    }

    /// Blocks until the next decoded video frame arrives (ignoring wall-clock pacing) or the
    /// stream ends/fails. Useful for fast headless verification and frame extraction tests.
    pub fn next_frame_blocking(&mut self) -> PollStatus {
        if self.error.is_some() {
            return PollStatus::Failed;
        }
        if self.ended {
            return PollStatus::Ended;
        }
        let mut guard = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if self.info.is_none() {
                self.info = guard.info;
            }
            if let Some(frame) = guard.ready.pop_front() {
                if self.current.is_none() {
                    self.audio_shared.started.store(true, Ordering::Release);
                }
                if let Some(old) = self.current.replace(frame) {
                    guard.pool.push(old);
                }
                self.shared.cv.notify_all();
                return PollStatus::NewFrame;
            }
            if let Some(err) = guard.error.take() {
                self.error = Some(err);
                return PollStatus::Failed;
            }
            if guard.eof {
                self.ended = true;
                return PollStatus::Ended;
            }
            guard = self
                .shared
                .cv
                .wait(guard)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    fn poll_with_clock(&mut self, explicit_clock_us: Option<i64>) -> PollStatus {
        if self.error.is_some() {
            return PollStatus::Failed;
        }
        if self.ended {
            return PollStatus::Ended;
        }

        let now = Instant::now();
        let mut guard = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());

        if self.info.is_none() {
            self.info = guard.info;
        }
        if let Some(err) = guard.error.take() {
            self.error = Some(err);
            return PollStatus::Failed;
        }

        let has_audio = self.info.is_some_and(|i| i.has_audio);

        // Present the very first frame immediately once decoded so scripts transition out of
        // Waiting without an unnecessary delay, and anchor both video clock and audio output
        // on this exact frame so A/V start in lockstep.
        if self.current.is_none() {
            if let Some(first) = guard.ready.pop_front() {
                let first_pts = first.timeline_pts_us;
                self.current = Some(first);
                self.clock.start_if_unset(first_pts, now);
                self.audio_shared.started.store(true, Ordering::Release);
                self.shared.cv.notify_all();
                return PollStatus::NewFrame;
            }
            if guard.eof {
                self.ended = true;
                return PollStatus::Ended;
            }
            return PollStatus::Loading;
        }

        let due_us = match explicit_clock_us {
            Some(us) => us,
            None => match self.clock.now_us(now, &self.audio_shared, has_audio) {
                Some(us) => us.saturating_add(PRESENT_LEAD_US),
                None => return PollStatus::KeepFrame,
            },
        };

        let mut updated = false;
        while let Some(front) = guard.ready.front() {
            if front.timeline_pts_us <= due_us {
                // INVARIANT: `front()` just returned `Some`.
                let next = guard.ready.pop_front().unwrap();
                if let Some(old) = self.current.replace(next) {
                    guard.pool.push(old);
                }
                updated = true;
            } else {
                break;
            }
        }

        if updated {
            self.shared.cv.notify_all();
            return PollStatus::NewFrame;
        }

        if guard.eof && guard.ready.is_empty() {
            self.ended = true;
            return PollStatus::Ended;
        }

        PollStatus::KeepFrame
    }
}

impl Drop for MoviePlayer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.audio_shared.closed.store(true, Ordering::Release);
        self.shared.cv.notify_all();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Low-level synchronous hardware decoder (no background thread). Useful for direct
/// frame-by-frame inspection or custom scheduling.
pub struct Decoder {
    inner: PlatformDecoder,
    target_audio_rate: u32,
    resampler: StereoResampler,
    raw_audio: Vec<f32>,
}

/// One item returned by [`Decoder::read_next`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodedPacket {
    Video,
    Audio { pts_us: i64 },
    Eof,
}

impl Decoder {
    /// Opens `source` synchronously using the platform hardware decoder.
    ///
    /// # Errors
    /// Returns [`MovieError`] when the source cannot be opened or has no decodable video track.
    pub fn open(source: &MovieSource, options: OpenOptions) -> Result<Self, MovieError> {
        let rate = options.audio_sample_rate.max(8_000);
        let cancel = Arc::new(AtomicBool::new(false));
        let inner = PlatformDecoder::open(source, rate, options.decode_audio, cancel)?;
        let info = inner.video_info();
        let src_rate = if info.audio_sample_rate > 0 {
            info.audio_sample_rate
        } else {
            rate
        };
        Ok(Self {
            inner,
            target_audio_rate: rate,
            resampler: StereoResampler::new(src_rate, rate),
            raw_audio: Vec::with_capacity(4096),
        })
    }

    pub fn video_info(&self) -> VideoInfo {
        self.inner.video_info()
    }

    /// Decodes the next video frame (into `frame_out`) or audio packet (appended as stereo
    /// `f32` at `options.audio_sample_rate` into `audio_out`).
    ///
    /// # Errors
    /// Returns [`MovieError`] on a platform decoder failure.
    pub fn read_next(
        &mut self,
        frame_out: &mut Nv12Frame,
        audio_out: &mut Vec<f32>,
    ) -> Result<DecodedPacket, MovieError> {
        self.raw_audio.clear();
        match self.inner.read_next(frame_out, &mut self.raw_audio)? {
            DecodedItem::Video => {
                frame_out.timeline_pts_us = frame_out.pts_us;
                Ok(DecodedPacket::Video)
            }
            DecodedItem::Audio { pts_us } => {
                let src_rate = self.inner.video_info().audio_sample_rate;
                if src_rate > 0 && src_rate != self.target_audio_rate {
                    self.resampler.process(&self.raw_audio, audio_out);
                } else {
                    audio_out.extend_from_slice(&self.raw_audio);
                }
                Ok(DecodedPacket::Audio { pts_us })
            }
            DecodedItem::Eof => Ok(DecodedPacket::Eof),
        }
    }

    /// Seeks back to the beginning of the stream for looping.
    ///
    /// # Errors
    /// Returns [`MovieError`] if the platform decoder cannot seek.
    pub fn seek_start(&mut self) -> Result<(), MovieError> {
        let src_rate = self.inner.video_info().audio_sample_rate.max(1);
        self.resampler.reset(src_rate, self.target_audio_rate);
        self.inner.seek_start()
    }
}

fn decoder_loop(
    source: MovieSource,
    target_audio_rate: u32,
    looping: bool,
    decode_audio: bool,
    shared: Arc<SharedState>,
    mut audio_prod: Producer<f32>,
    audio_shared: Arc<AudioShared>,
) {
    let mut backend = match PlatformDecoder::open(
        &source,
        target_audio_rate,
        decode_audio,
        Arc::clone(&shared.stop),
    ) {
        Ok(b) => b,
        Err(err) => {
            tracing::warn!(%err, "native movie open failed");
            let mut guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            guard.error = Some(err.to_string());
            shared.cv.notify_all();
            audio_shared.closed.store(true, Ordering::Release);
            return;
        }
    };

    let info = backend.video_info();
    {
        let mut guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        guard.info = Some(info);
        shared.cv.notify_all();
    }

    let mut src_audio_rate = if info.audio_sample_rate > 0 {
        info.audio_sample_rate
    } else {
        target_audio_rate
    };
    let mut resampler = StereoResampler::new(src_audio_rate, target_audio_rate);
    // Reusable scratch buffers: allocated once on the decoder thread, never inside the loop.
    let mut raw_audio = Vec::<f32>::with_capacity(4096);
    let mut resampled_audio = Vec::<f32>::with_capacity(4096);

    let mut timeline_offset_us: i64 = 0;
    let mut last_raw_video_pts_us: i64 = 0;
    let mut last_video_delta_us: i64 = 33_333;
    let mut seen_video_in_loop = false;

    let mut working_frame: Option<Nv12Frame> = None;

    while !shared.stop.load(Ordering::Acquire) {
        // Wait while the video queue is already full so we keep memory strictly bounded.
        let mut frame = match working_frame.take() {
            Some(f) => f,
            None => {
                let mut guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
                while guard.ready.len() >= MAX_QUEUED_VIDEO_FRAMES
                    && !shared.stop.load(Ordering::Acquire)
                {
                    guard = shared.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                guard.pool.pop().unwrap_or_default()
            }
        };

        raw_audio.clear();
        match backend.read_next(&mut frame, &mut raw_audio) {
            Ok(DecodedItem::Video) => {
                if seen_video_in_loop && frame.pts_us > last_raw_video_pts_us {
                    last_video_delta_us =
                        (frame.pts_us - last_raw_video_pts_us).clamp(1_000, 100_000);
                }
                last_raw_video_pts_us = frame.pts_us;
                seen_video_in_loop = true;
                frame.timeline_pts_us = timeline_offset_us.saturating_add(frame.pts_us);

                let mut guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
                guard.info = Some(backend.video_info());
                guard.ready.push_back(frame);
                shared.cv.notify_all();
            }
            Ok(DecodedItem::Audio { pts_us }) => {
                // Keep the unused frame buffer for the next iteration without locking.
                working_frame = Some(frame);

                if !decode_audio || raw_audio.is_empty() || audio_prod.is_abandoned() {
                    continue;
                }
                let latest_rate = backend.video_info().audio_sample_rate;
                if latest_rate > 0 && latest_rate != src_audio_rate {
                    src_audio_rate = latest_rate;
                    resampler.reset(src_audio_rate, target_audio_rate);
                }

                let timeline_pts = timeline_offset_us.saturating_add(pts_us);
                let _ = audio_shared.base_pts_us.compare_exchange(
                    NO_PTS,
                    timeline_pts,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );

                resampled_audio.clear();
                resampler.process(&raw_audio, &mut resampled_audio);

                let mut offset = 0usize;
                while offset < resampled_audio.len() && !shared.stop.load(Ordering::Acquire) {
                    if audio_prod.is_abandoned() {
                        break;
                    }
                    let free = audio_prod.slots() & !1;
                    if free >= 2 {
                        let n = (resampled_audio.len() - offset).min(free) & !1;
                        if let Ok(mut chunk) = audio_prod.write_chunk(n) {
                            let (first, second) = chunk.as_mut_slices();
                            let f_len = first.len();
                            first.copy_from_slice(&resampled_audio[offset..offset + f_len]);
                            second.copy_from_slice(&resampled_audio[offset + f_len..offset + n]);
                            chunk.commit_all();
                            offset += n;
                        }
                    } else {
                        let guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
                        // Safety valve: if a weirdly interleaved file fills the entire 500 ms audio
                        // ring before even the first video frame is decoded, release audio playback
                        // so the audio thread drains the ring and unblocks video decoding.
                        if !audio_shared.started.load(Ordering::Acquire) && guard.ready.is_empty() {
                            audio_shared.started.store(true, Ordering::Release);
                        }
                        let _ = shared
                            .cv
                            .wait_timeout(guard, Duration::from_millis(4))
                            .unwrap_or_else(|e| e.into_inner());
                    }
                }
            }
            Ok(DecodedItem::Eof) => {
                working_frame = Some(frame);
                if looping && seen_video_in_loop {
                    timeline_offset_us = timeline_offset_us
                        .saturating_add(last_raw_video_pts_us)
                        .saturating_add(last_video_delta_us);
                    last_raw_video_pts_us = 0;
                    seen_video_in_loop = false;
                    resampler.reset(src_audio_rate, target_audio_rate);
                    if let Err(err) = backend.seek_start() {
                        tracing::warn!(%err, "native movie loop seek failed");
                        let mut guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
                        guard.error = Some(err.to_string());
                        shared.cv.notify_all();
                        break;
                    }
                } else {
                    audio_shared.eof.store(true, Ordering::Release);
                    let mut guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
                    guard.eof = true;
                    shared.cv.notify_all();
                    break;
                }
            }
            Err(err) => {
                tracing::warn!(%err, "native movie decode failed");
                let mut guard = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
                guard.error = Some(err.to_string());
                shared.cv.notify_all();
                break;
            }
        }
    }

    audio_shared.eof.store(true, Ordering::Release);
    audio_shared.closed.store(true, Ordering::Release);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn missing_file_reports_failed_cleanly() {
        let missing = PathBuf::from("nonexistent_sg0_movie_12345.mp4");
        assert!(
            Decoder::open(&MovieSource::File(missing.clone()), OpenOptions::default()).is_err()
        );

        let mut player =
            MoviePlayer::open(MovieSource::File(missing), OpenOptions::default()).unwrap();
        assert_eq!(player.next_frame_blocking(), PollStatus::Failed);
        assert!(player.error().is_some());
    }

    #[test]
    fn clock_stays_unset_before_first_frame_and_monotonic_under_audio_burst_jitter() {
        let audio = AudioShared::new(48_000);
        audio.base_pts_us.store(0, Ordering::Release);

        let mut clock = PlaybackClock::new();
        let t0 = Instant::now();
        // Before the first video frame is presented, clock must not advance.
        assert_eq!(clock.now_us(t0, &audio, true), None);

        clock.start_if_unset(0, t0);
        let mut prev = 0i64;
        // Simulate 60 Hz display ticks (16.667 ms) while audio delivers 20 ms bursts (960 frames)
        // with jitter. The clock must remain strictly monotonic and stay within the deadband.
        let mut audio_ms = 0u64;
        for tick in 1..=120u64 {
            let now = t0 + Duration::from_micros(tick * 16_667);
            let elapsed_ms = (tick * 16_667) / 1_000;
            while audio_ms + 20 <= elapsed_ms {
                audio_ms += 20;
                audio.frames_consumed.fetch_add(960, Ordering::Release);
            }
            let cur = clock.now_us(now, &audio, true).unwrap();
            assert!(
                cur >= prev,
                "clock moved backwards at tick {tick}: {cur} < {prev}"
            );
            let step = cur - prev;
            assert!(
                (15_000..=18_500).contains(&step),
                "unexpectedly jagged clock step at tick {tick}: {step} us"
            );
            prev = cur;
        }
    }

    #[test]
    fn clock_slews_on_drift_holds_on_audio_stall_and_pauses_cleanly() {
        let audio = AudioShared::new(48_000);
        audio.base_pts_us.store(0, Ordering::Release);
        let mut clock = PlaybackClock::new();
        let t0 = Instant::now();
        clock.start_if_unset(0, t0);

        // Put audio 60 ms ahead of wall clock (outside 18 ms deadband, below 180 ms snap).
        // 60 ms + 16.667 ms = ~76.667 ms -> 3680 stereo frames at 48 kHz.
        audio.frames_consumed.store(3680, Ordering::Release);
        let t1 = t0 + Duration::from_micros(16_667);
        let c1 = clock.now_us(t1, &audio, true).unwrap();
        // Should advance faster than 16_667 us (slewing towards audio) without snapping all 60 ms.
        assert!(c1 > 16_667 && c1 < 25_000, "unexpected slew c1={c1}");

        // Pause for 500 ms and resume: clock must not jump over the paused interval.
        clock.set_paused(true, t1, &audio, true);
        let t_pause = t1 + Duration::from_millis(500);
        assert_eq!(clock.now_us(t_pause, &audio, true), Some(c1));
        clock.set_paused(false, t_pause, &audio, true);
        let t2 = t_pause + Duration::from_micros(16_667);
        let c2 = clock.now_us(t2, &audio, true).unwrap();
        assert!(c2 >= c1 && c2 - c1 < 25_000, "pause jumped: {c1} -> {c2}");

        // Large negative drift (> 180 ms behind) must hold rather than jump backwards.
        audio.frames_consumed.store(1, Ordering::Release);
        let t3 = t2 + Duration::from_millis(250);
        let c3 = clock.now_us(t3, &audio, true).unwrap();
        assert_eq!(c3, c2, "clock should hold when audio is >180 ms behind");

        // Large positive drift (> 180 ms ahead) snaps forward cleanly.
        audio.frames_consumed.store(48_000, Ordering::Release); // 1_000_000 us
        let t4 = t3 + Duration::from_micros(16_667);
        let c4 = clock.now_us(t4, &audio, true).unwrap();
        assert_eq!(c4, 1_000_000);
    }

    #[test]
    fn audio_gate_holds_playback_until_first_video_frame_starts() {
        let (mut prod, cons, shared) = create_ring(48_000);
        shared.started.store(false, Ordering::Release);
        shared.base_pts_us.store(0, Ordering::Release);
        for _ in 0..480 {
            prod.push(0.5).unwrap();
            prod.push(0.5).unwrap();
        }
        let mut audio = MovieAudio::new(cons, Arc::clone(&shared));
        let mut buf = vec![0.0f32; 960];

        // While waiting for video frame 0, audio stays silent and does not advance the clock.
        assert_eq!(audio.mix_into(&mut buf, 1.0), 0);
        assert_eq!(shared.frames_consumed.load(Ordering::Acquire), 0);
        assert!(buf.iter().all(|&s| s == 0.0));

        // Once the first video frame is presented, audio starts immediately from sample 0.
        shared.started.store(true, Ordering::Release);
        assert_eq!(audio.mix_into(&mut buf, 1.0), 480);
        assert_eq!(shared.frames_consumed.load(Ordering::Acquire), 480);
        assert!((buf[0] - 0.5).abs() < 1e-6);
    }
}
