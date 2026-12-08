//! Tightly packed NV12 video frames, plane unpacking from hardware-decoder layouts (with
//! arbitrary stride, slice height, and crop rectangles), and reference BT.709 / BT.601
//! NV12-to-RGBA conversion.

/// YUV color matrix used to decode RGB from NV12.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorMatrix {
    /// ITU-R BT.709 (default for HD H.264, and what `sg0-movie-convert` writes).
    #[default]
    Bt709,
    /// ITU-R BT.601 (SD fallback).
    Bt601,
}

/// YUV nominal sample range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorRange {
    /// Limited ("video" / "TV") range: Y in 16..=235, Cb/Cr in 16..=240.
    #[default]
    Limited,
    /// Full ("PC") range: Y, Cb, Cr in 0..=255.
    Full,
}

/// Static properties of the decoded video stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoInfo {
    /// Visible picture width in pixels (even, e.g. 1920).
    pub width: u32,
    /// Visible picture height in pixels (even, e.g. 1080 or 2160 for `mp4-alpha`).
    pub height: u32,
    pub color_matrix: ColorMatrix,
    pub color_range: ColorRange,
    /// Whether the container carries an audio track.
    pub has_audio: bool,
    /// Decoded audio sample rate in Hz (0 when `has_audio` is false).
    pub audio_sample_rate: u32,
    /// Decoded audio channel count (0 when `has_audio` is false).
    pub audio_channels: u16,
}

/// One decoded video frame in tightly packed NV12 layout (1.5 bytes per pixel).
///
/// - [`Self::y`]: `width * height` bytes (`R8Unorm`, row pitch == `width`).
/// - [`Self::uv`]: `width * (height / 2)` bytes of interleaved `[U, V]` pairs (`Rg8Unorm`
///   of size `(width / 2) x (height / 2)`, row pitch == `width`).
///
/// Buffers are recycled across frames by [`crate::MoviePlayer`] so steady-state playback
/// performs zero per-frame heap allocations.
#[derive(Debug, Default)]
pub struct Nv12Frame {
    pub width: u32,
    pub height: u32,
    /// Media presentation timestamp inside the movie in microseconds (wraps to 0 on loop).
    pub pts_us: i64,
    /// Monotonic playback timestamp across loops in microseconds (internal A/V sync).
    pub(crate) timeline_pts_us: i64,
    pub color_matrix: ColorMatrix,
    pub color_range: ColorRange,
    /// Packed luma plane: `width * height` bytes.
    pub y: Vec<u8>,
    /// Packed interleaved chroma plane: `(width / 2) * 2 * (height / 2)` bytes.
    pub uv: Vec<u8>,
}

impl Nv12Frame {
    /// Media presentation time in seconds.
    pub fn pts_seconds(&self) -> f64 {
        (self.pts_us.max(0) as f64) / 1_000_000.0
    }

    /// Media presentation time in whole milliseconds.
    pub fn pts_ms(&self) -> u64 {
        u64::try_from(self.pts_us.max(0) / 1_000).unwrap_or(0)
    }

    /// Ensures `y` and `uv` hold exact tightly packed NV12 byte counts for `(width, height)`.
    /// Reuses existing capacity whenever dimensions do not grow.
    pub fn prepare(&mut self, width: u32, height: u32) {
        let w = width & !1;
        let h = height & !1;
        let y_len = (w as usize).saturating_mul(h as usize);
        let uv_len = (w as usize).saturating_mul((h / 2) as usize);
        self.width = w;
        self.height = h;
        // Allocated once on first frame (or resolution change); reused for every frame after.
        if self.y.len() != y_len {
            self.y.resize(y_len, 16);
        }
        if self.uv.len() != uv_len {
            self.uv.resize(uv_len, 128);
        }
    }
}

