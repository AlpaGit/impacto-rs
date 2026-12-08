//! Android hardware-accelerated MP4 backend via pure C FFI against `libmediandk.so`.
//!
//! Links only against API 21 symbols (`AMediaExtractor`, `AMediaCodec`, `AMediaFormat`) with
//! plain string format keys so linking against NDK API 26 (`min_sdk = 26`) succeeds with zero
//! API-28+ link symbols and zero Java/JNI overhead.
//!
//! For remote HTTP(S) URLs, AOSP's `AMediaExtractor_setDataSource(ex, url)` fails inside a
//! pure-C `NativeActivity` because there is no Java `MediaHTTPService` registered. Instead:
//! - On Android API 28+ (Android 9 through 16+), we dynamically resolve `AMediaDataSource_*`
//!   and `AMediaExtractor_setDataSourceCustom` via `libc::dlsym` and back them with our
//!   pure-Rust [`HttpRangeReader`] (`ureq` + `rustls` + `webpki-roots`).
//! - On API 26-27 (or if a server does not support HTTP byte ranges), we stream the movie via
//!   `ureq` into an unlinked temp file and pass its fd to `AMediaExtractor_setDataSourceFd`.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::File;
use std::os::fd::AsRawFd as _;
use std::ptr::{self, NonNull};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

use crate::audio::{mixdown_f32_le_to_stereo, mixdown_i16_le_to_stereo};
use crate::backend::DecodedItem;
use crate::http_source::{HttpRangeReader, download_to_temp_file};
use crate::nv12::{
    ColorMatrix, ColorRange, Nv12Frame, SurfaceLayout, VideoInfo, pack_i420_to_nv12,
    pack_nv12_contiguous,
};
use crate::{MovieError, MovieSource};

type MediaStatus = i32;

const AMEDIA_OK: MediaStatus = 0;

const AMEDIAEXTRACTOR_SAMPLE_FLAG_SYNC: u32 = 1;

const AMEDIACODEC_BUFFER_FLAG_KEY_FRAME: u32 = 1;
const AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM: u32 = 4;

/// Minimum `max-input-size` requested when configuring the hardware video decoder (1 MiB).
/// Some MediaTek/Codec2 decoders default to 256 KiB input buffers if unset or underestimated,
/// causing `AMediaExtractor_readSampleData` to fail on large keyframes (the converted SG0 pack
/// reaches 739,422 bytes in `anisama.mp4`, 530,323 in `end01.mp4`, 350,136 in `op.mp4`, and
/// 342,536 in `intro.mp4`).
const MIN_VIDEO_MAX_INPUT_SIZE: i32 = 1_048_576;

/// Android `MediaFormat.KEY_PRIORITY` = 0 (real-time playback priority) so the SoC VPU
/// scheduler does not throttle decoding under power-saving policies.
const VIDEO_PRIORITY_REALTIME: i32 = 0;

/// Android `MediaFormat.KEY_OPERATING_RATE` target (120 fps) to keep hardware decoders clocked
/// for fast frame delivery and burst headroom without falling behind on complex scenes.
const VIDEO_OPERATING_RATE_FPS: i32 = 120;

const AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED: isize = -3;
const AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED: isize = -2;
const AMEDIACODEC_INFO_TRY_AGAIN_LATER: isize = -1;

const AMEDIAEXTRACTOR_SEEK_PREVIOUS_SYNC: c_int = 0;

// Android MediaCodecInfo.CodecCapabilities color formats.
const COLOR_FORMAT_YUV420_PLANAR: i32 = 19;
const COLOR_FORMAT_YUV420_PACKED_PLANAR: i32 = 20;
const COLOR_FORMAT_YUV420_SEMI_PLANAR: i32 = 21;
const COLOR_FORMAT_YUV420_FLEXIBLE: i32 = 2_135_033_992; // 0x7F420888

// Android MediaFormat color standard / range constants.
const COLOR_STANDARD_BT709: i32 = 1;
const COLOR_STANDARD_BT601_PAL: i32 = 2;
const COLOR_STANDARD_BT601_NTSC: i32 = 4;
const COLOR_RANGE_FULL: i32 = 1;
const COLOR_RANGE_LIMITED: i32 = 2;

// Android AudioFormat PCM encodings.
const ENCODING_PCM_16BIT: i32 = 2;
const ENCODING_PCM_FLOAT: i32 = 4;

#[repr(C)]
struct AMediaExtractor {
    _private: [u8; 0],
}

#[repr(C)]
struct AMediaDataSource {
    _private: [u8; 0],
}

#[repr(C)]
struct AMediaCodec {
    _private: [u8; 0],
}

#[repr(C)]
struct AMediaFormat {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Default)]
struct AMediaCodecBufferInfo {
    offset: i32,
    size: i32,
    presentation_time_us: i64,
    flags: u32,
}

