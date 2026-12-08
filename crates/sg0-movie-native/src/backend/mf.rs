//! Windows Media Foundation (`IMFSourceReader`) hardware-accelerated MP4 backend.
//!
//! Talks directly to `ole32.dll`, `mfplat.dll`, and `mfreadwrite.dll` through minimal verified
//! COM vtables — zero external crate bloat and zero feature-unification churn on `windows`.
//! Supports both local file paths and progressive HTTP(S) URLs, requesting `MFVideoFormat_NV12`
//! video and `MFAudioFormat_Float` stereo PCM audio.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt as _;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::audio::mixdown_f32_le_to_stereo;
use crate::backend::DecodedItem;
use crate::nv12::{
    ColorMatrix, ColorRange, Nv12Frame, SurfaceLayout, VideoInfo, pack_nv12_contiguous,
};
use crate::{MovieError, MovieSource};

type HResult = i32;

const S_OK: HResult = 0;
const S_FALSE: HResult = 1;
const RPC_E_CHANGED_MODE: HResult = -0x7FFE_FEFA_i32; // 0x80010106
const COINIT_MULTITHREADED: u32 = 0x0;

// MF_SDK_VERSION (0x0002) << 16 | MF_API_VERSION (0x0070), Windows 7+ / 10+.
const MF_VERSION: u32 = 0x0002_0070;
// Full startup (initializes Winsock so MFCreateSourceReaderFromURL streams HTTP(S) URLs).
const MFSTARTUP_FULL: u32 = 0x0;

const MF_SOURCE_READER_ALL_STREAMS: u32 = 0xFFFF_FFFE;
const MF_SOURCE_READER_ANY_STREAM: u32 = 0xFFFF_FFFE;

const MF_SOURCE_READERF_ERROR: u32 = 0x1;
const MF_SOURCE_READERF_ENDOFSTREAM: u32 = 0x2;
const MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED: u32 = 0x20;

const MF2DBUFFER_LOCKFLAGS_READ: u32 = 0x1;

const MF_VIDEO_TRANSFER_MATRIX_BT709: u32 = 1;
const MF_VIDEO_TRANSFER_MATRIX_BT601: u32 = 2;

const MF_NOMINAL_RANGE_0_255: u32 = 1;
const MF_NOMINAL_RANGE_16_235: u32 = 2;

const VT_I8: u16 = 20;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

