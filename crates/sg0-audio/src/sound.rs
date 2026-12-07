//! A sound in two halves joined by a wait-free ring of PCM: the [`Feeder`] decodes (on the
//! decoder thread, or in the web worker), the [`Reader`] resamples and mixes (on the audio
//! thread).
//!
//! The decoder cannot run on the audio thread: symphonia allocates every Ogg packet it reads.
//! Only the compressed file and a ring of 8192 frames (64 KB in stereo) stay in memory: a
//! 5-minute track costs its Ogg size (about 4 MB), never its 100 MB of PCM.

use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use impacto_assets::{AudioError, MAX_CHUNK_FRAMES, VorbisStream};
use rtrb::{Consumer, Producer, RingBuffer};

/// Frames of decoded audio buffered ahead of the mixer: 170 ms at 48 kHz.
const RING_FRAMES: usize = 8192;
/// Frames the reader takes from the ring at a time.
const READ_FRAMES: usize = 256;
/// Loop decision shared by both halves: not played yet, plays to its end, loops.
const LOOP_UNDECIDED: u8 = 0;
const LOOP_ONCE: u8 = 1;
const LOOP_ALWAYS: u8 = 2;

/// Frames kept before the read position for the interpolation.
const HISTORY: usize = 1;
/// Frames the interpolation reads after the read position.
const LOOKAHEAD: usize = 2;

#[derive(Debug, thiserror::Error)]
pub enum SoundError {
    #[error(transparent)]
    Decode(#[from] AudioError),
    #[error("{0} channels: the game's sounds are mono or stereo")]
    Channels(u8),
}

/// A sound file ready to play: headers read, the first 170 ms decoded.
///
/// Built on the game thread, which allocates; [`crate::Controller`] then sends the decoding
/// half to the decoders and the playing half to the mixer.
pub struct Sound {
    pub(crate) reader: Reader,
    pub(crate) feeder: Feeder,
}

impl Sound {
    /// Opens Ogg Vorbis file `file` (its id in its archive, reported back by the
    /// [`crate::Controller`]) and decodes its beginning.
    ///
    /// # Errors
    /// [`SoundError::Decode`] when the data is not Ogg Vorbis or does not decode,
    /// [`SoundError::Channels`] beyond stereo.
    pub fn vorbis(file: u32, data: Arc<[u8]>) -> Result<Self, SoundError> {
        let stream = VorbisStream::new(Cursor::new(data))?;
        let info = *stream.info();
        if info.channels == 0 || info.channels > 2 {
            return Err(SoundError::Channels(info.channels));
        }
        // `LOOPLENGTH` does not end the loop: Game.exe loops at the end of the stream
        // (0x4c8de0 reads it only to test that a loop tag exists).
        let loop_start = info.loop_start.unwrap_or(0);
        // Boxed: a decoder is 1.5 KB, moved between threads.
        let decoder = Decoder::Vorbis(Box::new(stream));
        let format = Format {
            rate: info.sample_rate,
            channels: info.channels,
            loop_start,
            frames: info.frames,
        };
        Self::new(file, decoder, format)
    }

    fn new(file: u32, decoder: Decoder, format: Format) -> Result<Self, SoundError> {
        let Format {
            rate,
            channels,
            loop_start,
            frames,
        } = format;
        let (tx, rx) = RingBuffer::new(RING_FRAMES * usize::from(channels));
        // Shared by the two halves, which live on two threads.
        let looping = Arc::new(AtomicU8::new(LOOP_UNDECIDED));
        let mut feeder = Feeder {
            decoder,
            tx: Some(tx),
            loop_start,
            looping: Arc::clone(&looping),
            pending: Vec::with_capacity(MAX_CHUNK_FRAMES * usize::from(channels)),
            sent: 0,
        };
        feeder.fill()?;
        let mut buf = Vec::with_capacity((HISTORY + READ_FRAMES + LOOKAHEAD) * 2);
        // Silence before the first frame.
        buf.resize(HISTORY * 2, 0.0);
        let reader = Reader {
            file,
            rate,
            channels,
            frames,
            loop_start,
            looping,
            stop_at: None,
            rx,
            buf,
            pos: (HISTORY as u64) << 32,
            played: 0,
            end: None,
        };
        Ok(Self { reader, feeder })
    }

    /// The file's id in its archive.
    pub fn file(&self) -> u32 {
        self.reader.file
    }

    /// Frames per second of the file.
    pub fn rate(&self) -> u32 {
        self.reader.rate
    }

