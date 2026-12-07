//! Ogg Vorbis decoding, packet by packet, with the loop points of the game's music.
//!
//! [`VorbisStream`] never holds more than one packet of PCM (a few thousand frames): music is
//! decoded as it plays. Loop points come from the `LOOPSTART` comment, read the way impacto
//! reads it: the music plays from the start, then loops from `LOOPSTART` to the end of the
//! stream. `LOOPLENGTH` is exposed but impacto ignores it, as the original engine does.

use std::io::{self, Read, Seek, SeekFrom};

use symphonia_codec_vorbis::VorbisDecoder;
use symphonia_core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia_core::errors::Error as SymphoniaError;
use symphonia_core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia_core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia_core::meta::{RawValue, Tag};
use symphonia_core::units::Timestamp;
use symphonia_format_ogg::OggReader;

/// How far before the target a seek lands. A Vorbis block is at most 8192 samples and a
/// packet yields at most half a block, so the silent priming packet after a seek ends before
/// the target.
const PREROLL_FRAMES: u64 = 8192;

/// Most frames one [`VorbisStream::next_chunk`] returns: a Vorbis packet yields half of its
/// block, and blocks are at most 8192 samples long.
pub const MAX_CHUNK_FRAMES: usize = 4096;

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("Ogg Vorbis: {0}")]
    Decode(#[from] SymphoniaError),
    #[error("I/O: {0}")]
    Io(#[from] io::Error),
    #[error("Ogg: no audio track")]
    NoAudioTrack,
    #[error("Vorbis: the stream header gives no {0}")]
    MissingParameter(&'static str),
    #[error("Vorbis: {channels} channels, at most 255 are supported")]
    TooManyChannels { channels: usize },
    #[error("comment {key}={value:?} is not a frame number")]
    BadLoopTag { key: &'static str, value: String },
}

/// What a stream holds, read from its headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioInfo {
    /// Frames per second.
    pub sample_rate: u32,
    /// Samples per frame, interleaved in the output.
    pub channels: u8,
    /// Playable frames, when the stream says (SG0's files all do).
    pub frames: Option<u64>,
    /// Frame where the loop restarts (`LOOPSTART`); `None` for sounds that do not loop.
    pub loop_start: Option<u64>,
    /// The `LOOPLENGTH` comment as written. In 66 of SG0's 70 looping files it is the track
    /// length minus one, whatever `LOOPSTART` is, so it does not mark the loop's end: the loop
    /// ends at the end of the stream, as in impacto.
    pub loop_length: Option<u64>,
}

/// A streaming Ogg Vorbis decoder.
///
/// Built on any `Read + Seek` source; it reads a few kilobytes at a time. For music, read the
/// file's compressed bytes once (a few megabytes) and pass a `Cursor` over them: memory stays
/// at the compressed size plus one packet of PCM.
pub struct VorbisStream<'s> {
    reader: OggReader<'s>,
    decoder: VorbisDecoder,
    track_id: u32,
    info: AudioInfo,
    /// Interleaved samples of the last packet, reused from packet to packet.
    samples: Vec<f32>,
    /// Frame index of the first frame [`Self::next_chunk`] returns next.
    position: u64,
}

// The stream is built on one thread and played on the audio thread.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<VorbisStream<'static>>();
};

impl<'s> VorbisStream<'s> {
    /// Reads the Ogg and Vorbis headers and the loop comments.
    ///
    /// # Errors
    /// [`AudioError::Decode`] when the data is not Ogg Vorbis, [`AudioError::BadLoopTag`] for
    /// a loop comment that is not a number, [`AudioError::Io`] from the source.
    pub fn new<R: Read + Seek + Send + Sync + 's>(mut source: R) -> Result<Self, AudioError> {
        let len = source.seek(SeekFrom::End(0))?;
        source.seek(SeekFrom::Start(0))?;
        let stream = MediaSourceStream::new(
            // Boxed because symphonia reads through a trait object; once per stream.
            Box::new(Source { inner: source, len }),
            MediaSourceStreamOptions::default(),
        );
        let mut reader = OggReader::try_new(stream, FormatOptions::default())?;