impl Guid {
    const fn new(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Self {
        Self {
            data1: d1,
            data2: d2,
            data3: d3,
            data4: d4,
        }
    }
}

const GUID_NULL: Guid = Guid::new(0, 0, 0, [0; 8]);

// Verified against Windows SDK 10.0.26100.0 (mfapi.h / mfobjects.h / mfreadwrite.h).
const MF_MEDIA_TYPE_AUDIO: Guid = Guid::new(
    0x7364_7561,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);
const MF_MEDIA_TYPE_VIDEO: Guid = Guid::new(
    0x7364_6976,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);
// FOURCC('N','V','1','2') = 0x3231564E.
const MF_VIDEO_FORMAT_NV12: Guid = Guid::new(
    0x3231_564E,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);
// WAVE_FORMAT_IEEE_FLOAT = 0x0003.
const MF_AUDIO_FORMAT_FLOAT: Guid = Guid::new(
    0x0000_0003,
    0x0000,
    0x0010,
    [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
);

const MF_MT_MAJOR_TYPE: Guid = Guid::new(
    0x48EB_A18E,
    0xF8C9,
    0x4687,
    [0xBF, 0x11, 0x0A, 0x74, 0xC9, 0xF9, 0x6A, 0x8F],
);
const MF_MT_SUBTYPE: Guid = Guid::new(
    0xF7E3_4C9A,
    0x42E8,
    0x4714,
    [0xB7, 0x4B, 0xCB, 0x29, 0xD7, 0x2C, 0x35, 0xE5],
);
const MF_MT_FRAME_SIZE: Guid = Guid::new(
    0x1652_C33D,
    0xD6B2,
    0x4012,
    [0xB8, 0x34, 0x72, 0x03, 0x08, 0x49, 0xA3, 0x7D],
);
const MF_MT_DEFAULT_STRIDE: Guid = Guid::new(
    0x644B_4E48,
    0x1E02,
    0x4516,
    [0xB0, 0xEB, 0xC0, 0x1C, 0xA9, 0xD4, 0x9A, 0xC6],
);
const MF_MT_MINIMUM_DISPLAY_APERTURE: Guid = Guid::new(
    0xD738_8766,
    0x18FE,
    0x48C6,
    [0xA1, 0x77, 0xEE, 0x89, 0x48, 0x67, 0xC8, 0xC4],
);
const MF_MT_GEOMETRIC_APERTURE: Guid = Guid::new(
    0x6675_8743,
    0x7E5F,
    0x400D,
    [0x98, 0x0A, 0xAA, 0x85, 0x96, 0xC8, 0x56, 0x96],
);
const MF_MT_YUV_MATRIX: Guid = Guid::new(
    0x3E23_D450,
    0x2C75,
    0x4D25,
    [0xA0, 0x0E, 0xB9, 0x16, 0x70, 0xD1, 0x23, 0x27],
);
const MF_MT_VIDEO_NOMINAL_RANGE: Guid = Guid::new(
    0xC21B_8EE5,
    0xB956,
    0x4071,
    [0x8D, 0xAF, 0x32, 0x5E, 0xDF, 0x5C, 0xAB, 0x11],
);

const MF_MT_AUDIO_NUM_CHANNELS: Guid = Guid::new(
    0x37E4_8BF5,
    0x645E,
    0x4C5B,
    [0x89, 0xDE, 0xAD, 0xA9, 0xE2, 0x9B, 0x69, 0x6A],
);
const MF_MT_AUDIO_SAMPLES_PER_SECOND: Guid = Guid::new(
    0x5FAE_EAE7,
    0x0290,
    0x4C31,
    [0x9E, 0x8A, 0xC5, 0x34, 0xF6, 0x8D, 0x9D, 0xBA],
);
const MF_MT_AUDIO_BITS_PER_SAMPLE: Guid = Guid::new(
    0xF2DE_B57F,
    0x40FA,
    0x4764,
    [0xAA, 0x33, 0xED, 0x4F, 0x2D, 0x1F, 0xF6, 0x69],
);

const MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS: Guid = Guid::new(
    0xA634_A91C,
    0x822B,
    0x41B9,
    [0xA4, 0x94, 0x4D, 0xE4, 0x64, 0x36, 0x12, 0xB0],
);

const IID_IMF2DBUFFER: Guid = Guid::new(
    0x7DC9_D5F9,
    0x9ED9,
    0x44EC,
    [0x9B, 0xBF, 0x06, 0x00, 0xBB, 0x58, 0x9F, 0xBB],
);
const IID_IMF2DBUFFER2: Guid = Guid::new(
    0x33AE_5EA6,
    0x4316,
    0x436F,
    [0x8D, 0xDD, 0xD7, 0x3D, 0x22, 0xF8, 0x29, 0xEC],
);

#[repr(C)]
struct PropVariantI64 {
    vt: u16,
    reserved1: u16,
    reserved2: u16,
    reserved3: u16,
    val: i64,
    #[cfg(target_pointer_width = "64")]
    _pad: u64,
}

impl PropVariantI64 {
    fn new(val: i64) -> Self {
        Self {
            vt: VT_I8,
            reserved1: 0,
            reserved2: 0,
            reserved3: 0,
            val,
            #[cfg(target_pointer_width = "64")]
            _pad: 0,
        }
    }
}

#[repr(C)]
struct MfOffset {
    fract: u16,
    value: i16,
}

#[repr(C)]
struct MfVideoArea {
    offset_x: MfOffset,
    offset_y: MfOffset,
    cx: i32,
    cy: i32,
}

// --- Minimal COM vtables ---

#[repr(C)]
struct IUnknownVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> HResult,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct IMFAttributesVtbl {
    base: IUnknownVtbl,
    _pad3_6: [*const c_void; 4], // [3..=6]
    get_uint32: unsafe extern "system" fn(*mut IMFAttributes, *const Guid, *mut u32) -> HResult, // [7]
    get_uint64: unsafe extern "system" fn(*mut IMFAttributes, *const Guid, *mut u64) -> HResult, // [8]
    _pad9: *const c_void, // [9]
    get_guid: unsafe extern "system" fn(*mut IMFAttributes, *const Guid, *mut Guid) -> HResult, // [10]
    _pad11_14: [*const c_void; 4], // [11..=14]
    get_blob: unsafe extern "system" fn(
        *mut IMFAttributes,
        *const Guid,
        *mut u8,
        u32,
        *mut u32,
    ) -> HResult, // [15]
    _pad16_20: [*const c_void; 5], // [16..=20]
    set_uint32: unsafe extern "system" fn(*mut IMFAttributes, *const Guid, u32) -> HResult, // [21]
    _pad22_23: [*const c_void; 2], // [22..=23]
    set_guid: unsafe extern "system" fn(*mut IMFAttributes, *const Guid, *const Guid) -> HResult, // [24]
    _pad25_32: [*const c_void; 8], // [25..=32]
}

#[repr(C)]
struct IMFAttributes {
    vtbl: *const IMFAttributesVtbl,
}

// IMFMediaType inherits IMFAttributes; we only use IMFAttributes methods on it.
#[repr(C)]
struct IMFMediaType {
    vtbl: *const IMFAttributesVtbl,
}

#[repr(C)]
struct IMFMediaBufferVtbl {
    base: IUnknownVtbl,
    lock:
        unsafe extern "system" fn(*mut IMFMediaBuffer, *mut *mut u8, *mut u32, *mut u32) -> HResult, // [3]
    unlock: unsafe extern "system" fn(*mut IMFMediaBuffer) -> HResult, // [4]
    get_current_length: unsafe extern "system" fn(*mut IMFMediaBuffer, *mut u32) -> HResult, // [5]
}

#[repr(C)]
struct IMFMediaBuffer {
    vtbl: *const IMFMediaBufferVtbl,
}

#[repr(C)]
struct IMF2DBufferVtbl {
    base: IUnknownVtbl,
    lock_2d: unsafe extern "system" fn(*mut IMF2DBuffer, *mut *mut u8, *mut i32) -> HResult, // [3]
    unlock_2d: unsafe extern "system" fn(*mut IMF2DBuffer) -> HResult,                       // [4]
    _pad5_6: [*const c_void; 2], // [5..=6]
    get_contiguous_length: unsafe extern "system" fn(*mut IMF2DBuffer, *mut u32) -> HResult, // [7]
    _pad8_9: [*const c_void; 2], // [8..=9]
}

#[repr(C)]
struct IMF2DBuffer {
    vtbl: *const IMF2DBufferVtbl,
}

#[repr(C)]
struct IMF2DBuffer2Vtbl {
    base: IMF2DBufferVtbl, // [0..=9]
    lock_2d_size: unsafe extern "system" fn(
        *mut IMF2DBuffer2,
        u32,
        *mut *mut u8,
        *mut i32,
        *mut *mut u8,
        *mut u32,
    ) -> HResult, // [10]
}

#[repr(C)]
struct IMF2DBuffer2 {
    vtbl: *const IMF2DBuffer2Vtbl,
}

#[repr(C)]
struct IMFSampleVtbl {
    base: IMFAttributesVtbl,       // [0..=32]
    _pad33_40: [*const c_void; 8], // [33..=40]
    convert_to_contiguous_buffer:
        unsafe extern "system" fn(*mut IMFSample, *mut *mut IMFMediaBuffer) -> HResult, // [41]
}

#[repr(C)]
struct IMFSample {
    vtbl: *const IMFSampleVtbl,
}

#[repr(C)]
struct IMFSourceReaderVtbl {
    base: IUnknownVtbl,
    _get_stream_selection: *const c_void, // [3]
    set_stream_selection: unsafe extern "system" fn(*mut IMFSourceReader, u32, i32) -> HResult, // [4]
    get_native_media_type: unsafe extern "system" fn(
        *mut IMFSourceReader,
        u32,
        u32,
        *mut *mut IMFMediaType,
    ) -> HResult, // [5]
    get_current_media_type:
        unsafe extern "system" fn(*mut IMFSourceReader, u32, *mut *mut IMFMediaType) -> HResult, // [6]
    set_current_media_type: unsafe extern "system" fn(
        *mut IMFSourceReader,
        u32,
        *mut u32,
        *mut IMFMediaType,
    ) -> HResult, // [7]
    set_current_position: unsafe extern "system" fn(
        *mut IMFSourceReader,
        *const Guid,
        *const PropVariantI64,
    ) -> HResult, // [8]
    read_sample: unsafe extern "system" fn(
        *mut IMFSourceReader,
        u32,
        u32,
        *mut u32,
        *mut u32,
        *mut i64,
        *mut *mut IMFSample,
    ) -> HResult, // [9]
    flush: unsafe extern "system" fn(*mut IMFSourceReader, u32) -> HResult, // [10]
}

#[repr(C)]
struct IMFSourceReader {
    vtbl: *const IMFSourceReaderVtbl,
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> HResult;
    fn CoUninitialize();
}

#[link(name = "mfplat")]
unsafe extern "system" {
    fn MFStartup(version: u32, flags: u32) -> HResult;
    fn MFShutdown() -> HResult;
    fn MFCreateAttributes(attrs: *mut *mut IMFAttributes, initial_size: u32) -> HResult;
    fn MFCreateMediaType(mt: *mut *mut IMFMediaType) -> HResult;
}

#[link(name = "mfreadwrite")]
unsafe extern "system" {
    fn MFCreateSourceReaderFromURL(
        url: *const u16,
        attrs: *mut IMFAttributes,
        reader: *mut *mut IMFSourceReader,
    ) -> HResult;
}

/// RAII smart pointer for COM interfaces whose layout starts with a vtable pointer beginning
/// with `IUnknownVtbl`.
struct ComPtr<T>(NonNull<T>);

impl<T> ComPtr<T> {
    /// Wraps a raw COM pointer returned by a factory function (does not `AddRef`).
    unsafe fn from_raw(ptr: *mut T) -> Option<Self> {
        NonNull::new(ptr).map(Self)
    }

    fn as_ptr(&self) -> *mut T {
        self.0.as_ptr()
    }
}

impl<T> Drop for ComPtr<T> {
    fn drop(&mut self) {
        // SAFETY: Every COM type wrapped in `ComPtr` has `vtbl: *const ...` as its first field
        // whose first three entries are `IUnknownVtbl`.
        unsafe {
            let vtbl = *(self.0.as_ptr() as *const *const IUnknownVtbl);
            ((*vtbl).release)(self.0.as_ptr().cast());
        }
    }
}

/// Initializes COM (MTA) and Media Foundation for the lifetime of a decoder; shuts both down
/// cleanly after all COM interfaces have been released.
struct MfRuntime {
    co_initialized: bool,
}

impl MfRuntime {
    fn init() -> Result<Self, MovieError> {
        // SAFETY: Standard per-thread COM initialization.
        let co_hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_MULTITHREADED) };
        let co_initialized = match co_hr {
            S_OK | S_FALSE => true,
            RPC_E_CHANGED_MODE => false,
            hr => return Err(mf_err("CoInitializeEx", hr)),
        };
        // SAFETY: Balanced with `MFShutdown` in `Drop`.
        let mf_hr = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) };
        if mf_hr < 0 {
            if co_initialized {
                // SAFETY: `CoInitializeEx` succeeded above.
                unsafe { CoUninitialize() };
            }
            return Err(mf_err("MFStartup", mf_hr));
        }
        Ok(Self { co_initialized })
    }
}