    /// A sound of interleaved PCM, cut in chunks of `chunk` frames like decoder packets.
    #[cfg(test)]
    pub(crate) fn pcm(
        file: u32,
        samples: Arc<[f32]>,
        rate: u32,
        channels: u8,
        loop_start: u64,
        chunk: usize,
    ) -> Self {
        // Lossless: test data.
        let frames = Some((samples.len() / usize::from(channels)) as u64);
        let decoder = Decoder::Pcm {
            samples,
            channels: usize::from(channels),
            next: 0,
            chunk,
        };
        let format = Format {
            rate,
            channels,
            loop_start,
            frames,
        };
        // INVARIANT: PCM decoding cannot fail.
        Self::new(file, decoder, format).expect("PCM decodes")
    }
}

struct Format {
    rate: u32,
    channels: u8,
    loop_start: u64,
    /// Frames of the file, when its headers say.
    frames: Option<u64>,
}

/// The decoding half: fills the ring, loops at `LOOPSTART`, and drops its end of the ring
/// when the sound ends, which tells the reader.
pub(crate) struct Feeder {
    decoder: Decoder,
    tx: Option<Producer<f32>>,
    loop_start: u64,
    /// Decided when the sound is played, until then decoding stops at the end of the file;
    /// `BGMstop` may end the loop later.
    looping: Arc<AtomicU8>,
    /// The last decoded packet, sent from `sent` on as room frees up.
    pending: Vec<f32>,
    sent: usize,
}

enum Decoder {
    Vorbis(Box<VorbisStream<'static>>),
    /// Interleaved PCM, for tests of the mixer without Ogg files.
    #[cfg(test)]
    Pcm {
        samples: Arc<[f32]>,
        channels: usize,
        next: usize,
        chunk: usize,
    },
}

impl Feeder {
    pub(crate) fn set_looped(&mut self, looped: bool) {
        let state = if looped { LOOP_ALWAYS } else { LOOP_ONCE };
        self.looping.store(state, Ordering::Relaxed);
    }

    /// Whether the feeder still has a reader to feed and audio to give.
    pub(crate) fn is_active(&self) -> bool {
        self.tx.as_ref().is_some_and(|tx| !tx.is_abandoned())
    }

    /// Decodes until the ring is full or the sound ends.
    ///
    /// # Errors
    /// [`AudioError`] from the decoder; the sound then ends.
    pub(crate) fn fill(&mut self) -> Result<(), AudioError> {
        let result = self.fill_inner();
        if result.is_err() {
            self.tx = None;
        }
        result
    }

    fn fill_inner(&mut self) -> Result<(), AudioError> {
        let mut looped_once = false;
        loop {
            let Some(tx) = self.tx.as_mut() else {
                return Ok(());
            };
            if self.sent < self.pending.len() {
                let n = tx.slots().min(self.pending.len() - self.sent);
                if n == 0 {
                    return Ok(());
                }
                // INVARIANT: `n` is at most the free slots.
                let chunk = tx.write_chunk_uninit(n).expect("free slots");
                chunk.fill_from_iter(self.pending[self.sent..self.sent + n].iter().copied());
                self.sent += n;
                continue;
            }
            let chunk = match &mut self.decoder {
                Decoder::Vorbis(stream) => stream.next_chunk()?,
                #[cfg(test)]
                Decoder::Pcm {
                    samples,
                    channels,
                    next,
                    chunk,
                } => {
                    let start = (*next).min(samples.len());
                    let end = (start + *chunk * *channels).min(samples.len());
                    *next = end;
                    (end > start).then(|| &samples[start..end])
                }
            };
            if let Some(chunk) = chunk {
                self.pending.clear();
                self.pending.extend_from_slice(chunk);
                self.sent = 0;
                looped_once = false;
                continue;
            }
            match self.looping.load(Ordering::Relaxed) {
                // Not played yet: wait for the decision.
                LOOP_UNDECIDED => return Ok(()),
                LOOP_ALWAYS if !looped_once => {
                    looped_once = true;
                    let frame = self.loop_start;
                    match &mut self.decoder {
                        Decoder::Vorbis(stream) => stream.seek(frame)?,
                        #[cfg(test)]
                        Decoder::Pcm {
                            next,
                            samples,
                            channels,
                            ..
                        } => {
                            *next = usize::try_from(frame).map_or(samples.len(), |f| f * *channels);
                        }
                    }
                }
                // Ended, or a loop that yields nothing.
                _ => {
                    self.tx = None;
                    return Ok(());
                }
            }
        }
    }
}

/// The playing half: reads the ring, resamples, mixes.
pub(crate) struct Reader {
    file: u32,
    rate: u32,
    channels: u8,
    /// Frames of the file, when known.
    frames: Option<u64>,
    loop_start: u64,
    looping: Arc<AtomicU8>,
    /// Played frames at which the sound ends: the next end of the file once a loop ended.
    stop_at: Option<u64>,
    rx: Consumer<f32>,
    /// Frames taken from the ring, as interleaved stereo, `HISTORY` frames before `pos`.
    buf: Vec<f32>,
    /// Read position in `buf`, in frames, 32.32 fixed point.
    pos: u64,
    /// Source frames consumed since the start, loops included.
    played: u64,
    /// Once the feeder is done: the frame of `buf` where the sound ends (silence after it).
    end: Option<usize>,
}

impl Reader {
    pub(crate) fn file(&self) -> u32 {
        self.file
    }

