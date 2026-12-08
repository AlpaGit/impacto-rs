//! Platform-specific hardware MP4 decoders.

#[cfg(target_os = "android")]
mod android;
#[cfg(windows)]
mod mf;

#[cfg(not(any(windows, target_os = "android")))]
use std::sync::Arc;
#[cfg(not(any(windows, target_os = "android")))]
use std::sync::atomic::AtomicBool;

#[cfg(not(any(windows, target_os = "android")))]
use crate::nv12::{Nv12Frame, VideoInfo};
#[cfg(not(any(windows, target_os = "android")))]
use crate::{MovieError, MovieSource};

/// One item produced by [`BackendDecoder::read_next`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodedItem {
    /// A decoded video frame was written into the caller's [`Nv12Frame`] buffer.
    Video,
    /// Interleaved stereo `f32` audio samples (at the backend's native rate,
    /// `VideoInfo::audio_sample_rate`) were appended to the caller's audio scratch buffer,
    /// starting at `pts_us`.
    Audio { pts_us: i64 },
    /// Both video and audio streams reached end of stream.
    Eof,
}

#[cfg(windows)]
pub(crate) use mf::MfDecoder as PlatformDecoder;

#[cfg(target_os = "android")]
pub(crate) use android::AndroidDecoder as PlatformDecoder;

#[cfg(not(any(windows, target_os = "android")))]
pub(crate) struct PlatformDecoder;

#[cfg(not(any(windows, target_os = "android")))]
impl PlatformDecoder {
    pub fn open(
        _source: &MovieSource,
        _preferred_audio_rate: u32,
        _decode_audio: bool,
        _cancel: Arc<AtomicBool>,
    ) -> Result<Self, MovieError> {
        Err(MovieError::UnsupportedPlatform)
    }

    pub fn video_info(&self) -> VideoInfo {
        unreachable!()
    }

    pub fn read_next(
        &mut self,
        _frame_out: &mut Nv12Frame,
        _audio_out: &mut Vec<f32>,
    ) -> Result<DecodedItem, MovieError> {
        Err(MovieError::UnsupportedPlatform)
    }

    pub fn seek_start(&mut self) -> Result<(), MovieError> {
        Err(MovieError::UnsupportedPlatform)
    }
}