impl Drop for MfRuntime {
    fn drop(&mut self) {
        // SAFETY: Balanced with `MFStartup` and `CoInitializeEx` in `init`.
        unsafe {
            let _ = MFShutdown();
            if self.co_initialized {
                CoUninitialize();
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct VideoFormat {
    coded_width: u32,
    coded_height: u32,
    default_stride: usize,
    crop_left: usize,
    crop_top: usize,
    display_width: u32,
    display_height: u32,
    color_matrix: ColorMatrix,
    color_range: ColorRange,
}

pub(crate) struct MfDecoder {
    // Field drop order matters: `reader` MUST drop before `_runtime` calls `MFShutdown`.
    reader: ComPtr<IMFSourceReader>,
    video_stream: u32,
    audio_stream: Option<u32>,
    video_fmt: VideoFormat,
    audio_sample_rate: u32,
    audio_channels: u16,
    video_eof: bool,
    audio_eof: bool,
    _runtime: MfRuntime,
}

impl MfDecoder {
    pub fn open(
        source: &MovieSource,
        preferred_audio_rate: u32,
        decode_audio: bool,
        _cancel: Arc<AtomicBool>,
    ) -> Result<Self, MovieError> {
        let runtime = MfRuntime::init()?;

        let wide_url = encode_wide_source(source)?;

        let mut attrs_ptr: *mut IMFAttributes = ptr::null_mut();
        // SAFETY: Valid out pointer; `ComPtr` takes ownership on success.
        check_hr("MFCreateAttributes", unsafe {
            MFCreateAttributes(&mut attrs_ptr, 2)
        })?;
        // SAFETY: `MFCreateAttributes` succeeded with a non-null pointer.
        let attrs = unsafe { ComPtr::from_raw(attrs_ptr) }
            .ok_or_else(|| mf_err("MFCreateAttributes", -1))?;

        // Enable DXVA hardware decoding. Note: do NOT set `MF_LOW_LATENCY = 1` because
        // Windows' H.264 decoder disables B-frame DPB reordering under low-latency mode,
        // emitting frames in decode order with backwards PTS on libx264 streams.
        let _ = attr_set_uint32(attrs.as_ptr(), &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);

        let mut reader_ptr: *mut IMFSourceReader = ptr::null_mut();
        // SAFETY: `wide_url` is NUL-terminated UTF-16; `attrs` is a valid `IMFAttributes`.
        check_hr("MFCreateSourceReaderFromURL", unsafe {
            MFCreateSourceReaderFromURL(wide_url.as_ptr(), attrs.as_ptr(), &mut reader_ptr)
        })?;
        // SAFETY: `MFCreateSourceReaderFromURL` succeeded.
        let reader = unsafe { ComPtr::from_raw(reader_ptr) }
            .ok_or_else(|| mf_err("MFCreateSourceReaderFromURL", -1))?;

        let (video_stream, mut audio_stream) = discover_streams(&reader)?;
        if !decode_audio {
            audio_stream = None;
        }

        // Deselect all streams, then select only our video (and optional audio) stream.
        set_stream_selection(&reader, MF_SOURCE_READER_ALL_STREAMS, false)?;
        set_stream_selection(&reader, video_stream, true)?;
        configure_video_nv12(&reader, video_stream)?;
        let video_fmt = read_video_format(&reader, video_stream)?;

        let mut audio_sample_rate = 0u32;
        let mut audio_channels = 0u16;
        if let Some(a_idx) = audio_stream {
            if set_stream_selection(&reader, a_idx, true).is_ok()
                && configure_audio_float(&reader, a_idx, preferred_audio_rate).is_ok()
                && let Ok((rate, ch)) = read_audio_format(&reader, a_idx)
            {
                audio_sample_rate = rate;
                audio_channels = ch;
            } else {
                let _ = set_stream_selection(&reader, a_idx, false);
                audio_stream = None;
            }
        }

        tracing::debug!(
            width = video_fmt.display_width,
            height = video_fmt.display_height,
            coded_w = video_fmt.coded_width,
            coded_h = video_fmt.coded_height,
            stride = video_fmt.default_stride,
            has_audio = audio_stream.is_some(),
            audio_sample_rate,
            audio_channels,
            "Windows Media Foundation decoder opened"
        );

        Ok(Self {
            reader,
            video_stream,
            audio_stream,
            video_fmt,
            audio_sample_rate,
            audio_channels,
            video_eof: false,
            audio_eof: audio_stream.is_none(),
            _runtime: runtime,
        })
    }

    pub fn video_info(&self) -> VideoInfo {
        VideoInfo {
            width: self.video_fmt.display_width,
            height: self.video_fmt.display_height,
            color_matrix: self.video_fmt.color_matrix,
            color_range: self.video_fmt.color_range,
            has_audio: self.audio_stream.is_some(),
            audio_sample_rate: self.audio_sample_rate,
            audio_channels: self.audio_channels,
        }
    }

    pub fn seek_start(&mut self) -> Result<(), MovieError> {
        // SAFETY: Valid COM pointer on `IMFSourceReader`.
        check_hr("Flush", unsafe {
            let vtbl = (*self.reader.as_ptr()).vtbl;
            ((*vtbl).flush)(self.reader.as_ptr(), MF_SOURCE_READER_ALL_STREAMS)
        })?;
        let pos = PropVariantI64::new(0);
        // SAFETY: `GUID_NULL` means 100-ns units; `pos` is a valid `VT_I8` `PROPVARIANT`.
        check_hr("SetCurrentPosition", unsafe {
            let vtbl = (*self.reader.as_ptr()).vtbl;
            ((*vtbl).set_current_position)(self.reader.as_ptr(), &GUID_NULL, &pos)
        })?;
        self.video_eof = false;
        self.audio_eof = self.audio_stream.is_none();
        Ok(())
    }

    pub fn read_next(
        &mut self,
        frame_out: &mut Nv12Frame,
        audio_out: &mut Vec<f32>,
    ) -> Result<DecodedItem, MovieError> {
        loop {
            if self.video_eof && self.audio_eof {
                return Ok(DecodedItem::Eof);
            }

            let mut actual_stream: u32 = 0;
            let mut flags: u32 = 0;
            let mut timestamp_100ns: i64 = 0;
            let mut sample_ptr: *mut IMFSample = ptr::null_mut();

            // SAFETY: Valid COM pointer and out pointers.
            check_hr("ReadSample", unsafe {
                let vtbl = (*self.reader.as_ptr()).vtbl;
                ((*vtbl).read_sample)(
                    self.reader.as_ptr(),
                    MF_SOURCE_READER_ANY_STREAM,
                    0,
                    &mut actual_stream,
                    &mut flags,
                    &mut timestamp_100ns,
                    &mut sample_ptr,
                )
            })?;

            // SAFETY: Ownership of returned COM `IMFSample` transferred to `ComPtr`.
            let sample = unsafe { ComPtr::from_raw(sample_ptr) };

            if flags & MF_SOURCE_READERF_ERROR != 0 {
                return Err(MovieError::Platform {
                    context: "ReadSample",
                    detail: format!("stream {actual_stream} reported MF_SOURCE_READERF_ERROR"),
                });
            }

            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED != 0 {
                if actual_stream == self.video_stream {
                    self.video_fmt = read_video_format(&self.reader, self.video_stream)?;
                } else if Some(actual_stream) == self.audio_stream
                    && let Ok((rate, ch)) = read_audio_format(&self.reader, actual_stream)
                {
                    self.audio_sample_rate = rate;
                    self.audio_channels = ch;
                }
            }

            if flags & MF_SOURCE_READERF_ENDOFSTREAM != 0 {
                if actual_stream == self.video_stream {
                    self.video_eof = true;
                } else if Some(actual_stream) == self.audio_stream {
                    self.audio_eof = true;
                }
                if self.video_eof && self.audio_eof {
                    return Ok(DecodedItem::Eof);
                }
            }

            let Some(sample) = sample else {
                continue;
            };

            let pts_us = timestamp_100ns / 10;

            if actual_stream == self.video_stream {
                extract_video_sample(&sample, self.video_fmt, pts_us, frame_out)?;
                return Ok(DecodedItem::Video);
            } else if Some(actual_stream) == self.audio_stream {
                extract_audio_sample(&sample, self.audio_channels, audio_out)?;
                if !audio_out.is_empty() {
                    return Ok(DecodedItem::Audio { pts_us });
                }
            }
        }
    }
}

fn encode_wide_source(source: &MovieSource) -> Result<Vec<u16>, MovieError> {
    let mut wide: Vec<u16> = match source {
        MovieSource::File(path) => {
            if !path.exists() {
                return Err(MovieError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("movie file not found: {}", path.display()),
                )));
            }
            path.as_os_str().encode_wide().collect()
        }
        MovieSource::Url(url) => {
            if url.is_empty() || url.contains('\0') {
                return Err(MovieError::InvalidSource("empty or invalid URL".into()));
            }
            url.encode_utf16().collect()
        }
    };
    if wide.contains(&0) {
        return Err(MovieError::InvalidSource("source contains NUL byte".into()));
    }
    wide.push(0);
    Ok(wide)
}

fn discover_streams(reader: &ComPtr<IMFSourceReader>) -> Result<(u32, Option<u32>), MovieError> {
    let mut video: Option<u32> = None;
    let mut audio: Option<u32> = None;

    for idx in 0..32u32 {
        let mut mt_ptr: *mut IMFMediaType = ptr::null_mut();
        // SAFETY: Valid COM pointer.
        let hr = unsafe {
            let vtbl = (*reader.as_ptr()).vtbl;
            ((*vtbl).get_native_media_type)(reader.as_ptr(), idx, 0, &mut mt_ptr)
        };
        if hr < 0 {
            break;
        }
        // SAFETY: `get_native_media_type` succeeded.
        let Some(mt) = (unsafe { ComPtr::from_raw(mt_ptr) }) else {
            break;
        };
        if let Ok(major) = attr_get_guid(mt.as_ptr().cast(), &MF_MT_MAJOR_TYPE) {
            if major == MF_MEDIA_TYPE_VIDEO && video.is_none() {
                video = Some(idx);
            } else if major == MF_MEDIA_TYPE_AUDIO && audio.is_none() {
                audio = Some(idx);
            }
        }
    }

    let video = video.ok_or(MovieError::NoVideoTrack)?;
    Ok((video, audio))
}

fn set_stream_selection(
    reader: &ComPtr<IMFSourceReader>,
    stream: u32,
    selected: bool,
) -> Result<(), MovieError> {
    // SAFETY: Valid COM pointer.
    check_hr("SetStreamSelection", unsafe {
        let vtbl = (*reader.as_ptr()).vtbl;
        ((*vtbl).set_stream_selection)(reader.as_ptr(), stream, i32::from(selected))
    })
}

fn configure_video_nv12(
    reader: &ComPtr<IMFSourceReader>,
    video_stream: u32,
) -> Result<(), MovieError> {
    let mt = create_media_type()?;
    attr_set_guid(mt.as_ptr().cast(), &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO)?;
    attr_set_guid(mt.as_ptr().cast(), &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12)?;
    // SAFETY: Valid COM pointers.
    check_hr("SetCurrentMediaType(video NV12)", unsafe {
        let vtbl = (*reader.as_ptr()).vtbl;
        ((*vtbl).set_current_media_type)(
            reader.as_ptr(),
            video_stream,
            ptr::null_mut(),
            mt.as_ptr(),
        )
    })
}

fn configure_audio_float(
    reader: &ComPtr<IMFSourceReader>,
    audio_stream: u32,
    preferred_rate: u32,
) -> Result<(), MovieError> {
    let mt = create_media_type()?;
    attr_set_guid(mt.as_ptr().cast(), &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_AUDIO)?;
    attr_set_guid(mt.as_ptr().cast(), &MF_MT_SUBTYPE, &MF_AUDIO_FORMAT_FLOAT)?;
    let _ = attr_set_uint32(mt.as_ptr().cast(), &MF_MT_AUDIO_NUM_CHANNELS, 2);
    let _ = attr_set_uint32(
        mt.as_ptr().cast(),
        &MF_MT_AUDIO_SAMPLES_PER_SECOND,
        preferred_rate,
    );
    let _ = attr_set_uint32(mt.as_ptr().cast(), &MF_MT_AUDIO_BITS_PER_SAMPLE, 32);

    // SAFETY: Valid COM pointers.
    let hr = unsafe {
        let vtbl = (*reader.as_ptr()).vtbl;
        ((*vtbl).set_current_media_type)(
            reader.as_ptr(),
            audio_stream,
            ptr::null_mut(),
            mt.as_ptr(),
        )
    };
    if hr >= 0 {
        return Ok(());
    }

    // Fallback: let MF choose native channel count & sample rate in float PCM; our resampler
    // converts to target stereo rate if needed.
    let fallback = create_media_type()?;
    attr_set_guid(
        fallback.as_ptr().cast(),
        &MF_MT_MAJOR_TYPE,
        &MF_MEDIA_TYPE_AUDIO,
    )?;
    attr_set_guid(
        fallback.as_ptr().cast(),
        &MF_MT_SUBTYPE,
        &MF_AUDIO_FORMAT_FLOAT,
    )?;
    // SAFETY: Valid COM pointers.
    check_hr("SetCurrentMediaType(audio Float)", unsafe {
        let vtbl = (*reader.as_ptr()).vtbl;
        ((*vtbl).set_current_media_type)(
            reader.as_ptr(),
            audio_stream,
            ptr::null_mut(),
            fallback.as_ptr(),
        )
    })
}

fn read_video_format(
    reader: &ComPtr<IMFSourceReader>,
    video_stream: u32,
) -> Result<VideoFormat, MovieError> {
    let mt = get_current_media_type(reader, video_stream)?;
    let attrs = mt.as_ptr().cast::<IMFAttributes>();

    let packed_size = attr_get_uint64(attrs, &MF_MT_FRAME_SIZE)?;
    let coded_width = (packed_size >> 32) as u32;
    let coded_height = (packed_size & 0xFFFF_FFFF) as u32;

    let default_stride = attr_get_uint32(attrs, &MF_MT_DEFAULT_STRIDE)
        .map(|raw| (raw as i32).unsigned_abs() as usize)
        .unwrap_or(coded_width as usize)
        .max(coded_width as usize);

    let (crop_left, crop_top, display_width, display_height) =
        read_video_area(attrs, &MF_MT_MINIMUM_DISPLAY_APERTURE)
            .or_else(|| read_video_area(attrs, &MF_MT_GEOMETRIC_APERTURE))
            .unwrap_or((0, 0, coded_width, coded_height));

    let color_matrix = match attr_get_uint32(attrs, &MF_MT_YUV_MATRIX) {
        Ok(MF_VIDEO_TRANSFER_MATRIX_BT601) => ColorMatrix::Bt601,
        Ok(MF_VIDEO_TRANSFER_MATRIX_BT709) | Ok(_) | Err(_) => ColorMatrix::Bt709,
    };

    let color_range = match attr_get_uint32(attrs, &MF_MT_VIDEO_NOMINAL_RANGE) {
        Ok(MF_NOMINAL_RANGE_0_255) => ColorRange::Full,
        Ok(MF_NOMINAL_RANGE_16_235) | Ok(_) | Err(_) => ColorRange::Limited,
    };

    Ok(VideoFormat {
        coded_width,
        coded_height,
        default_stride,
        crop_left,
        crop_top,
        display_width: display_width & !1,
        display_height: display_height & !1,
        color_matrix,
        color_range,
    })
}

fn read_video_area(attrs: *mut IMFAttributes, key: &Guid) -> Option<(usize, usize, u32, u32)> {
    let mut area = MfVideoArea {
        offset_x: MfOffset { fract: 0, value: 0 },
        offset_y: MfOffset { fract: 0, value: 0 },
        cx: 0,
        cy: 0,
    };
    let mut got: u32 = 0;
    // SAFETY: `area` is `repr(C)` matching `MFVideoArea` (16 bytes).
    let hr = unsafe {
        let vtbl = (*attrs).vtbl;
        ((*vtbl).get_blob)(
            attrs,
            key,
            (&raw mut area).cast::<u8>(),
            std::mem::size_of::<MfVideoArea>() as u32,
            &mut got,
        )
    };
    if hr < 0 || got as usize != std::mem::size_of::<MfVideoArea>() || area.cx <= 0 || area.cy <= 0
    {
        return None;
    }
    let left = usize::try_from(area.offset_x.value).unwrap_or(0);
    let top = usize::try_from(area.offset_y.value).unwrap_or(0);
    Some((left, top, area.cx as u32, area.cy as u32))
}

fn read_audio_format(
    reader: &ComPtr<IMFSourceReader>,
    audio_stream: u32,
) -> Result<(u32, u16), MovieError> {
    let mt = get_current_media_type(reader, audio_stream)?;
    let attrs = mt.as_ptr().cast::<IMFAttributes>();
    let rate = attr_get_uint32(attrs, &MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
    let channels = attr_get_uint32(attrs, &MF_MT_AUDIO_NUM_CHANNELS)?;
    Ok((rate, u16::try_from(channels).unwrap_or(2)))
}

fn get_current_media_type(
    reader: &ComPtr<IMFSourceReader>,
    stream: u32,
) -> Result<ComPtr<IMFMediaType>, MovieError> {
    let mut mt_ptr: *mut IMFMediaType = ptr::null_mut();
    // SAFETY: Valid COM pointer.
    check_hr("GetCurrentMediaType", unsafe {
        let vtbl = (*reader.as_ptr()).vtbl;
        ((*vtbl).get_current_media_type)(reader.as_ptr(), stream, &mut mt_ptr)
    })?;
    // SAFETY: `GetCurrentMediaType` succeeded.
    unsafe { ComPtr::from_raw(mt_ptr) }.ok_or_else(|| mf_err("GetCurrentMediaType", -1))
}

fn create_media_type() -> Result<ComPtr<IMFMediaType>, MovieError> {
    let mut mt_ptr: *mut IMFMediaType = ptr::null_mut();
    // SAFETY: Valid out pointer.
    check_hr("MFCreateMediaType", unsafe {
        MFCreateMediaType(&mut mt_ptr)
    })?;
    // SAFETY: `MFCreateMediaType` succeeded.
    unsafe { ComPtr::from_raw(mt_ptr) }.ok_or_else(|| mf_err("MFCreateMediaType", -1))
}

fn extract_video_sample(
    sample: &ComPtr<IMFSample>,
    fmt: VideoFormat,
    pts_us: i64,
    frame_out: &mut Nv12Frame,
) -> Result<(), MovieError> {
    let buf = sample_contiguous_buffer(sample)?;

    // Prefer `IMF2DBuffer2::Lock2DSize` so we get both exact row pitch and exact byte length.
    if let Some(buf2d2) = query_interface::<IMF2DBuffer2>(buf.as_ptr().cast(), &IID_IMF2DBUFFER2) {
        let mut scanline0: *mut u8 = ptr::null_mut();
        let mut pitch: i32 = 0;
        let mut buf_start: *mut u8 = ptr::null_mut();
        let mut buf_len: u32 = 0;
        // SAFETY: Valid `IMF2DBuffer2` pointer.
        let hr = unsafe {
            let vtbl = (*buf2d2.as_ptr()).vtbl;
            ((*vtbl).lock_2d_size)(
                buf2d2.as_ptr(),
                MF2DBUFFER_LOCKFLAGS_READ,
                &mut scanline0,
                &mut pitch,
                &mut buf_start,
                &mut buf_len,
            )
        };
        if hr >= 0 && !scanline0.is_null() && pitch > 0 && !buf_start.is_null() && buf_len > 0 {
            struct Unlock2D2<'a>(&'a ComPtr<IMF2DBuffer2>);
            impl Drop for Unlock2D2<'_> {
                fn drop(&mut self) {
                    // SAFETY: Paired with `Lock2DSize` above.
                    unsafe {
                        let vtbl = (*self.0.as_ptr()).vtbl;
                        let _ = ((*vtbl).base.unlock_2d)(self.0.as_ptr().cast());
                    }
                }
            }
            let _guard = Unlock2D2(&buf2d2);

            let offset = (scanline0 as usize).saturating_sub(buf_start as usize);
            let avail = (buf_len as usize).saturating_sub(offset);
            // SAFETY: `scanline0` lies within `[buf_start, buf_start + buf_len)` while locked.
            let slice = unsafe { std::slice::from_raw_parts(scanline0, avail) };
            let stride = pitch as usize;
            return finish_nv12(slice, stride, fmt, pts_us, frame_out);
        }
    }

    // Fallback to `IMF2DBuffer::Lock2D` if `IMF2DBuffer2` is unavailable.
    if let Some(buf2d) = query_interface::<IMF2DBuffer>(buf.as_ptr().cast(), &IID_IMF2DBUFFER) {
        let mut contig_len: u32 = 0;
        // SAFETY: Valid `IMF2DBuffer` pointer.
        let len_hr = unsafe {
            let vtbl = (*buf2d.as_ptr()).vtbl;
            ((*vtbl).get_contiguous_length)(buf2d.as_ptr(), &mut contig_len)
        };
        let mut scanline0: *mut u8 = ptr::null_mut();
        let mut pitch: i32 = 0;
        // SAFETY: Valid `IMF2DBuffer` pointer.
        let hr = unsafe {
            let vtbl = (*buf2d.as_ptr()).vtbl;
            ((*vtbl).lock_2d)(buf2d.as_ptr(), &mut scanline0, &mut pitch)
        };
        if hr >= 0 && !scanline0.is_null() && pitch > 0 {
            struct Unlock2D<'a>(&'a ComPtr<IMF2DBuffer>);
            impl Drop for Unlock2D<'_> {
                fn drop(&mut self) {
                    // SAFETY: Paired with `Lock2D` above.
                    unsafe {
                        let vtbl = (*self.0.as_ptr()).vtbl;
                        let _ = ((*vtbl).unlock_2d)(self.0.as_ptr());
                    }
                }
            }
            let _guard = Unlock2D(&buf2d);
            let stride = pitch as usize;
            let expected = stride * (fmt.coded_height as usize) * 3 / 2;
            let avail = if len_hr >= 0 && (contig_len as usize) >= expected {
                contig_len as usize
            } else {
                expected
            };
            // SAFETY: `IMF2DBuffer::Lock2D` locks the 2D NV12 surface of `pitch * coded_height * 3/2`.
            let slice = unsafe { std::slice::from_raw_parts(scanline0, avail) };
            return finish_nv12(slice, stride, fmt, pts_us, frame_out);
        }
    }

    // Final fallback: `IMFMediaBuffer::Lock` with `MF_MT_DEFAULT_STRIDE`.
    let mut ptr: *mut u8 = ptr::null_mut();
    let mut max_len: u32 = 0;
    let mut cur_len: u32 = 0;
    // SAFETY: Valid `IMFMediaBuffer` pointer.
    check_hr("IMFMediaBuffer::Lock", unsafe {
        let vtbl = (*buf.as_ptr()).vtbl;
        ((*vtbl).lock)(buf.as_ptr(), &mut ptr, &mut max_len, &mut cur_len)
    })?;
    struct UnlockBuf<'a>(&'a ComPtr<IMFMediaBuffer>);
    impl Drop for UnlockBuf<'_> {
        fn drop(&mut self) {
            // SAFETY: Paired with `Lock` above.
            unsafe {
                let vtbl = (*self.0.as_ptr()).vtbl;
                let _ = ((*vtbl).unlock)(self.0.as_ptr());
            }
        }
    }
    let _guard = UnlockBuf(&buf);
    if ptr.is_null() || cur_len == 0 {
        return Err(MovieError::Platform {
            context: "IMFMediaBuffer::Lock",
            detail: "empty video buffer".into(),
        });
    }
    // SAFETY: `ptr` is valid for `cur_len` bytes while locked.
    let slice = unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) };
    finish_nv12(slice, fmt.default_stride, fmt, pts_us, frame_out)
}