    pub(crate) fn rate(&self) -> u32 {
        self.rate
    }

    pub(crate) fn played(&self) -> u64 {
        self.played
    }

    /// Frames of the file, 0 when unknown.
    pub(crate) fn frames(&self) -> u64 {
        self.frames.unwrap_or(0)
    }

    /// Lets a looping sound play to the next end of its file and stop there (`BGMstop` with
    /// a non-zero byte clears the player's loop flag, `Game.exe` 0x480d30 then 0x4c7b20).
    pub(crate) fn end_loop(&mut self) {
        let was = self.looping.swap(LOOP_ONCE, Ordering::Relaxed);
        if was != LOOP_ALWAYS {
            self.looping.store(was, Ordering::Relaxed);
            return;
        }
        // The decoder may have looped ahead already: stop at the end of the pass playing.
        let Some(frames) = self.frames else { return };
        let period = frames.saturating_sub(self.loop_start).max(1);
        let past = self.played.saturating_sub(frames);
        self.stop_at = Some(if self.played < frames {
            frames
        } else {
            frames + past.div_ceil(period).max(1) * period
        });
    }

    fn buffered(&self) -> usize {
        self.buf.len() / 2
    }

    /// Adds `gain`-scaled stereo frames to `out` (interleaved stereo), reading `step` source
    /// frames per output frame (32.32), with the gain moving by `gain_step` per frame, and
    /// adds the squares of the samples (before gain) to `energy`.
    ///
    /// Returns `false` once the sound ended. When the decoder falls behind, the rest of `out`
    /// stays silent and the sound resumes where it was on the next call.
    ///
    /// Interpolation is 4-point cubic Hermite: at equal rates (`step == 1 << 32`) it reads
    /// the samples unchanged.
    pub(crate) fn mix(
        &mut self,
        out: &mut [f32],
        step: u64,
        mut gain: f32,
        gain_step: f32,
        energy: &mut f32,
    ) -> bool {
        for frame in out.chunks_exact_mut(2) {
            if self.stop_at.is_some_and(|stop| self.played >= stop) {
                return false;
            }
            while (self.pos >> 32) as usize + LOOKAHEAD >= self.buffered() && self.end.is_none() {
                if !self.refill() {
                    // Underrun: wait for the decoder.
                    return true;
                }
            }
            let i = (self.pos >> 32) as usize;
            if self.end.is_some_and(|end| i >= end) {
                return false;
            }
            let (l, r) = if step == 1 << 32 {
                (self.buf[2 * i], self.buf[2 * i + 1])
            } else {
                // Lossless: the low 32 bits.
                let t = (self.pos & 0xFFFF_FFFF) as f32 / 4_294_967_296.0;
                (self.hermite(i, 0, t), self.hermite(i, 1, t))
            };
            frame[0] += l * gain;
            frame[1] += r * gain;
            *energy += l * l + r * r;
            gain += gain_step;
            let next = self.pos + step;
            self.played += (next >> 32) - (self.pos >> 32);
            self.pos = next;
        }
        true
    }

    fn hermite(&self, i: usize, c: usize, t: f32) -> f32 {
        let b = &self.buf;
        let (y0, y1, y2, y3) = (
            b[2 * (i - 1) + c],
            b[2 * i + c],
            b[2 * (i + 1) + c],
            b[2 * (i + 2) + c],
        );
        let c1 = 0.5 * (y2 - y0);
        let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
        let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
        ((c3 * t + c2) * t + c1) * t + y1
    }