        let track = reader
            .default_track(TrackType::Audio)
            .ok_or(AudioError::NoAudioTrack)?;
        let track_id = track.id;
        let frames = track.num_frames;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|params| params.audio())
            .ok_or(AudioError::NoAudioTrack)?;
        let sample_rate = params
            .sample_rate
            .ok_or(AudioError::MissingParameter("sample rate"))?;
        let channels = params
            .channels
            .as_ref()
            .ok_or(AudioError::MissingParameter("channel layout"))?
            .count();
        let channels =
            u8::try_from(channels).map_err(|_| AudioError::TooManyChannels { channels })?;
        let decoder = VorbisDecoder::try_new(params, &AudioDecoderOptions::default())?;

        let (mut loop_start, mut loop_length) = (None, None);
        if let Some(revision) = reader.metadata().skip_to_latest() {
            let per_track = revision.per_track.iter().flat_map(|t| &t.metadata.tags);
            for tag in revision.media.tags.iter().chain(per_track) {
                if let Some(value) = loop_tag(tag, "LOOPSTART")? {
                    loop_start = Some(value);
                } else if let Some(value) = loop_tag(tag, "LOOPLENGTH")? {
                    loop_length = Some(value);
                }
            }
        }

        Ok(Self {
            reader,
            decoder,
            track_id,
            info: AudioInfo {
                sample_rate,
                channels,
                frames,
                loop_start,
                loop_length,
            },
            // Sized once for the largest packet, so that decoding on an audio thread never
            // grows it.
            samples: Vec::with_capacity(MAX_CHUNK_FRAMES * usize::from(channels)),
            position: 0,
        })
    }

    pub fn info(&self) -> &AudioInfo {
        &self.info
    }

    /// Frame index of the first frame the next [`Self::next_chunk`] returns.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Decodes the next packet and returns its frames as interleaved `f32` samples in -1..1,
    /// or `None` at the end of the stream. The slice lives in a buffer reused by the next
    /// call. A packet usually holds 128 or 1024 frames.
    ///
    /// # Errors
    /// [`AudioError::Decode`] for corrupt data, [`AudioError::Io`] from the source. Decoding
    /// can go on with the next call.
    pub fn next_chunk(&mut self) -> Result<Option<&[f32]>, AudioError> {
        let channels = usize::from(self.info.channels);
        loop {
            let Some(packet) = self.reader.next_packet()? else {
                return Ok(None);
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let buffer = self.decoder.decode(&packet)?;
            let frames = buffer.frames() as u64;
            // Trimmed frames are the encoder's delay, removed by the decoder.
            let start = packet
                .pts
                .get()
                .saturating_add_unsigned(packet.trim_start.get());
            let end = start.saturating_add_unsigned(frames);
            // After a seek, packets that end before the requested frame are only there to
            // prime the decoder.
            let Ok(end) = u64::try_from(end) else {
                continue;
            };
            if frames == 0 || end <= self.position {
                continue;
            }
            // `start <= position < end`, except where `start` passed the target, which an
            // accurate seek with preroll rules out.
            let skip = u64::try_from(start)
                .map_or(self.position, |start| self.position.saturating_sub(start));
            buffer.copy_to_vec_interleaved(&mut self.samples);
            self.position = end;
            // Lossless: `skip < frames`, the frames of one packet.
            let first = skip as usize * channels;
            return Ok(Some(&self.samples[first..]));
        }
    }

    /// Moves to frame `frame`: the next [`Self::next_chunk`] starts exactly there. Used to
    /// loop back to [`AudioInfo::loop_start`] when the stream ends.
    ///
    /// # Errors
    /// [`AudioError::Decode`] when the frame is past the end, [`AudioError::Io`] from the
    /// source.
    pub fn seek(&mut self, frame: u64) -> Result<(), AudioError> {
        // The first packet decoded after a reset gives no audio, and a seek may land exactly
        // on the requested frame: landing earlier keeps that frame. `next_chunk` drops the
        // frames before it.
        let preroll = frame.saturating_sub(PREROLL_FRAMES);
        let ts = i64::try_from(preroll).map_err(|_| {
            SymphoniaError::SeekError(symphonia_core::errors::SeekErrorKind::OutOfRange)
        })?;
        self.reader.seek(
            SeekMode::Accurate,
            SeekTo::Timestamp {
                ts: Timestamp::new(ts),
                track_id: self.track_id,
            },
        )?;
        self.decoder.reset();
        self.position = frame;
        Ok(())
    }
}

/// The value of `tag` when its key is `key` (case-insensitive, as Vorbis comments are).
fn loop_tag(tag: &Tag, key: &'static str) -> Result<Option<u64>, AudioError> {
    if !tag.raw.key.eq_ignore_ascii_case(key) {
        return Ok(None);
    }
    let parsed = match &tag.raw.value {
        RawValue::String(text) => text.trim().parse().ok(),
        RawValue::UnsignedInt(value) => Some(*value),
        RawValue::SignedInt(value) => u64::try_from(*value).ok(),
        _ => None,
    };
    parsed.map(Some).ok_or_else(|| AudioError::BadLoopTag {
        key,
        // Owned for the error message only.
        value: tag.raw.value.to_string(),
    })
}

/// A `Read + Seek` source with its length, as symphonia's `MediaSource` wants it.
struct Source<R> {
    inner: R,
    len: u64,
}

impl<R: Read> Read for Source<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for Source<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl<R: Read + Seek + Send + Sync> MediaSource for Source<R> {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use symphonia_core::meta::RawTag;

    fn tag(key: &str, value: &str) -> Tag {
        Tag::new(RawTag::new(key, value))
    }

    #[test]
    fn reads_loop_comments_in_any_case() {
        assert_eq!(
            loop_tag(&tag("LOOPSTART", "1863904"), "LOOPSTART").unwrap(),
            Some(1_863_904)
        );
        assert_eq!(
            loop_tag(&tag("loopstart", " 0 "), "LOOPSTART").unwrap(),
            Some(0)
        );
        assert_eq!(loop_tag(&tag("TITLE", "x"), "LOOPSTART").unwrap(), None);
        assert!(matches!(
            loop_tag(&tag("LOOPSTART", "soon"), "LOOPSTART"),
            Err(AudioError::BadLoopTag { .. })
        ));
    }

    #[test]
    fn rejects_data_that_is_not_ogg() {
        assert!(matches!(
            VorbisStream::new(io::Cursor::new(b"RIFF....WAVE".to_vec())),
            Err(AudioError::Decode(_))
        ));
    }
}