fn finish_nv12(
    src: &[u8],
    stride: usize,
    fmt: VideoFormat,
    pts_us: i64,
    frame_out: &mut Nv12Frame,
) -> Result<(), MovieError> {
    let layout = SurfaceLayout {
        y_stride: stride,
        slice_height: fmt.coded_height as usize,
        uv_stride: stride,
        crop_left: fmt.crop_left,
        crop_top: fmt.crop_top,
        crop_width: fmt.display_width as usize,
        crop_height: fmt.display_height as usize,
    };
    if !pack_nv12_contiguous(src, layout, fmt.display_height as usize, frame_out) {
        return Err(MovieError::Platform {
            context: "pack_nv12",
            detail: format!(
                "NV12 buffer too small ({} bytes for {}x{} coded {}x{} stride {})",
                src.len(),
                fmt.display_width,
                fmt.display_height,
                fmt.coded_width,
                fmt.coded_height,
                stride
            ),
        });
    }
    frame_out.pts_us = pts_us;
    frame_out.color_matrix = fmt.color_matrix;
    frame_out.color_range = fmt.color_range;
    Ok(())
}

fn extract_audio_sample(
    sample: &ComPtr<IMFSample>,
    channels: u16,
    audio_out: &mut Vec<f32>,
) -> Result<(), MovieError> {
    let buf = sample_contiguous_buffer(sample)?;
    let mut ptr: *mut u8 = ptr::null_mut();
    let mut max_len: u32 = 0;
    let mut cur_len: u32 = 0;
    // SAFETY: Valid `IMFMediaBuffer` pointer.
    check_hr("IMFMediaBuffer::Lock(audio)", unsafe {
        let vtbl = (*buf.as_ptr()).vtbl;
        ((*vtbl).lock)(buf.as_ptr(), &mut ptr, &mut max_len, &mut cur_len)
    })?;
    struct UnlockBuf<'a>(&'a ComPtr<IMFMediaBuffer>);
    impl Drop for UnlockBuf<'_> {
        fn drop(&mut self) {
            // SAFETY: Paired with `Lock` above.
            unsafe {
                let vtbl = (*self.0.as_ptr()).vtbl;
                let _ = ((*vtbl).unlock)(self.0.as_ptr());
            }
        }
    }
    let _guard = UnlockBuf(&buf);
    if ptr.is_null() || cur_len == 0 {
        return Ok(());
    }
    // SAFETY: `ptr` is valid for `cur_len` bytes while locked.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, cur_len as usize) };
    mixdown_f32_le_to_stereo(bytes, channels, audio_out);
    Ok(())
}