/// Describes a hardware decoder's 2D surface geometry before cropping and tight packing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceLayout {
    /// Row stride of the Y plane in bytes (`>= crop_left + crop_width`).
    pub y_stride: usize,
    /// Number of Y rows before the chroma plane starts (slice height / coded height).
    pub slice_height: usize,
    /// Row stride of the UV plane in bytes (NV12) or of each U/V plane in bytes (I420).
    pub uv_stride: usize,
    /// Crop left offset in pixels (rounded down to an even pixel for 4:2:0 chroma).
    pub crop_left: usize,
    /// Crop top offset in pixels (rounded down to an even pixel for 4:2:0 chroma).
    pub crop_top: usize,
    /// Visible width in pixels (even).
    pub crop_width: usize,
    /// Visible height in pixels (even).
    pub crop_height: usize,
}

/// Copies a strided, cropped NV12 surface (with separate Y and UV slices) into a tightly
/// packed [`Nv12Frame`]. Returns `false` if the source slices are too small for `layout`.
pub fn pack_nv12_planes(
    y_src: &[u8],
    uv_src: &[u8],
    layout: SurfaceLayout,
    dst: &mut Nv12Frame,
) -> bool {
    let crop_left = layout.crop_left & !1;
    let crop_top = layout.crop_top & !1;
    let width = layout.crop_width & !1;
    let height = layout.crop_height & !1;
    if width == 0 || height == 0 || layout.y_stride < crop_left + width {
        return false;
    }
    let uv_height = height / 2;
    let uv_top = crop_top / 2;
    if layout.uv_stride < crop_left + width {
        return false;
    }

    let y_needed = (crop_top + height - 1)
        .checked_mul(layout.y_stride)
        .and_then(|o| o.checked_add(crop_left + width));
    let uv_needed = (uv_top + uv_height - 1)
        .checked_mul(layout.uv_stride)
        .and_then(|o| o.checked_add(crop_left + width));
    match (y_needed, uv_needed) {
        (Some(yn), Some(uvn)) if yn <= y_src.len() && uvn <= uv_src.len() => {}
        _ => return false,
    }

    dst.prepare(width as u32, height as u32);

    if crop_left == 0 && layout.y_stride == width {
        let start = crop_top * width;
        dst.y.copy_from_slice(&y_src[start..start + width * height]);
    } else {
        for row in 0..height {
            let src_off = (crop_top + row) * layout.y_stride + crop_left;
            let dst_off = row * width;
            dst.y[dst_off..dst_off + width].copy_from_slice(&y_src[src_off..src_off + width]);
        }
    }

    if crop_left == 0 && layout.uv_stride == width {
        let start = uv_top * width;
        dst.uv
            .copy_from_slice(&uv_src[start..start + width * uv_height]);
    } else {
        for row in 0..uv_height {
            let src_off = (uv_top + row) * layout.uv_stride + crop_left;
            let dst_off = row * width;
            dst.uv[dst_off..dst_off + width].copy_from_slice(&uv_src[src_off..src_off + width]);
        }
    }

    true
}

/// Copies a contiguous NV12 buffer (`Y` followed at `y_stride * slice_height` by interleaved
/// `UV`) into a tightly packed [`Nv12Frame`].
///
/// If `slice_height` overruns `src.len()` (a quirk on some Android hardware decoders that
/// report an aligned `slice-height` larger than the actual output buffer), falls back to
/// `fallback_slice_height` (typically `crop_top + crop_height`) when that fits.
pub fn pack_nv12_contiguous(
    src: &[u8],
    layout: SurfaceLayout,
    fallback_slice_height: usize,
    dst: &mut Nv12Frame,
) -> bool {
    let mut slice_h = layout
        .slice_height
        .max(layout.crop_top + layout.crop_height);
    let mut uv_offset = match layout.y_stride.checked_mul(slice_h) {
        Some(off) => off,
        None => return false,
    };
    let uv_min = (layout.crop_top / 2 + layout.crop_height / 2)
        .saturating_sub(1)
        .saturating_mul(layout.uv_stride)
        .saturating_add((layout.crop_left & !1) + (layout.crop_width & !1));

    if uv_offset.saturating_add(uv_min) > src.len() {
        let fb = fallback_slice_height.max(layout.crop_top + layout.crop_height);
        if let Some(fb_off) = layout.y_stride.checked_mul(fb)
            && fb_off.saturating_add(uv_min) <= src.len()
        {
            slice_h = fb;
            uv_offset = fb_off;
        } else {
            return false;
        }
    }

    if uv_offset > src.len() {
        return false;
    }
    let adjusted = SurfaceLayout {
        slice_height: slice_h,
        ..layout
    };
    pack_nv12_planes(&src[..uv_offset], &src[uv_offset..], adjusted, dst)
}

