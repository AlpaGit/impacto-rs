//! Hardware-accelerated native MP4 (H.264 + AAC) playback for STEINS;GATE 0 on Windows and
//! Android, with zero codec bloat in the binary.
//!
//! - **Windows (`#[cfg(windows)]`)**: Windows Media Foundation (`IMFSourceReader`) with
//!   hardware transforms enabled, emitting NV12 video and stereo `f32` PCM audio from local
//!   files or HTTP(S) URLs.
//! - **Android (`#[cfg(target_os = "android")]`)**: pure C FFI against `libmediandk.so`
//!   (`AMediaExtractor` + `AMediaCodec`, API 21+ symbols only for NDK API 26 compatibility),
//!   supporting local file descriptors and direct HTTP(S) progressive streaming.
//!
//! # Frame Output & GPU Integration
//! Decoded frames are delivered as tightly packed [`Nv12Frame`] buffers (Y plane `width x height`
//! as `R8Unorm`, interleaved UV plane `(width/2) x (height/2)` as `Rg8Unorm`, 1.5 bytes/pixel)
//! recycled through a bounded pool for zero steady-state allocations.
//!
//! Alpha-stacked movies (`sg0_movies::FORMAT_MP4_ALPHA`, e.g. `imv005`..`imv007`) carry the
//! picture in the top half (`0..height/2`) and the limited-range luma alpha mask in the bottom
//! half (`height/2..height`).

mod audio;
mod backend;
#[cfg(not(target_arch = "wasm32"))]
mod http_source;
mod nv12;
mod player;

use std::path::PathBuf;

pub use audio::{AudioControl, AudioTap, MovieAudio, audio_channel};
#[cfg(not(target_arch = "wasm32"))]
pub use http_source::HttpRangeReader;
pub use nv12::{
    ColorMatrix, ColorRange, Nv12Frame, SurfaceLayout, VideoInfo, nv12_alpha_to_rgba, nv12_to_rgba,
    pack_i420_to_nv12, pack_nv12_contiguous, pack_nv12_planes, yuv_to_rgb,
};
pub use player::{DecodedPacket, Decoder, MoviePlayer, PollStatus};

/// Default audio output sample rate matching `sg0-audio` (48 kHz).
pub const DEFAULT_AUDIO_SAMPLE_RATE: u32 = 48_000;

/// Where the MP4 movie data comes from.
#[derive(Debug, PartialEq, Eq)]
pub enum MovieSource {
    /// A local MP4 file on disk.
    File(PathBuf),
    /// An HTTP(S) URL streamed progressively without downloading the whole file.
    Url(String),
}

/// Configuration for opening a [`MoviePlayer`] or [`Decoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenOptions {
    /// Seek cleanly back to the start after EOF (used for the looping overlay movies).
    pub looping: bool,
    /// Target stereo `f32` audio sample rate in Hz (default [`DEFAULT_AUDIO_SAMPLE_RATE`]).
    pub audio_sample_rate: u32,
    /// Decode the audio track when present (default `true`).
    pub decode_audio: bool,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            looping: false,
            audio_sample_rate: DEFAULT_AUDIO_SAMPLE_RATE,
            decode_audio: true,
        }
    }
}

/// Errors produced by native movie decoding.
#[derive(Debug, thiserror::Error)]
pub enum MovieError {
    #[error("native movie playback is not supported on this platform")]
    UnsupportedPlatform,
    #[error("invalid movie source: {0}")]
    InvalidSource(String),
    #[error("I/O error opening movie: {0}")]
    Io(#[from] std::io::Error),
    #[error("movie contains no decodable video track")]
    NoVideoTrack,
    #[error("platform decoder error ({context}): {detail}")]
    Platform {
        context: &'static str,
        detail: String,
    },
    #[error("failed to spawn movie decoder thread: {0}")]
    Thread(std::io::Error),
}