    /// Drops the frames before `pos - HISTORY` and appends up to `READ_FRAMES` frames from
    /// the ring. Returns `false` when the ring is empty but the sound goes on.
    fn refill(&mut self) -> bool {
        let keep_from = ((self.pos >> 32) as usize).saturating_sub(HISTORY);
        if keep_from > 0 {
            self.buf.drain(..keep_from * 2);
            self.pos -= (keep_from as u64) << 32;
        }
        let channels = usize::from(self.channels);
        // Checked before reading: frames pushed after this test are read next time.
        let abandoned = self.rx.is_abandoned();
        let available = self.rx.slots() / channels;
        let room = ((self.buf.capacity() - self.buf.len()) / 2).saturating_sub(LOOKAHEAD);
        let n = available.min(READ_FRAMES).min(room);
        if n == 0 {
            if abandoned {
                self.end = Some(self.buffered());
                self.buf.resize(self.buf.len() + LOOKAHEAD * 2, 0.0);
                return true;
            }
            return false;
        }
        // INVARIANT: `n * channels` samples are available.
        let chunk = self.rx.read_chunk(n * channels).expect("available samples");
        let (a, b) = chunk.as_slices();
        if channels == 1 {
            // Mono plays at full level on both sides.
            for &s in a.iter().chain(b) {
                self.buf.extend_from_slice(&[s, s]);
            }
        } else {
            self.buf.extend_from_slice(a);
            self.buf.extend_from_slice(b);
        }
        chunk.commit_all();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(frames: usize) -> Arc<[f32]> {
        (0..frames).map(|i| i as f32).collect()
    }

    /// Plays `sound` to `out`, feeding it between reads of 5 frames.
    fn play(sound: Sound, looped: bool, out: &mut [f32], step: u64, gain_step: f32) -> bool {
        let Sound {
            mut reader,
            mut feeder,
        } = sound;
        feeder.set_looped(looped);
        let mut alive = true;
        let mut gain = if gain_step == 0.0 { 1.0 } else { 0.0 };
        for block in out.chunks_mut(2 * 5) {
            feeder.fill().unwrap();
            alive = reader.mix(block, step, gain, gain_step, &mut 0.0);
            gain += gain_step * (block.len() / 2) as f32;
            if !alive {
                break;
            }
        }
        alive
    }

    #[test]
    fn equal_rates_copy_samples_and_mono_plays_on_both_sides() {
        let sound = Sound::pcm(0, ramp(10), 48_000, 1, 0, 3);
        let mut out = [0.0; 24];
        assert!(!play(sound, false, &mut out, 1 << 32, 0.0));
        let expected: Vec<f32> = (0..10).flat_map(|i| [i as f32; 2]).collect();
        assert_eq!(&out[..20], &expected[..]);
        assert_eq!(&out[20..], &[0.0; 4]);
    }

    #[test]
    fn a_loop_restarts_at_loop_start_without_a_gap() {
        let sound = Sound::pcm(0, ramp(6), 48_000, 1, 2, 4);
        let mut out = [0.0; 28];
        assert!(play(sound, true, &mut out, 1 << 32, 0.0));
        let left: Vec<f32> = out.iter().step_by(2).copied().collect();
        assert_eq!(
            left,
            [0., 1., 2., 3., 4., 5., 2., 3., 4., 5., 2., 3., 4., 5.]
        );
    }

    #[test]
    fn resampling_follows_a_line_exactly_and_ramps_the_gain() {
        // A cubic Hermite through points on a line stays on the line.
        let sound = Sound::pcm(0, ramp(100), 32_000, 1, 0, 7);
        let mut out = vec![0.0; 2 * 60];
        let step = (32_000u64 << 32) / 48_000;
        play(sound, false, &mut out, step, 0.0);
        for (k, frame) in out.chunks(2).enumerate().skip(2) {
            let x = k as f32 * 2.0 / 3.0;
            assert!(
                (frame[0] - x).abs() < 1e-3,
                "frame {k}: {} != {x}",
                frame[0]
            );
        }
        let sound = Sound::pcm(0, Arc::from(vec![1.0; 8]), 48_000, 1, 0, 8);
        let mut out = [0.0; 8];
        play(sound, false, &mut out, 1 << 32, 0.25);
        assert_eq!(out, [0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75]);
    }

    #[test]
    fn an_underrun_leaves_silence_and_resumes_where_it_was() {
        let Sound {
            mut reader,
            mut feeder,
        } = Sound::pcm(0, ramp(RING_FRAMES + 10), 48_000, 1, 0, 1024);
        feeder.set_looped(false);
        let mut out = vec![0.0; 2 * (RING_FRAMES + 4)];
        // The ring holds RING_FRAMES frames: the reader can play all but the last
        // LOOKAHEAD of them before it runs dry.
        assert!(reader.mix(&mut out, 1 << 32, 1.0, 0.0, &mut 0.0));
        let played = reader.played();
        assert_eq!(played, (RING_FRAMES - LOOKAHEAD) as u64);
        let last = 2 * (RING_FRAMES - LOOKAHEAD - 1);
        assert_eq!(out[last], (RING_FRAMES - LOOKAHEAD - 1) as f32);
        assert!(out[last + 2..].iter().all(|s| *s == 0.0));
        feeder.fill().unwrap();
        let mut more = [0.0; 4];
        assert!(reader.mix(&mut more, 1 << 32, 1.0, 0.0, &mut 0.0));
        assert_eq!(more[0], played as f32);
    }
}