/// Copies a contiguous planar I420 (YUV420P) buffer (`Y`, then `U`, then `V`) into a tightly
/// packed NV12 [`Nv12Frame`] (interleaving `U` and `V`).
pub fn pack_i420_to_nv12(
    src: &[u8],
    layout: SurfaceLayout,
    fallback_slice_height: usize,
    dst: &mut Nv12Frame,
) -> bool {
    let crop_left = layout.crop_left & !1;
    let crop_top = layout.crop_top & !1;
    let width = layout.crop_width & !1;
    let height = layout.crop_height & !1;
    if width == 0 || height == 0 || layout.y_stride < crop_left + width {
        return false;
    }
    let uv_w = width / 2;
    let uv_h = height / 2;
    let uv_left = crop_left / 2;
    let uv_top = crop_top / 2;
    let uv_stride = layout.uv_stride.max(uv_left + uv_w);

    let compute_offsets = |slice_h: usize| -> Option<(usize, usize, usize)> {
        let u_off = layout.y_stride.checked_mul(slice_h)?;
        let uv_slice_h = slice_h.div_ceil(2);
        let plane_bytes = uv_stride.checked_mul(uv_slice_h)?;
        let v_off = u_off.checked_add(plane_bytes)?;
        let total = v_off.checked_add(
            (uv_top + uv_h - 1)
                .checked_mul(uv_stride)?
                .checked_add(uv_left + uv_w)?,
        )?;
        Some((u_off, v_off, total))
    };

    let primary_slice_h = layout.slice_height.max(crop_top + height);
    let (u_off, v_off) = match compute_offsets(primary_slice_h) {
        Some((u, v, total)) if total <= src.len() => (u, v),
        _ => {
            let fb = fallback_slice_height.max(crop_top + height);
            match compute_offsets(fb) {
                Some((u, v, total)) if total <= src.len() => (u, v),
                _ => return false,
            }
        }
    };

    dst.prepare(width as u32, height as u32);

    // Copy Y with a single contiguous memcpy when unstrided (burst NEON reads on uncached DMA).
    if crop_left == 0 && layout.y_stride == width {
        let start = crop_top * width;
        dst.y.copy_from_slice(&src[start..start + width * height]);
    } else {
        for row in 0..height {
            let src_off = (crop_top + row) * layout.y_stride + crop_left;
            let dst_off = row * width;
            dst.y[dst_off..dst_off + width].copy_from_slice(&src[src_off..src_off + width]);
        }
    }

    // Hardware decoder output buffers on Android are frequently uncached / write-combining DMA
    // memory where alternating byte-by-byte reads from separate U and V planes stall the CPU.
    // Burst-copy each chroma row slice into small L1-resident stack buffers via `copy_from_slice`
    // (libc/NEON memcpy), then interleave purely inside L1 cache.
    const CHROMA_STAGE_LEN: usize = 2048;
    let mut u_stage = [0u8; CHROMA_STAGE_LEN];
    let mut v_stage = [0u8; CHROMA_STAGE_LEN];

    for row in 0..uv_h {
        let u_row = u_off + (uv_top + row) * uv_stride + uv_left;
        let v_row = v_off + (uv_top + row) * uv_stride + uv_left;
        let dst_row = row * width;
        let mut col = 0usize;
        while col < uv_w {
            let n = (uv_w - col).min(CHROMA_STAGE_LEN);
            let u_buf = &mut u_stage[..n];
            let v_buf = &mut v_stage[..n];
            u_buf.copy_from_slice(&src[u_row + col..u_row + col + n]);
            v_buf.copy_from_slice(&src[v_row + col..v_row + col + n]);
            let dst_pairs = &mut dst.uv[dst_row + col * 2..dst_row + (col + n) * 2];
            for ((pair, &u), &v) in dst_pairs.chunks_exact_mut(2).zip(&*u_buf).zip(&*v_buf) {
                pair[0] = u;
                pair[1] = v;
            }
            col += n;
        }
    }

    true
}