#[link(name = "mediandk")]
unsafe extern "C" {
    // AMediaExtractor (API 21)
    fn AMediaExtractor_new() -> *mut AMediaExtractor;
    fn AMediaExtractor_delete(ex: *mut AMediaExtractor) -> MediaStatus;
    fn AMediaExtractor_setDataSourceFd(
        ex: *mut AMediaExtractor,
        fd: c_int,
        offset: libc::off64_t,
        length: libc::off64_t,
    ) -> MediaStatus;
    fn AMediaExtractor_getTrackCount(ex: *mut AMediaExtractor) -> usize;
    fn AMediaExtractor_getTrackFormat(ex: *mut AMediaExtractor, idx: usize) -> *mut AMediaFormat;
    fn AMediaExtractor_selectTrack(ex: *mut AMediaExtractor, idx: usize) -> MediaStatus;
    fn AMediaExtractor_readSampleData(
        ex: *mut AMediaExtractor,
        buffer: *mut u8,
        capacity: usize,
    ) -> libc::ssize_t;
    fn AMediaExtractor_getSampleFlags(ex: *mut AMediaExtractor) -> u32;
    fn AMediaExtractor_getSampleTrackIndex(ex: *mut AMediaExtractor) -> c_int;
    fn AMediaExtractor_getSampleTime(ex: *mut AMediaExtractor) -> i64;
    fn AMediaExtractor_advance(ex: *mut AMediaExtractor) -> bool;
    fn AMediaExtractor_seekTo(
        ex: *mut AMediaExtractor,
        seek_pos_us: i64,
        mode: c_int,
    ) -> MediaStatus;

    // AMediaCodec (API 21)
    fn AMediaCodec_createDecoderByType(mime_type: *const c_char) -> *mut AMediaCodec;
    fn AMediaCodec_delete(codec: *mut AMediaCodec) -> MediaStatus;
    fn AMediaCodec_configure(
        codec: *mut AMediaCodec,
        format: *const AMediaFormat,
        surface: *mut c_void,
        crypto: *mut c_void,
        flags: u32,
    ) -> MediaStatus;
    fn AMediaCodec_start(codec: *mut AMediaCodec) -> MediaStatus;
    fn AMediaCodec_stop(codec: *mut AMediaCodec) -> MediaStatus;
    fn AMediaCodec_flush(codec: *mut AMediaCodec) -> MediaStatus;
    fn AMediaCodec_getInputBuffer(
        codec: *mut AMediaCodec,
        idx: usize,
        out_size: *mut usize,
    ) -> *mut u8;
    fn AMediaCodec_getOutputBuffer(
        codec: *mut AMediaCodec,
        idx: usize,
        out_size: *mut usize,
    ) -> *mut u8;
    fn AMediaCodec_dequeueInputBuffer(codec: *mut AMediaCodec, timeout_us: i64) -> libc::ssize_t;
    fn AMediaCodec_queueInputBuffer(
        codec: *mut AMediaCodec,
        idx: usize,
        offset: libc::off_t,
        size: usize,
        time: u64,
        flags: u32,
    ) -> MediaStatus;
    fn AMediaCodec_dequeueOutputBuffer(
        codec: *mut AMediaCodec,
        info: *mut AMediaCodecBufferInfo,
        timeout_us: i64,
    ) -> libc::ssize_t;
    fn AMediaCodec_getOutputFormat(codec: *mut AMediaCodec) -> *mut AMediaFormat;
    fn AMediaCodec_releaseOutputBuffer(
        codec: *mut AMediaCodec,
        idx: usize,
        render: bool,
    ) -> MediaStatus;

    // AMediaFormat (API 21)
    fn AMediaFormat_delete(fmt: *mut AMediaFormat) -> MediaStatus;
    fn AMediaFormat_getInt32(fmt: *mut AMediaFormat, name: *const c_char, out: *mut i32) -> bool;
    fn AMediaFormat_getString(
        fmt: *mut AMediaFormat,
        name: *const c_char,
        out: *mut *const c_char,
    ) -> bool;
    fn AMediaFormat_setInt32(fmt: *mut AMediaFormat, name: *const c_char, value: i32);
}

// --- Runtime-resolved API 28+ AMediaDataSource symbols (zero API-28 link dependencies) ---

type AMediaDataSourceReadAt =
    unsafe extern "C" fn(*mut c_void, libc::off64_t, *mut c_void, usize) -> libc::ssize_t;
type AMediaDataSourceGetSize = unsafe extern "C" fn(*mut c_void) -> libc::ssize_t;
type AMediaDataSourceClose = unsafe extern "C" fn(*mut c_void);

#[derive(Clone, Copy)]
struct DataSourceApi {
    new: unsafe extern "C" fn() -> *mut AMediaDataSource,
    delete: unsafe extern "C" fn(*mut AMediaDataSource),
    set_userdata: unsafe extern "C" fn(*mut AMediaDataSource, *mut c_void),
    set_read_at: unsafe extern "C" fn(*mut AMediaDataSource, AMediaDataSourceReadAt),
    set_get_size: unsafe extern "C" fn(*mut AMediaDataSource, AMediaDataSourceGetSize),
    set_close: unsafe extern "C" fn(*mut AMediaDataSource, AMediaDataSourceClose),
    set_data_source_custom:
        unsafe extern "C" fn(*mut AMediaExtractor, *mut AMediaDataSource) -> MediaStatus,
    get_sample_size: Option<unsafe extern "C" fn(*mut AMediaExtractor) -> libc::ssize_t>,
}