fn sample_contiguous_buffer(
    sample: &ComPtr<IMFSample>,
) -> Result<ComPtr<IMFMediaBuffer>, MovieError> {
    let mut buf_ptr: *mut IMFMediaBuffer = ptr::null_mut();
    // SAFETY: Valid `IMFSample` pointer.
    check_hr("ConvertToContiguousBuffer", unsafe {
        let vtbl = (*sample.as_ptr()).vtbl;
        ((*vtbl).convert_to_contiguous_buffer)(sample.as_ptr(), &mut buf_ptr)
    })?;
    // SAFETY: `ConvertToContiguousBuffer` succeeded.
    unsafe { ComPtr::from_raw(buf_ptr) }.ok_or_else(|| mf_err("ConvertToContiguousBuffer", -1))
}

fn query_interface<T>(unknown: *mut c_void, iid: &Guid) -> Option<ComPtr<T>> {
    let mut out: *mut c_void = ptr::null_mut();
    // SAFETY: `unknown` points to a COM object whose first field is a vtable starting with `IUnknownVtbl`.
    let hr = unsafe {
        let vtbl = *(unknown as *const *const IUnknownVtbl);
        ((*vtbl).query_interface)(unknown, iid, &mut out)
    };
    if hr < 0 {
        return None;
    }
    // SAFETY: `QueryInterface` succeeded and returned an owning ref to `T`.
    unsafe { ComPtr::from_raw(out.cast::<T>()) }
}