/// Converts a single YUV sample triplet to sRGB `(r, g, b)` bytes.
#[inline]
pub fn yuv_to_rgb(y_u8: u8, u_u8: u8, v_u8: u8, matrix: ColorMatrix, range: ColorRange) -> [u8; 3] {
    let (y, u, v) = match range {
        ColorRange::Limited => (
            (f32::from(y_u8) - 16.0) * (1.0 / 219.0),
            (f32::from(u_u8) - 128.0) * (1.0 / 224.0),
            (f32::from(v_u8) - 128.0) * (1.0 / 224.0),
        ),
        ColorRange::Full => (
            f32::from(y_u8) * (1.0 / 255.0),
            (f32::from(u_u8) - 128.0) * (1.0 / 255.0),
            (f32::from(v_u8) - 128.0) * (1.0 / 255.0),
        ),
    };
    let (r, g, b) = match matrix {
        ColorMatrix::Bt709 => (
            y + 1.5748 * v,
            y - 0.187_324 * u - 0.468_124 * v,
            y + 1.8556 * u,
        ),
        ColorMatrix::Bt601 => (
            y + 1.402 * v,
            y - 0.344_136 * u - 0.714_136 * v,
            y + 1.772 * u,
        ),
    };
    [to_u8(r), to_u8(g), to_u8(b)]
}

#[inline]
fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Converts an entire [`Nv12Frame`] to straight RGBA8 into `out` (reusing its capacity).
///
/// For `mp4-alpha` frames (where `height` is twice the display height), use
/// [`nv12_alpha_to_rgba`] to composite the bottom luma half into the alpha channel.
pub fn nv12_to_rgba(frame: &Nv12Frame, out: &mut Vec<u8>) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    out.resize(w * h * 4, 255);
    for row in 0..h {
        let y_row = row * w;
        let uv_row = (row / 2) * w;
        let dst_row = row * w * 4;
        for col in 0..w {
            let y = frame.y[y_row + col];
            let uv_idx = uv_row + (col & !1);
            let u = frame.uv[uv_idx];
            let v = frame.uv[uv_idx + 1];
            let [r, g, b] = yuv_to_rgb(y, u, v, frame.color_matrix, frame.color_range);
            let p = dst_row + col * 4;
            out[p] = r;
            out[p + 1] = g;
            out[p + 2] = b;
            out[p + 3] = 255;
        }
    }
}