fn data_source_api() -> Option<&'static DataSourceApi> {
    static API: OnceLock<Option<DataSourceApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libmediandk.so` is already a `DT_NEEDED` dependency; open handle once (never
        // closed) with fallback to `RTLD_DEFAULT` and resolve API 28+ symbols dynamically.
        unsafe {
            let handle = libc::dlopen(c"libmediandk.so".as_ptr(), libc::RTLD_LAZY);
            let lookup = |sym: &CStr| -> *mut c_void {
                let p = if !handle.is_null() {
                    libc::dlsym(handle, sym.as_ptr())
                } else {
                    ptr::null_mut()
                };
                if !p.is_null() {
                    p
                } else {
                    libc::dlsym(libc::RTLD_DEFAULT, sym.as_ptr())
                }
            };

            let p_new = lookup(c"AMediaDataSource_new");
            let p_delete = lookup(c"AMediaDataSource_delete");
            let p_set_userdata = lookup(c"AMediaDataSource_setUserdata");
            let p_set_read_at = lookup(c"AMediaDataSource_setReadAt");
            let p_set_get_size = lookup(c"AMediaDataSource_setGetSize");
            let p_set_close = lookup(c"AMediaDataSource_setClose");
            let p_set_custom = lookup(c"AMediaExtractor_setDataSourceCustom");
            let p_get_sample_size = lookup(c"AMediaExtractor_getSampleSize");

            if p_new.is_null()
                || p_delete.is_null()
                || p_set_userdata.is_null()
                || p_set_read_at.is_null()
                || p_set_get_size.is_null()
                || p_set_close.is_null()
                || p_set_custom.is_null()
            {
                tracing::info!(
                    "AMediaDataSource (API 28+) symbols unavailable; using temp-file fallback"
                );
                return None;
            }

            let get_sample_size = (!p_get_sample_size.is_null()).then(|| {
                std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut AMediaExtractor) -> libc::ssize_t,
                >(p_get_sample_size)
            });

            Some(DataSourceApi {
                new: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn() -> *mut AMediaDataSource,
                >(p_new),
                delete: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut AMediaDataSource),
                >(p_delete),
                set_userdata: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut AMediaDataSource, *mut c_void),
                >(p_set_userdata),
                set_read_at: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut AMediaDataSource, AMediaDataSourceReadAt),
                >(p_set_read_at),
                set_get_size: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut AMediaDataSource, AMediaDataSourceGetSize),
                >(p_set_get_size),
                set_close: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(*mut AMediaDataSource, AMediaDataSourceClose),
                >(p_set_close),
                set_data_source_custom: std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(
                        *mut AMediaExtractor,
                        *mut AMediaDataSource,
                    ) -> MediaStatus,
                >(p_set_custom),
                get_sample_size,
            })
        }
    })
    .as_ref()
}

unsafe extern "C" fn ds_read_at(
    userdata: *mut c_void,
    offset: libc::off64_t,
    buffer: *mut c_void,
    size: usize,
) -> libc::ssize_t {
    if size == 0 {
        return 0;
    }
    if userdata.is_null() || buffer.is_null() || offset < 0 {
        return -1;
    }
    // SAFETY: `userdata` is a valid `HttpRangeReader` kept alive by `CustomDataSourceGuard`
    // until after `AMediaExtractor_delete` completes.
    let reader = unsafe { &*(userdata as *const HttpRangeReader) };
    // SAFETY: `buffer` is writable for `size` bytes per `AMediaDataSourceReadAt` contract.
    let dst = unsafe { std::slice::from_raw_parts_mut(buffer.cast::<u8>(), size) };
    match reader.read_at(offset as u64, dst) {
        Ok(0) => -1, // NDK contract: return -1 on EOF when `size > 0`.
        Ok(n) => libc::ssize_t::try_from(n).unwrap_or(-1),
        Err(err) => {
            if !reader.is_closed() {
                tracing::warn!(%err, offset, size, "AMediaDataSource readAt failed");
            }
            -1
        }
    }
}

unsafe extern "C" fn ds_get_size(userdata: *mut c_void) -> libc::ssize_t {
    if userdata.is_null() {
        return -1;
    }
    // SAFETY: `userdata` is a valid `HttpRangeReader` kept alive by `CustomDataSourceGuard`.
    let reader = unsafe { &*(userdata as *const HttpRangeReader) };
    libc::ssize_t::try_from(reader.total_size()).unwrap_or(-1)
}

unsafe extern "C" fn ds_close(userdata: *mut c_void) {
    if userdata.is_null() {
        return;
    }
    // SAFETY: `userdata` is a valid `HttpRangeReader`; `close()` is atomic and idempotent.
    let reader = unsafe { &*(userdata as *const HttpRangeReader) };
    reader.close();
}

/// Owns an `AMediaDataSource*` and its boxed [`HttpRangeReader`] userdata.
///
/// MUST be dropped AFTER `ExtractorGuard` so `AMediaExtractor_delete` has already called
/// `ds_close` and stopped all background callback threads before `reader` is freed.
struct CustomDataSourceGuard {
    api: &'static DataSourceApi,
    ds: NonNull<AMediaDataSource>,
    reader: *mut HttpRangeReader,
}

impl CustomDataSourceGuard {
    fn new(api: &'static DataSourceApi, reader: HttpRangeReader) -> Result<Self, MovieError> {
        // SAFETY: `AMediaDataSource_new` allocates a new empty data source.
        let ds_ptr = unsafe { (api.new)() };
        let Some(ds) = NonNull::new(ds_ptr) else {
            return Err(ndk_err("AMediaDataSource_new", -1));
        };
        // Heap-allocated once per opened HTTP movie so `AMediaDataSource` holds a stable address.
        let raw_reader = Box::into_raw(Box::new(reader));
        // SAFETY: Valid `AMediaDataSource*` and stable `HttpRangeReader` pointer.
        unsafe {
            (api.set_userdata)(ds.as_ptr(), raw_reader.cast());
            (api.set_read_at)(ds.as_ptr(), ds_read_at);
            (api.set_get_size)(ds.as_ptr(), ds_get_size);
            (api.set_close)(ds.as_ptr(), ds_close);
        }
        Ok(Self {
            api,
            ds,
            reader: raw_reader,
        })
    }

    fn as_ptr(&self) -> *mut AMediaDataSource {
        self.ds.as_ptr()
    }
}

impl Drop for CustomDataSourceGuard {
    fn drop(&mut self) {
        // SAFETY: `ExtractorGuard` has already been deleted; delete the NDK data source first
        // and then reclaim the boxed `HttpRangeReader`.
        unsafe {
            let reader_ref = &*self.reader;
            reader_ref.close();
            (self.api.delete)(self.ds.as_ptr());
            drop(Box::from_raw(self.reader));
        }
    }
}

struct FormatGuard(NonNull<AMediaFormat>);

impl FormatGuard {
    fn from_raw(ptr: *mut AMediaFormat) -> Option<Self> {
        NonNull::new(ptr).map(Self)
    }

    fn as_ptr(&self) -> *mut AMediaFormat {
        self.0.as_ptr()
    }

    fn get_i32(&self, key: &CStr) -> Option<i32> {
        let mut out = 0i32;
        // SAFETY: `self.0` is a valid `AMediaFormat*`; `key` is NUL-terminated.
        let ok = unsafe { AMediaFormat_getInt32(self.as_ptr(), key.as_ptr(), &mut out) };
        ok.then_some(out)
    }

    fn set_i32(&self, key: &CStr, value: i32) {
        // SAFETY: `self.0` is a valid `AMediaFormat*`; `key` is NUL-terminated.
        unsafe { AMediaFormat_setInt32(self.as_ptr(), key.as_ptr(), value) };
    }

    fn get_string(&self, key: &CStr) -> Option<String> {
        let mut out: *const c_char = ptr::null();
        // SAFETY: `self.0` is a valid `AMediaFormat*`; `out` borrows from `self` until deleted.
        let ok = unsafe { AMediaFormat_getString(self.as_ptr(), key.as_ptr(), &mut out) };
        if !ok || out.is_null() {
            return None;
        }
        // SAFETY: Valid NUL-terminated C string returned by `AMediaFormat_getString`.
        Some(
            unsafe { CStr::from_ptr(out) }
                .to_string_lossy()
                .into_owned(),
        )
    }
}

impl Drop for FormatGuard {
    fn drop(&mut self) {
        // SAFETY: Paired with `AMediaExtractor_getTrackFormat` / `AMediaCodec_getOutputFormat`.
        unsafe {
            let _ = AMediaFormat_delete(self.as_ptr());
        }
    }
}

struct ExtractorGuard(NonNull<AMediaExtractor>);

impl ExtractorGuard {
    fn new() -> Result<Self, MovieError> {
        // SAFETY: Creates a new `AMediaExtractor`.
        let ptr = unsafe { AMediaExtractor_new() };
        NonNull::new(ptr)
            .map(Self)
            .ok_or_else(|| ndk_err("AMediaExtractor_new", -1))
    }

    fn as_ptr(&self) -> *mut AMediaExtractor {
        self.0.as_ptr()
    }
}

impl Drop for ExtractorGuard {
    fn drop(&mut self) {
        // SAFETY: Owned `AMediaExtractor*`.
        unsafe {
            let _ = AMediaExtractor_delete(self.as_ptr());
        }
    }
}

struct CodecGuard {
    ptr: NonNull<AMediaCodec>,
    started: bool,
}

impl CodecGuard {
    fn create_decoder(mime: &str) -> Result<Self, MovieError> {
        let c_mime = CString::new(mime)
            .map_err(|_| MovieError::InvalidSource(format!("invalid codec MIME: {mime}")))?;
        // SAFETY: `c_mime` is NUL-terminated.
        let ptr = unsafe { AMediaCodec_createDecoderByType(c_mime.as_ptr()) };
        NonNull::new(ptr)
            .map(|ptr| Self {
                ptr,
                started: false,
            })
            .ok_or_else(|| MovieError::Platform {
                context: "AMediaCodec_createDecoderByType",
                detail: format!("no decoder for MIME {mime}"),
            })
    }

    fn as_ptr(&self) -> *mut AMediaCodec {
        self.ptr.as_ptr()
    }

    fn start(&mut self) -> Result<(), MovieError> {
        // SAFETY: Configured `AMediaCodec*`.
        check_status("AMediaCodec_start", unsafe {
            AMediaCodec_start(self.as_ptr())
        })?;
        self.started = true;
        Ok(())
    }
}

impl Drop for CodecGuard {
    fn drop(&mut self) {
        // SAFETY: Stop only if started, then always delete to avoid hardware decoder leaks.
        unsafe {
            if self.started {
                let _ = AMediaCodec_stop(self.as_ptr());
            }
            let _ = AMediaCodec_delete(self.as_ptr());
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct VideoOutputFormat {
    height: usize,
    stride: usize,
    slice_height: usize,
    crop_left: usize,
    crop_top: usize,
    crop_width: usize,
    crop_height: usize,
    color_format: i32,
    color_matrix: ColorMatrix,
    color_range: ColorRange,
}

impl VideoOutputFormat {
    fn from_media_format(fmt: &FormatGuard) -> Self {
        let width = fmt.get_i32(c"width").unwrap_or(0).max(0) as usize;
        let height = fmt.get_i32(c"height").unwrap_or(0).max(0) as usize;
        let stride = fmt
            .get_i32(c"stride")
            .filter(|&v| v > 0)
            .map_or(width, |v| v as usize)
            .max(width);
        let slice_height = fmt
            .get_i32(c"slice-height")
            .filter(|&v| v > 0)
            .map_or(height, |v| v as usize)
            .max(height);

        // Android MediaFormat crop-right and crop-bottom are INCLUSIVE pixel indices.
        let crop_left = fmt.get_i32(c"crop-left").unwrap_or(0).max(0) as usize;
        let crop_top = fmt.get_i32(c"crop-top").unwrap_or(0).max(0) as usize;
        let crop_width = match fmt.get_i32(c"crop-right") {
            Some(right) if right >= crop_left as i32 => (right as usize - crop_left + 1).min(width),
            _ => width.saturating_sub(crop_left),
        };
        let crop_height = match fmt.get_i32(c"crop-bottom") {
            Some(bottom) if bottom >= crop_top as i32 => {
                (bottom as usize - crop_top + 1).min(height)
            }
            _ => height.saturating_sub(crop_top),
        };

        let color_format = fmt
            .get_i32(c"color-format")
            .unwrap_or(COLOR_FORMAT_YUV420_SEMI_PLANAR);

        let color_matrix = match fmt.get_i32(c"color-standard") {
            Some(COLOR_STANDARD_BT601_PAL | COLOR_STANDARD_BT601_NTSC) => ColorMatrix::Bt601,
            Some(COLOR_STANDARD_BT709) | Some(_) | None => ColorMatrix::Bt709,
        };
        let color_range = match fmt.get_i32(c"color-range") {
            Some(COLOR_RANGE_FULL) => ColorRange::Full,
            Some(COLOR_RANGE_LIMITED) | Some(_) | None => ColorRange::Limited,
        };

        Self {
            height,
            stride,
            slice_height,
            crop_left,
            crop_top,
            crop_width: crop_width & !1,
            crop_height: crop_height & !1,
            color_format,
            color_matrix,
            color_range,
        }
    }

    fn is_planar_i420(&self) -> bool {
        matches!(
            self.color_format,
            COLOR_FORMAT_YUV420_PLANAR | COLOR_FORMAT_YUV420_PACKED_PLANAR
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct AudioOutputFormat {
    sample_rate: u32,
    channels: u16,
    pcm_encoding: i32,
}

pub(crate) struct AndroidDecoder {
    // Field drop order is safety-critical:
    // 1. codecs stop and delete,
    // 2. extractor deletes (calling `ds_close` and stopping NDK reader threads),
    // 3. `_custom_source` deletes `AMediaDataSource` and drops `HttpRangeReader`,
    // 4. `_temp_file` closes any fallback fd.
    video_codec: CodecGuard,
    audio_codec: Option<CodecGuard>,
    extractor: ExtractorGuard,
    _custom_source: Option<CustomDataSourceGuard>,
    _temp_file: Option<File>,
    video_track: usize,
    audio_track: Option<usize>,
    video_fmt: VideoOutputFormat,
    audio_fmt: AudioOutputFormat,
    extractor_eof: bool,
    video_eos_in: bool,
    audio_eos_in: bool,
    video_eos_out: bool,
    audio_eos_out: bool,
}

impl AndroidDecoder {
    pub fn open(
        source: &MovieSource,
        _preferred_audio_rate: u32,
        decode_audio: bool,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, MovieError> {
        let (extractor, custom_source, temp_file) = open_extractor(source, cancel)?;

        // SAFETY: Valid `AMediaExtractor*`.
        let track_count = unsafe { AMediaExtractor_getTrackCount(extractor.as_ptr()) };
        let mut video_track: Option<(usize, String)> = None;
        let mut audio_track: Option<(usize, String)> = None;

        for idx in 0..track_count {
            // SAFETY: `idx < track_count`.
            let Some(fmt) = FormatGuard::from_raw(unsafe {
                AMediaExtractor_getTrackFormat(extractor.as_ptr(), idx)
            }) else {
                continue;
            };
            if let Some(mime) = fmt.get_string(c"mime") {
                if mime.starts_with("video/") && video_track.is_none() {
                    video_track = Some((idx, mime));
                } else if mime.starts_with("audio/") && audio_track.is_none() {
                    audio_track = Some((idx, mime));
                }
            }
        }

        let (v_idx, v_mime) = video_track.ok_or(MovieError::NoVideoTrack)?;
        // SAFETY: Valid track index.
        check_status("AMediaExtractor_selectTrack(video)", unsafe {
            AMediaExtractor_selectTrack(extractor.as_ptr(), v_idx)
        })?;

        let video_codec = configure_and_start_video_codec(&extractor, v_idx, &v_mime)?;

        // SAFETY: `v_idx` is valid; read initial dimensions before first OUTPUT_FORMAT_CHANGED.
        let initial_vfmt = FormatGuard::from_raw(unsafe {
            AMediaExtractor_getTrackFormat(extractor.as_ptr(), v_idx)
        })
        .ok_or_else(|| ndk_err("AMediaExtractor_getTrackFormat(video)", -1))?;
        let video_fmt = VideoOutputFormat::from_media_format(&initial_vfmt);

        let mut audio_codec = None;
        let mut selected_audio_track = None;
        let mut audio_fmt = AudioOutputFormat {
            sample_rate: 0,
            channels: 0,
            pcm_encoding: ENCODING_PCM_16BIT,
        };

        if decode_audio && let Some((a_idx, a_mime)) = audio_track {
            // SAFETY: Valid track index.
            if let Some(a_fmt_guard) = FormatGuard::from_raw(unsafe {
                AMediaExtractor_getTrackFormat(extractor.as_ptr(), a_idx)
            }) {
                let sample_rate =
                    a_fmt_guard.get_i32(c"sample-rate").unwrap_or(48_000).max(1) as u32;
                let channels = a_fmt_guard
                    .get_i32(c"channel-count")
                    .unwrap_or(2)
                    .clamp(1, 8) as u16;
                let pcm_encoding = a_fmt_guard
                    .get_i32(c"pcm-encoding")
                    .unwrap_or(ENCODING_PCM_16BIT);

                if let Ok(mut codec) = CodecGuard::create_decoder(&a_mime) {
                    // SAFETY: Valid codec and format pointers.
                    let cfg_status = unsafe {
                        AMediaCodec_configure(
                            codec.as_ptr(),
                            a_fmt_guard.as_ptr(),
                            ptr::null_mut(),
                            ptr::null_mut(),
                            0,
                        )
                    };
                    if cfg_status == AMEDIA_OK && codec.start().is_ok() {
                        // SAFETY: Valid audio track index.
                        let sel = unsafe { AMediaExtractor_selectTrack(extractor.as_ptr(), a_idx) };
                        if sel == AMEDIA_OK {
                            audio_codec = Some(codec);
                            selected_audio_track = Some(a_idx);
                            audio_fmt = AudioOutputFormat {
                                sample_rate,
                                channels,
                                pcm_encoding,
                            };
                        }
                    }
                }
            }
        }

        tracing::info!(
            width = video_fmt.crop_width,
            height = video_fmt.crop_height,
            color_format = video_fmt.color_format,
            has_audio = audio_codec.is_some(),
            audio_rate = audio_fmt.sample_rate,
            audio_channels = audio_fmt.channels,
            "Android MediaNDK decoder opened"
        );

        let has_audio = audio_codec.is_some();
        Ok(Self {
            video_codec,
            audio_codec,
            extractor,
            _custom_source: custom_source,
            _temp_file: temp_file,
            video_track: v_idx,
            audio_track: selected_audio_track,
            video_fmt,
            audio_fmt,
            extractor_eof: false,
            video_eos_in: false,
            audio_eos_in: !has_audio,
            video_eos_out: false,
            audio_eos_out: !has_audio,
        })
    }

    pub fn video_info(&self) -> VideoInfo {
        VideoInfo {
            width: self.video_fmt.crop_width as u32,
            height: self.video_fmt.crop_height as u32,
            color_matrix: self.video_fmt.color_matrix,
            color_range: self.video_fmt.color_range,
            has_audio: self.audio_codec.is_some(),
            audio_sample_rate: self.audio_fmt.sample_rate,
            audio_channels: self.audio_fmt.channels,
        }
    }

    pub fn seek_start(&mut self) -> Result<(), MovieError> {
        // SAFETY: Valid extractor and started codecs.
        check_status("AMediaExtractor_seekTo", unsafe {
            AMediaExtractor_seekTo(
                self.extractor.as_ptr(),
                0,
                AMEDIAEXTRACTOR_SEEK_PREVIOUS_SYNC,
            )
        })?;
        check_status("AMediaCodec_flush(video)", unsafe {
            AMediaCodec_flush(self.video_codec.as_ptr())
        })?;
        if let Some(audio) = &self.audio_codec {
            // SAFETY: Started audio codec.
            check_status("AMediaCodec_flush(audio)", unsafe {
                AMediaCodec_flush(audio.as_ptr())
            })?;
        }
        let has_audio = self.audio_codec.is_some();
        self.extractor_eof = false;
        self.video_eos_in = false;
        self.audio_eos_in = !has_audio;
        self.video_eos_out = false;
        self.audio_eos_out = !has_audio;
        Ok(())
    }

    pub fn read_next(
        &mut self,
        frame_out: &mut Nv12Frame,
        audio_out: &mut Vec<f32>,
    ) -> Result<DecodedItem, MovieError> {
        loop {
            if self.video_eos_out && self.audio_eos_out {
                return Ok(DecodedItem::Eof);
            }

            // 1. Feed up to a few packets from the shared extractor without blocking.
            self.feed_inputs()?;

            // 2. Drain audio output first (non-blocking) so audio never starves behind video.
            if !self.audio_eos_out
                && let Some(pts_us) = self.drain_audio(audio_out, 0)?
            {
                return Ok(DecodedItem::Audio { pts_us });
            }

            // 3. Drain video output (short wait when idle to avoid busy spinning).
            if !self.video_eos_out {
                let timeout_us = if self.audio_eos_out { 4_000 } else { 2_000 };
                if self.drain_video(frame_out, timeout_us)? {
                    return Ok(DecodedItem::Video);
                }
            } else if !self.audio_eos_out
                && let Some(pts_us) = self.drain_audio(audio_out, 4_000)?
            {
                return Ok(DecodedItem::Audio { pts_us });
            }
        }
    }

    fn feed_inputs(&mut self) -> Result<(), MovieError> {
        // Bound packets per pump so we keep both hardware video and audio pipelines fed across
        // interleaved MP4 chunks while still draining outputs promptly without deadlocking.
        for _ in 0..8 {
            if self.extractor_eof {
                break;
            }
            // SAFETY: Valid `AMediaExtractor*`.
            let track = unsafe { AMediaExtractor_getSampleTrackIndex(self.extractor.as_ptr()) };
            if track < 0 {
                self.extractor_eof = true;
                break;
            }
            let track_usize = track as usize;
            let codec_ptr = if track_usize == self.video_track {
                self.video_codec.as_ptr()
            } else if Some(track_usize) == self.audio_track {
                match &self.audio_codec {
                    Some(c) => c.as_ptr(),
                    None => {
                        // SAFETY: Valid extractor.
                        unsafe { AMediaExtractor_advance(self.extractor.as_ptr()) };
                        continue;
                    }
                }
            } else {
                // SAFETY: Valid extractor.
                unsafe { AMediaExtractor_advance(self.extractor.as_ptr()) };
                continue;
            };

            // SAFETY: Valid codec pointer; non-blocking dequeue.
            let in_idx = unsafe { AMediaCodec_dequeueInputBuffer(codec_ptr, 0) };
            if in_idx < 0 {
                // Target codec input queue is full; stop feeding and drain outputs first.
                break;
            }

            let mut buf_cap: usize = 0;
            // SAFETY: `in_idx >= 0` was just dequeued from `codec_ptr`.
            let buf_ptr =
                unsafe { AMediaCodec_getInputBuffer(codec_ptr, in_idx as usize, &mut buf_cap) };
            if buf_ptr.is_null() || buf_cap == 0 {
                return Err(ndk_err("AMediaCodec_getInputBuffer", -1));
            }

            // SAFETY: `buf_ptr` is writable for `buf_cap` bytes.
            let read = unsafe {
                AMediaExtractor_readSampleData(self.extractor.as_ptr(), buf_ptr, buf_cap)
            };
            if read < 0 {
                // `AMediaExtractor_getSampleTrackIndex` returned `>= 0` immediately before this
                // call, so `read < 0` is a read failure (network/I/O error or `buf_cap` smaller
                // than the sample), not normal end of stream. Surface an explicit error instead of
                // silently terminating playback early.
                // SAFETY: Valid `AMediaExtractor*`.
                let pts_us = unsafe { AMediaExtractor_getSampleTime(self.extractor.as_ptr()) };
                let after_track =
                    unsafe { AMediaExtractor_getSampleTrackIndex(self.extractor.as_ptr()) };
                let sample_size = data_source_api()
                    .and_then(|api| api.get_sample_size)
                    .map(|f| unsafe { f(self.extractor.as_ptr()) });
                tracing::warn!(
                    read,
                    buf_cap,
                    track,
                    after_track,
                    pts_us,
                    ?sample_size,
                    "AMediaExtractor_readSampleData failed"
                );
                return Err(MovieError::Platform {
                    context: "AMediaExtractor_readSampleData",
                    detail: format!(
                        "read={read} buf_cap={buf_cap} track={track} after_track={after_track} pts_us={pts_us} sample_size={sample_size:?}"
                    ),
                });
            }

            // SAFETY: Valid extractor state for current sample.
            let pts_us = unsafe { AMediaExtractor_getSampleTime(self.extractor.as_ptr()) }.max(0);
            let sample_flags = unsafe { AMediaExtractor_getSampleFlags(self.extractor.as_ptr()) };
            // Map AMediaExtractor flags explicitly: AMediaExtractor's ENCRYPTED (2) /
            // PARTIAL_FRAME (4) collide with AMediaCodec's CODEC_CONFIG (2) / END_OF_STREAM (4).
            let codec_flags = if (sample_flags & AMEDIAEXTRACTOR_SAMPLE_FLAG_SYNC) != 0 {
                AMEDIACODEC_BUFFER_FLAG_KEY_FRAME
            } else {
                0
            };
            // SAFETY: `in_idx` holds `read` bytes from `AMediaExtractor_readSampleData`.
            check_status("AMediaCodec_queueInputBuffer", unsafe {
                AMediaCodec_queueInputBuffer(
                    codec_ptr,
                    in_idx as usize,
                    0,
                    read as usize,
                    pts_us as u64,
                    codec_flags,
                )
            })?;
            // SAFETY: Valid extractor.
            unsafe { AMediaExtractor_advance(self.extractor.as_ptr()) };
        }

        if self.extractor_eof {
            if !self.video_eos_in {
                // SAFETY: Valid video codec.
                let idx = unsafe { AMediaCodec_dequeueInputBuffer(self.video_codec.as_ptr(), 0) };
                if idx >= 0 {
                    check_status("AMediaCodec_queueInputBuffer(video eos)", unsafe {
                        AMediaCodec_queueInputBuffer(
                            self.video_codec.as_ptr(),
                            idx as usize,
                            0,
                            0,
                            0,
                            AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM,
                        )
                    })?;
                    self.video_eos_in = true;
                }
            }
            if !self.audio_eos_in
                && let Some(audio) = &self.audio_codec
            {
                // SAFETY: Valid audio codec.
                let idx = unsafe { AMediaCodec_dequeueInputBuffer(audio.as_ptr(), 0) };
                if idx >= 0 {
                    check_status("AMediaCodec_queueInputBuffer(audio eos)", unsafe {
                        AMediaCodec_queueInputBuffer(
                            audio.as_ptr(),
                            idx as usize,
                            0,
                            0,
                            0,
                            AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM,
                        )
                    })?;
                    self.audio_eos_in = true;
                }
            }
        }

        Ok(())
    }

    fn drain_video(
        &mut self,
        frame_out: &mut Nv12Frame,
        timeout_us: i64,
    ) -> Result<bool, MovieError> {
        let mut info = AMediaCodecBufferInfo::default();
        // SAFETY: Valid started video codec.
        let status = unsafe {
            AMediaCodec_dequeueOutputBuffer(self.video_codec.as_ptr(), &mut info, timeout_us)
        };
        match status {
            AMEDIACODEC_INFO_TRY_AGAIN_LATER | AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED => Ok(false),
            AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED => {
                // SAFETY: Valid video codec; `FormatGuard` frees the returned format.
                if let Some(fmt) = FormatGuard::from_raw(unsafe {
                    AMediaCodec_getOutputFormat(self.video_codec.as_ptr())
                }) {
                    self.video_fmt = VideoOutputFormat::from_media_format(&fmt);
                    tracing::info!(
                        width = self.video_fmt.crop_width,
                        height = self.video_fmt.crop_height,
                        coded_h = self.video_fmt.height,
                        stride = self.video_fmt.stride,
                        slice_height = self.video_fmt.slice_height,
                        crop_left = self.video_fmt.crop_left,
                        crop_top = self.video_fmt.crop_top,
                        color_format = self.video_fmt.color_format,
                        "Android video output format changed"
                    );
                }
                Ok(false)
            }
            idx if idx >= 0 => {
                let mut produced = false;
                let eos = (info.flags & AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM) != 0;
                if info.size > 0 {
                    let mut buf_size: usize = 0;
                    // SAFETY: `idx` was just dequeued from `video_codec`.
                    let buf_ptr = unsafe {
                        AMediaCodec_getOutputBuffer(
                            self.video_codec.as_ptr(),
                            idx as usize,
                            &mut buf_size,
                        )
                    };
                    if !buf_ptr.is_null() {
                        let start = usize::try_from(info.offset).unwrap_or(0);
                        let len = usize::try_from(info.size).unwrap_or(0);
                        if start.saturating_add(len) <= buf_size {
                            // SAFETY: `[start..start+len]` lies within the dequeued output buffer.
                            let raw =
                                unsafe { std::slice::from_raw_parts(buf_ptr.add(start), len) };
                            let vfmt = self.video_fmt;
                            let tight_h = vfmt.crop_top + vfmt.crop_height;
                            let ok = if vfmt.is_planar_i420() {
                                let layout = SurfaceLayout {
                                    y_stride: vfmt.stride,
                                    slice_height: vfmt.slice_height,
                                    uv_stride: vfmt.stride.div_ceil(2),
                                    crop_left: vfmt.crop_left,
                                    crop_top: vfmt.crop_top,
                                    crop_width: vfmt.crop_width,
                                    crop_height: vfmt.crop_height,
                                };
                                pack_i420_to_nv12(raw, layout, vfmt.height, frame_out)
                                    || pack_i420_to_nv12(raw, layout, tight_h, frame_out)
                            } else {
                                let layout = SurfaceLayout {
                                    y_stride: vfmt.stride,
                                    slice_height: vfmt.slice_height,
                                    uv_stride: vfmt.stride,
                                    crop_left: vfmt.crop_left,
                                    crop_top: vfmt.crop_top,
                                    crop_width: vfmt.crop_width,
                                    crop_height: vfmt.crop_height,
                                };
                                pack_nv12_contiguous(raw, layout, vfmt.height, frame_out)
                                    || pack_nv12_contiguous(raw, layout, tight_h, frame_out)
                            };
                            if ok {
                                frame_out.pts_us = info.presentation_time_us;
                                frame_out.color_matrix = vfmt.color_matrix;
                                frame_out.color_range = vfmt.color_range;
                                produced = true;
                            } else {
                                tracing::warn!(
                                    buf_len = len,
                                    stride = vfmt.stride,
                                    slice_height = vfmt.slice_height,
                                    height = vfmt.height,
                                    crop_w = vfmt.crop_width,
                                    crop_h = vfmt.crop_height,
                                    color_format = vfmt.color_format,
                                    "Android video buffer smaller than expected layout"
                                );
                            }
                        }
                    }
                }
                // SAFETY: Always release every dequeued output buffer.
                unsafe {
                    let _ = AMediaCodec_releaseOutputBuffer(
                        self.video_codec.as_ptr(),
                        idx as usize,
                        false,
                    );
                }
                if eos {
                    self.video_eos_out = true;
                }
                Ok(produced)
            }
            err => Err(ndk_err(
                "AMediaCodec_dequeueOutputBuffer(video)",
                err as i32,
            )),
        }
    }

    fn drain_audio(
        &mut self,
        audio_out: &mut Vec<f32>,
        timeout_us: i64,
    ) -> Result<Option<i64>, MovieError> {
        let Some(audio) = &self.audio_codec else {
            self.audio_eos_out = true;
            return Ok(None);
        };
        let mut info = AMediaCodecBufferInfo::default();
        // SAFETY: Valid started audio codec.
        let status =
            unsafe { AMediaCodec_dequeueOutputBuffer(audio.as_ptr(), &mut info, timeout_us) };
        match status {
            AMEDIACODEC_INFO_TRY_AGAIN_LATER | AMEDIACODEC_INFO_OUTPUT_BUFFERS_CHANGED => Ok(None),
            AMEDIACODEC_INFO_OUTPUT_FORMAT_CHANGED => {
                // SAFETY: Valid audio codec.
                if let Some(fmt) =
                    FormatGuard::from_raw(unsafe { AMediaCodec_getOutputFormat(audio.as_ptr()) })
                {
                    if let Some(rate) = fmt.get_i32(c"sample-rate").filter(|&r| r > 0) {
                        self.audio_fmt.sample_rate = rate as u32;
                    }
                    if let Some(ch) = fmt.get_i32(c"channel-count").filter(|&c| c > 0) {
                        self.audio_fmt.channels = ch.min(8) as u16;
                    }
                    if let Some(enc) = fmt.get_i32(c"pcm-encoding") {
                        self.audio_fmt.pcm_encoding = enc;
                    }
                }
                Ok(None)
            }
            idx if idx >= 0 => {
                let mut produced_pts = None;
                let eos = (info.flags & AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM) != 0;
                if info.size > 0 {
                    let mut buf_size: usize = 0;
                    // SAFETY: `idx` was just dequeued from `audio`.
                    let buf_ptr = unsafe {
                        AMediaCodec_getOutputBuffer(audio.as_ptr(), idx as usize, &mut buf_size)
                    };
                    if !buf_ptr.is_null() {
                        let start = usize::try_from(info.offset).unwrap_or(0);
                        let len = usize::try_from(info.size).unwrap_or(0);
                        if start.saturating_add(len) <= buf_size {
                            // SAFETY: `[start..start+len]` lies within the dequeued output buffer.
                            let raw =
                                unsafe { std::slice::from_raw_parts(buf_ptr.add(start), len) };
                            if self.audio_fmt.pcm_encoding == ENCODING_PCM_FLOAT {
                                mixdown_f32_le_to_stereo(raw, self.audio_fmt.channels, audio_out);
                            } else {
                                mixdown_i16_le_to_stereo(raw, self.audio_fmt.channels, audio_out);
                            }
                            if !audio_out.is_empty() {
                                produced_pts = Some(info.presentation_time_us);
                            }
                        }
                    }
                }
                // SAFETY: Always release every dequeued output buffer.
                unsafe {
                    let _ = AMediaCodec_releaseOutputBuffer(audio.as_ptr(), idx as usize, false);
                }
                if eos {
                    self.audio_eos_out = true;
                }
                Ok(produced_pts)
            }
            err => Err(ndk_err(
                "AMediaCodec_dequeueOutputBuffer(audio)",
                err as i32,
            )),
        }
    }
}

/// Opens an `AMediaExtractor` for either a local file or a remote HTTP(S) URL.
///
/// For URLs: uses runtime-resolved `AMediaDataSource` + [`HttpRangeReader`] on Android API 28+,
/// cleanly falling back to a temp-file download via `AMediaExtractor_setDataSourceFd` on API
/// 26-27 or servers without HTTP Range support.
fn open_extractor(
    source: &MovieSource,
    cancel: Arc<AtomicBool>,
) -> Result<(ExtractorGuard, Option<CustomDataSourceGuard>, Option<File>), MovieError> {
    match source {
        MovieSource::File(path) => {
            let extractor = ExtractorGuard::new()?;
            let file = File::open(path)?;
            let len = i64::try_from(file.metadata()?.len()).map_err(|_| {
                MovieError::InvalidSource("movie file exceeds i64 byte length".into())
            })?;
            // SAFETY: `file.as_raw_fd()` stays open during the call; MediaExtractor dup's it.
            check_status("AMediaExtractor_setDataSourceFd", unsafe {
                AMediaExtractor_setDataSourceFd(extractor.as_ptr(), file.as_raw_fd(), 0, len)
            })?;
            Ok((extractor, None, None))
        }
        MovieSource::Url(url) => {
            if let Some(api) = data_source_api() {
                match HttpRangeReader::open(url.clone(), Arc::clone(&cancel)) {
                    Ok(reader) => {
                        let guard = CustomDataSourceGuard::new(api, reader)?;
                        let extractor = ExtractorGuard::new()?;
                        // SAFETY: `extractor` and `guard` are valid; `extractor` drops before
                        // `guard` on error (reverse declaration order).
                        let status = unsafe {
                            (api.set_data_source_custom)(extractor.as_ptr(), guard.as_ptr())
                        };
                        if status == AMEDIA_OK {
                            tracing::info!(
                                url = %url,
                                "Android movie streaming via AMediaDataSource + HttpRangeReader"
                            );
                            return Ok((extractor, Some(guard), None));
                        }
                        tracing::warn!(
                            status,
                            "AMediaExtractor_setDataSourceCustom failed; trying temp-file fallback"
                        );
                        // Drop `extractor` BEFORE `guard` so `ds_close` completes safely.
                        drop(extractor);
                        drop(guard);
                    }
                    Err(err) => {
                        tracing::warn!(
                            %err,
                            "HttpRangeReader open failed; trying temp-file fallback"
                        );
                    }
                }
            }

            tracing::info!(url = %url, "Android movie downloading via temp-file fallback");
            let (file, len) = download_to_temp_file(url, &cancel)?;
            let len_i64 = i64::try_from(len).map_err(|_| {
                MovieError::InvalidSource("downloaded movie exceeds i64 byte length".into())
            })?;
            let extractor = ExtractorGuard::new()?;
            // SAFETY: `file` is open and stays alive in the returned tuple.
            check_status("AMediaExtractor_setDataSourceFd(http fallback)", unsafe {
                AMediaExtractor_setDataSourceFd(extractor.as_ptr(), file.as_raw_fd(), 0, len_i64)
            })?;
            Ok((extractor, None, Some(file)))
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum VideoPerfHint {
    RealtimeAndRate,
    RealtimeOnly,
    None,
}

/// Configures and starts the Android hardware video decoder, preferring CTS-mandated
/// `COLOR_FormatYUV420Flexible` with real-time priority (`priority = 0`) and high operating
/// rate (`operating-rate = 120`), falling back cleanly if a decoder rejects the operating-rate
/// hint (e.g. on 1920x2160 alpha-stacked videos) or prefers its default color format / NV12.
fn configure_and_start_video_codec(
    extractor: &ExtractorGuard,
    track_idx: usize,
    mime: &str,
) -> Result<CodecGuard, MovieError> {
    let attempts = [
        (
            Some(COLOR_FORMAT_YUV420_FLEXIBLE),
            VideoPerfHint::RealtimeAndRate,
        ),
        (
            Some(COLOR_FORMAT_YUV420_FLEXIBLE),
            VideoPerfHint::RealtimeOnly,
        ),
        (None, VideoPerfHint::RealtimeAndRate),
        (None, VideoPerfHint::None),
        (Some(COLOR_FORMAT_YUV420_SEMI_PLANAR), VideoPerfHint::None),
    ];
    let mut last_err = ndk_err("AMediaCodec_configure(video)", -1);
    for (color_fmt, perf_hint) in attempts {
        let mut codec = CodecGuard::create_decoder(mime)?;
        // SAFETY: Valid extractor and track index.
        let fmt = FormatGuard::from_raw(unsafe {
            AMediaExtractor_getTrackFormat(extractor.as_ptr(), track_idx)
        })
        .ok_or_else(|| ndk_err("AMediaExtractor_getTrackFormat", -1))?;
        let max_input = fmt
            .get_i32(c"max-input-size")
            .unwrap_or(0)
            .max(MIN_VIDEO_MAX_INPUT_SIZE);
        fmt.set_i32(c"max-input-size", max_input);
        match perf_hint {
            VideoPerfHint::RealtimeAndRate => {
                fmt.set_i32(c"priority", VIDEO_PRIORITY_REALTIME);
                fmt.set_i32(c"operating-rate", VIDEO_OPERATING_RATE_FPS);
            }
            VideoPerfHint::RealtimeOnly => {
                fmt.set_i32(c"priority", VIDEO_PRIORITY_REALTIME);
            }
            VideoPerfHint::None => {}
        }
        if let Some(cf) = color_fmt {
            fmt.set_i32(c"color-format", cf);
        }
        // SAFETY: Valid codec and format pointers; ByteBuffer mode (`surface = null`).
        let status = unsafe {
            AMediaCodec_configure(
                codec.as_ptr(),
                fmt.as_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
            )
        };
        if status != AMEDIA_OK {
            tracing::debug!(
                ?color_fmt,
                ?perf_hint,
                status,
                "AMediaCodec_configure rejected format, trying next"
            );
            last_err = ndk_err("AMediaCodec_configure(video)", status);
            continue;
        }
        match codec.start() {
            Ok(()) => {
                tracing::info!(
                    ?color_fmt,
                    ?perf_hint,
                    max_input,
                    "Android video codec started"
                );
                return Ok(codec);
            }
            Err(err) => {
                tracing::debug!(
                    ?color_fmt,
                    ?perf_hint,
                    %err,
                    "AMediaCodec_start rejected format, trying next"
                );
                last_err = err;
            }
        }
    }
    Err(last_err)
}

fn check_status(context: &'static str, status: MediaStatus) -> Result<(), MovieError> {
    if status == AMEDIA_OK {
        Ok(())
    } else {
        Err(ndk_err(context, status))
    }
}

fn ndk_err(context: &'static str, status: MediaStatus) -> MovieError {
    MovieError::Platform {
        context,
        detail: format!("media_status_t {status}"),
    }
}