fn attr_set_uint32(attrs: *mut IMFAttributes, key: &Guid, value: u32) -> Result<(), MovieError> {
    // SAFETY: Valid `IMFAttributes` pointer.
    check_hr("IMFAttributes::SetUINT32", unsafe {
        let vtbl = (*attrs).vtbl;
        ((*vtbl).set_uint32)(attrs, key, value)
    })
}

fn attr_set_guid(attrs: *mut IMFAttributes, key: &Guid, value: &Guid) -> Result<(), MovieError> {
    // SAFETY: Valid `IMFAttributes` pointer.
    check_hr("IMFAttributes::SetGUID", unsafe {
        let vtbl = (*attrs).vtbl;
        ((*vtbl).set_guid)(attrs, key, value)
    })
}

fn attr_get_uint32(attrs: *mut IMFAttributes, key: &Guid) -> Result<u32, MovieError> {
    let mut out = 0u32;
    // SAFETY: Valid `IMFAttributes` pointer.
    check_hr("IMFAttributes::GetUINT32", unsafe {
        let vtbl = (*attrs).vtbl;
        ((*vtbl).get_uint32)(attrs, key, &mut out)
    })?;
    Ok(out)
}

fn attr_get_uint64(attrs: *mut IMFAttributes, key: &Guid) -> Result<u64, MovieError> {
    let mut out = 0u64;
    // SAFETY: Valid `IMFAttributes` pointer.
    check_hr("IMFAttributes::GetUINT64", unsafe {
        let vtbl = (*attrs).vtbl;
        ((*vtbl).get_uint64)(attrs, key, &mut out)
    })?;
    Ok(out)
}

fn attr_get_guid(attrs: *mut IMFAttributes, key: &Guid) -> Result<Guid, MovieError> {
    let mut out = GUID_NULL;
    // SAFETY: Valid `IMFAttributes` pointer.
    check_hr("IMFAttributes::GetGUID", unsafe {
        let vtbl = (*attrs).vtbl;
        ((*vtbl).get_guid)(attrs, key, &mut out)
    })?;
    Ok(out)
}

fn check_hr(context: &'static str, hr: HResult) -> Result<(), MovieError> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(mf_err(context, hr))
    }
}

fn mf_err(context: &'static str, hr: HResult) -> MovieError {
    MovieError::Platform {
        context,
        detail: format!("HRESULT 0x{:08X}", hr as u32),
    }
}