/// Converts an alpha-stacked (`mp4-alpha`) [`Nv12Frame`] into straight RGBA8 of size
/// `width x (height / 2)`: RGB from the top half, alpha from the bottom half's luma (remapped
/// according to `frame.color_range`).
pub fn nv12_alpha_to_rgba(frame: &Nv12Frame, out: &mut Vec<u8>) {
    let w = frame.width as usize;
    let half_h = (frame.height as usize) / 2;
    out.resize(w * half_h * 4, 0);
    for row in 0..half_h {
        let y_row = row * w;
        let a_row = (half_h + row) * w;
        let uv_row = (row / 2) * w;
        let dst_row = row * w * 4;
        for col in 0..w {
            let y = frame.y[y_row + col];
            let uv_idx = uv_row + (col & !1);
            let u = frame.uv[uv_idx];
            let v = frame.uv[uv_idx + 1];
            let [r, g, b] = yuv_to_rgb(y, u, v, frame.color_matrix, frame.color_range);
            let a_y = frame.y[a_row + col];
            let alpha = match frame.color_range {
                ColorRange::Limited => to_u8((f32::from(a_y) - 16.0) * (1.0 / 219.0)),
                ColorRange::Full => a_y,
            };
            let p = dst_row + col * 4;
            out[p] = r;
            out[p + 1] = g;
            out[p + 2] = b;
            out[p + 3] = alpha;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_nv12_handles_stride_slice_height_and_crop() {
        // Simulated hardware decoder buffer: 8x6 surface, stride 12, slice_height 8,
        // visible crop (2, 2)..(6, 6) -> 4x4 tight NV12.
        let stride = 12usize;
        let slice_h = 8usize;
        let mut raw = vec![0u8; stride * slice_h + stride * (slice_h / 2)];
        // Fill Y plane with row * 10 + col.
        for r in 0..6 {
            for c in 0..8 {
                raw[r * stride + c] = (r * 10 + c) as u8;
            }
        }
        // Fill UV plane starting at stride * slice_h with distinct (U, V) pairs.
        let uv_base = stride * slice_h;
        for r in 0..3 {
            for c in 0..4 {
                raw[uv_base + r * stride + c * 2] = (100 + r * 10 + c) as u8;
                raw[uv_base + r * stride + c * 2 + 1] = (200 + r * 10 + c) as u8;
            }
        }

        let layout = SurfaceLayout {
            y_stride: stride,
            slice_height: slice_h,
            uv_stride: stride,
            crop_left: 2,
            crop_top: 2,
            crop_width: 4,
            crop_height: 4,
        };
        let mut frame = Nv12Frame::default();
        assert!(pack_nv12_contiguous(&raw, layout, 6, &mut frame));
        assert_eq!((frame.width, frame.height), (4, 4));
        assert_eq!(
            frame.y,
            [
                22, 23, 24, 25, // row 2
                32, 33, 34, 35, // row 3
                42, 43, 44, 45, // row 4
                52, 53, 54, 55, // row 5
            ]
        );
        // Chroma rows 1..3, cols 1..3 (U, V interleaved).
        assert_eq!(
            frame.uv,
            [
                111, 211, 112, 212, // uv row 1
                121, 221, 122, 222, // uv row 2
            ]
        );
    }

    #[test]
    fn pack_nv12_falls_back_when_slice_height_exceeds_buffer() {
        // Decoder claims slice_height=16 but buffer only has height=4 rows of Y + 2 rows of UV.
        let stride = 8usize;
        let actual_h = 4usize;
        let mut raw = vec![0u8; stride * actual_h + stride * (actual_h / 2)];
        raw[..stride * actual_h].fill(42);
        raw[stride * actual_h..].fill(99);

        let layout = SurfaceLayout {
            y_stride: stride,
            slice_height: 16,
            uv_stride: stride,
            crop_left: 0,
            crop_top: 0,
            crop_width: 4,
            crop_height: 4,
        };
        let mut frame = Nv12Frame::default();
        assert!(pack_nv12_contiguous(&raw, layout, actual_h, &mut frame));
        assert!(frame.y.iter().all(|&b| b == 42));
        assert!(frame.uv.iter().all(|&b| b == 99));
    }

    #[test]
    fn pack_i420_interleaves_uv_with_crop_and_stride() {
        // Planar I420: 8x4 coded, y_stride=8, slice_height=4, uv_stride=4, crop (2,0) 4x4.
        let y_stride = 8usize;
        let slice_h = 4usize;
        let uv_stride = 4usize;
        let mut raw = vec![0u8; y_stride * slice_h + 2 * uv_stride * (slice_h / 2)];
        for r in 0..4 {
            for c in 0..8 {
                raw[r * y_stride + c] = (r * 16 + c) as u8;
            }
        }
        let u_base = y_stride * slice_h;
        let v_base = u_base + uv_stride * (slice_h / 2);
        for r in 0..2 {
            for c in 0..4 {
                raw[u_base + r * uv_stride + c] = (50 + r * 4 + c) as u8;
                raw[v_base + r * uv_stride + c] = (150 + r * 4 + c) as u8;
            }
        }
        let layout = SurfaceLayout {
            y_stride,
            slice_height: slice_h,
            uv_stride,
            crop_left: 2,
            crop_top: 0,
            crop_width: 4,
            crop_height: 4,
        };
        let mut frame = Nv12Frame::default();
        assert!(pack_i420_to_nv12(&raw, layout, 4, &mut frame));
        assert_eq!((frame.width, frame.height), (4, 4));
        // Chroma cols 1 and 2 interleaved per row.
        assert_eq!(frame.uv, [51, 151, 52, 152, 55, 155, 56, 156]);
    }

    #[test]
    fn pack_i420_handles_wide_unstrided_frames_across_stage_chunks() {
        // Width > 2 * CHROMA_STAGE_LEN (4096) so the staged chroma interleaver exercises
        // multiple chunks per row as well as the contiguous Y fast path.
        let width = 4200usize;
        let height = 4usize;
        let uv_w = width / 2;
        let uv_h = height / 2;
        let mut raw = vec![0u8; width * height + 2 * uv_w * uv_h];
        for (i, b) in raw[..width * height].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let u_base = width * height;
        let v_base = u_base + uv_w * uv_h;
        for i in 0..uv_w * uv_h {
            raw[u_base + i] = ((i * 3) % 251) as u8;
            raw[v_base + i] = ((i * 7 + 1) % 251) as u8;
        }
        let layout = SurfaceLayout {
            y_stride: width,
            slice_height: height,
            uv_stride: uv_w,
            crop_left: 0,
            crop_top: 0,
            crop_width: width,
            crop_height: height,
        };
        let mut frame = Nv12Frame::default();
        assert!(pack_i420_to_nv12(&raw, layout, height, &mut frame));
        assert_eq!(frame.y, &raw[..width * height]);
        for i in 0..uv_w * uv_h {
            assert_eq!(frame.uv[i * 2], raw[u_base + i]);
            assert_eq!(frame.uv[i * 2 + 1], raw[v_base + i]);
        }
    }

    #[test]
    fn bt709_limited_range_reference_colors() {
        // Limited-range BT.709 black (16, 128, 128) -> (0, 0, 0).
        assert_eq!(
            yuv_to_rgb(16, 128, 128, ColorMatrix::Bt709, ColorRange::Limited),
            [0, 0, 0]
        );
        // Limited-range BT.709 white (235, 128, 128) -> (255, 255, 255).
        assert_eq!(
            yuv_to_rgb(235, 128, 128, ColorMatrix::Bt709, ColorRange::Limited),
            [255, 255, 255]
        );
        // Pure red in BT.709 limited: Y = 16 + 219*0.2126 = 63, U = 128 - 112*0.2126/0.9278 = 102, V = 240.
        let red = yuv_to_rgb(63, 102, 240, ColorMatrix::Bt709, ColorRange::Limited);
        assert!(red[0] >= 253 && red[1] <= 3 && red[2] <= 3, "got {red:?}");
    }

    #[test]
    fn alpha_stacked_remaps_limited_range_luma() {
        let mut frame = Nv12Frame {
            color_matrix: ColorMatrix::Bt709,
            color_range: ColorRange::Limited,
            ..Nv12Frame::default()
        };
        frame.prepare(2, 4);
        // Top 2x2: white; bottom 2x2: alpha 0 (Y=16) on top row, alpha 255 (Y=235) on bottom row.
        frame.y[0..4].fill(235);
        frame.y[4..6].fill(16);
        frame.y[6..8].fill(235);
        frame.uv.fill(128);

        let mut rgba = Vec::new();
        nv12_alpha_to_rgba(&frame, &mut rgba);
        assert_eq!(rgba.len(), 2 * 2 * 4);
        assert_eq!(&rgba[0..4], [255, 255, 255, 0]);
        assert_eq!(&rgba[8..12], [255, 255, 255, 255]);
    }
}
