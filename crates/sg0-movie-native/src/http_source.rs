//! Pure-Rust HTTP(S) Range streaming reader (`ureq` 3 + `rustls` + `webpki-roots`) with an
//! asynchronous read-ahead prefetch thread.
//!
//! Backs Android's `AMediaDataSource` (loaded via `dlsym` on API 28+) so `AMediaExtractor`
//! streams remote MP4 movies directly inside a pure-C `NativeActivity` without Java/JNI or
//! OpenSSL, and provides a temp-file download fallback for API 26-27.
//!
//! # Buffering Architecture
//! - Immutable 256 KiB prefix cache (`HEADER_CACHE_SIZE`) populated on `open()` for lock-free
//!   `+faststart` `ftyp`/`moov` probing and instant loop-back seeks to offset 0.
//! - Dedicated background prefetch thread (`sg0-movie-http`) keeping 3 to 4 MiB read ahead of
//!   the read cursor in reusable 1 MiB blocks (`BLOCK_SIZE`), plus 1 previous block in a 5-slot
//!   cache (`MAX_CACHED_BLOCKS`) so interleaved MP4 audio/video chunks crossing a 1 MiB boundary
//!   never thrash.
//! - Each 1 MiB block streams into its slot in 32 KiB increments so first bytes after startup or
//!   a seek arrive immediately without waiting for the full 1 MiB download, and mid-block retries
//!   resume seamlessly from the last received offset.

use std::io::Read as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::MovieError;

/// Initial header prefix cached in RAM on open (256 KiB): covers `ftyp` + `moov` on our
/// `+faststart` MP4s so container probing and loop-back seeks to 0 hit RAM immediately.
const HEADER_CACHE_SIZE: usize = 256 * 1024;

/// Size of each asynchronous Range read-ahead block (1 MiB).
const BLOCK_SIZE: usize = 1024 * 1024;

/// Number of 1 MiB blocks prefetched strictly ahead of the current cursor block (maintains
/// 3 to 4 MiB of buffered data ahead of `AMediaExtractor`'s read position).
const PREFETCH_AHEAD_BLOCKS: usize = 3;

/// Total reusable 1 MiB block slots held in RAM (1 previous block for MP4 A/V interleaving +
/// current block + `PREFETCH_AHEAD_BLOCKS` ahead = 5 MiB maximum).
const MAX_CACHED_BLOCKS: usize = PREFETCH_AHEAD_BLOCKS + 2;

/// Chunk size used when streaming HTTP bodies into cache slots so `read_at` receives first
/// bytes promptly and seek/close cancellations take effect immediately.
const READ_CHUNK_SIZE: usize = 32 * 1024;

/// Backoff delays (ms) after each failed Range fetch attempt (3 attempts total: 100 ms, 300 ms,
/// then give up).
const RANGE_RETRY_BACKOFFS_MS: [Option<u64>; 3] = [Some(100), Some(300), None];

/// Brief cooldown (ms) before retrying a failed speculative background prefetch block.
const SPECULATIVE_RETRY_COOLDOWN_MS: u64 = 200;

/// Builds a `ureq::Agent` using `rustls` (`ring` + `webpki-roots`, no OpenSSL or JNI).
pub(crate) fn build_agent() -> ureq::Agent {
    #[allow(
        deprecated,
        reason = "ring avoids aws-lc-sys's CMake/NASM build requirements on Windows and Android"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::WebPki)
        .build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(15)))
        .build();
    ureq::Agent::new_with_config(config)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockStatus {
    /// Currently streaming from the background prefetch thread.
    Fetching,
    /// Full block downloaded (`data.len() == expected_len`, or server EOF reached).
    Complete,
    /// Foreground block failed after all retries; reported once to the waiting reader and evicted.
    Failed,
}

struct BlockSlot {
    block_idx: u64,
    start: u64,
    status: BlockStatus,
    /// Reusable buffer (capacity up to `BLOCK_SIZE`); bytes `[0..data.len())` are immutable once
    /// appended so readers can copy from an in-flight block safely.
    data: Vec<u8>,
    error: Option<String>,
    last_touch: u64,
}

struct CacheState {
    /// Up to `MAX_CACHED_BLOCKS` active or cached blocks.
    slots: Vec<BlockSlot>,
    /// Evicted block buffers recycled in place so steady-state streaming never reallocates.
    free_bufs: Vec<Vec<u8>>,
    /// Block index currently requested by `read_at` (`None` while reads stay inside `header`).
    cursor_block: Option<u64>,
    touch_seq: u64,
    prefetch_exited: bool,
}

struct PrefetchShared {
    agent: ureq::Agent,
    url: String,
    header_len: u64,
    total_size: u64,
    state: Mutex<CacheState>,
    cv: Condvar,
    closed: Arc<AtomicBool>,
    /// Bumped whenever `read_at` misses the cache while a different block is in flight so the
    /// prefetch thread aborts the stale download on its next chunk or retry wait.
    seek_gen: AtomicU64,
}

impl PrefetchShared {
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    fn is_aborted(&self, expected_gen: u64) -> bool {
        self.is_closed() || self.seek_gen.load(Ordering::Acquire) != expected_gen
    }
}

/// Thread-safe random-access HTTP(S) Range reader with a cached `+faststart` header prefix
/// and an asynchronous 3-4 MiB read-ahead prefetch thread.
pub struct HttpRangeReader {
    total_size: u64,
    /// Cached bytes `[0..header.len())`, immutable after `open` (lock-free reads).
    header: Vec<u8>,
    shared: Arc<PrefetchShared>,
    prefetch_thread: Option<JoinHandle<()>>,
}

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<HttpRangeReader>();
};

impl HttpRangeReader {
    /// Probes `url` with a single initial `Range: bytes=0-262143` request to learn the total
    /// size, cache the `+faststart` MP4 header prefix in RAM, and start the background
    /// read-ahead prefetch thread when the file extends past the header cache.
    ///
    /// # Errors
    /// Returns [`MovieError::Platform`] if the request fails, the server returns an HTTP error,
    /// or the server does not support HTTP byte ranges on a file larger than the initial buffer.
    pub fn open(url: impl Into<String>, cancel: Arc<AtomicBool>) -> Result<Self, MovieError> {
        let url = url.into();
        if url.is_empty() || url.contains('\0') {
            return Err(MovieError::InvalidSource("empty or invalid URL".into()));
        }
        if cancel.load(Ordering::Acquire) {
            return Err(MovieError::Platform {
                context: "HttpRangeReader::open",
                detail: "cancelled".into(),
            });
        }

        let agent = build_agent();
        let range_end = (HEADER_CACHE_SIZE - 1) as u64;
        let resp = agent
            .get(&url)
            .header("Range", format!("bytes=0-{range_end}"))
            // MP4 is already compressed; disable gzip negotiation so byte offsets match raw file.
            .header("Accept-Encoding", "identity")
            .call()
            .map_err(|e| http_err("HttpRangeReader::open", e))?;

        let status = resp.status().as_u16();
        let (total_size, header) = match status {
            206 => {
                let cr = resp
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| MovieError::Platform {
                        context: "HttpRangeReader::open",
                        detail: "206 response missing Content-Range header".into(),
                    })?;
                let total = parse_content_range_total(cr).ok_or_else(|| MovieError::Platform {
                    context: "HttpRangeReader::open",
                    detail: format!("unparseable Content-Range header: {cr:?}"),
                })?;
                let expect = (total as usize).min(HEADER_CACHE_SIZE);
                // Allocated once for the lifetime of the reader to cache the `+faststart` header.
                let mut header = Vec::with_capacity(expect);
                read_body_into(resp.into_body(), &mut header, expect, &cancel)?;
                (total, header)
            }
            200 => {
                let content_len = resp
                    .headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok());
                if let Some(len) = content_len
                    && len <= HEADER_CACHE_SIZE as u64
                {
                    // Entire file fits inside the header cache; allocated once.
                    let mut header = Vec::with_capacity(len as usize);
                    read_body_into(resp.into_body(), &mut header, len as usize, &cancel)?;
                    (header.len() as u64, header)
                } else {
                    return Err(MovieError::Platform {
                        context: "HttpRangeReader::open",
                        detail: "server returned 200 OK instead of 206 Partial Content (Range unsupported)".into(),
                    });
                }
            }
            other => {
                return Err(MovieError::Platform {
                    context: "HttpRangeReader::open",
                    detail: format!("HTTP {other} for {url}"),
                });
            }
        };

        let header_len = header.len() as u64;
        let needs_prefetch = header_len < total_size;

        // Shared between the caller (`read_at` / `close`) and the background prefetch thread.
        let shared = Arc::new(PrefetchShared {
            agent,
            url,
            header_len,
            total_size,
            state: Mutex::new(CacheState {
                slots: Vec::with_capacity(MAX_CACHED_BLOCKS),
                free_bufs: Vec::with_capacity(MAX_CACHED_BLOCKS),
                cursor_block: None,
                touch_seq: 0,
                prefetch_exited: !needs_prefetch,
            }),
            cv: Condvar::new(),
            closed: cancel,
            seek_gen: AtomicU64::new(0),
        });

        let prefetch_thread = if needs_prefetch {
            let bg = Arc::clone(&shared);
            let handle = thread::Builder::new()
                .name("sg0-movie-http".into())
                .spawn(move || prefetch_loop(bg))
                .map_err(MovieError::Thread)?;
            Some(handle)
        } else {
            None
        };

        tracing::debug!(
            total_size,
            cached_header = header.len(),
            async_prefetch = needs_prefetch,
            "HttpRangeReader opened"
        );

        Ok(Self {
            total_size,
            header,
            shared,
            prefetch_thread,
        })
    }

    /// Total length of the remote file in bytes.
    pub fn total_size(&self) -> u64 {
        self.total_size
    }

    /// Marks the reader closed and wakes the background prefetch thread so any active or future
    /// `read_at` aborts promptly.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Release);
        self.shared.cv.notify_all();
    }

    /// Returns true once [`Self::close`] has been called or the shared cancel flag was set.
    pub fn is_closed(&self) -> bool {
        self.shared.is_closed()
    }

    /// Reads up to `dst.len()` bytes starting at `offset`, filling `dst` completely unless EOF
    /// is reached (in which case all remaining bytes up to `total_size` are returned).
    ///
    /// Returns `Ok(0)` when `dst` is empty or `offset >= total_size`.
    ///
    /// # Errors
    /// Returns [`MovieError::Platform`] if closed/cancelled or an HTTP Range request fails.
    pub fn read_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize, MovieError> {
        if self.is_closed() {
            return Err(MovieError::Platform {
                context: "HttpRangeReader::read_at",
                detail: "reader closed".into(),
            });
        }
        if dst.is_empty() || offset >= self.total_size {
            return Ok(0);
        }

        let target = dst.len().min((self.total_size - offset) as usize);
        let mut written = 0usize;

        // Fast path 1: serve any prefix within the immutable `+faststart` header cache lock-free.
        let header_len = self.header.len() as u64;
        if offset < header_len {
            let start = offset as usize;
            let n = target.min(self.header.len() - start);
            dst[..n].copy_from_slice(&self.header[start..start + n]);
            written += n;
            if written == target {
                return Ok(written);
            }
        }

        // Fast path 2 + async read-ahead cache lookup under the state mutex.
        let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
        while written < target {
            if self.is_closed() {
                return Err(MovieError::Platform {
                    context: "HttpRangeReader::read_at",
                    detail: "reader closed".into(),
                });
            }

            let cur_off = offset + written as u64;
            let rem = target - written;
            let block_idx = cur_off / BLOCK_SIZE as u64;

            if state.cursor_block != Some(block_idx) {
                state.cursor_block = Some(block_idx);
                self.shared.cv.notify_all();
            }

            if let Some(pos) = state.slots.iter().position(|s| s.block_idx == block_idx) {
                state.touch_seq = state.touch_seq.wrapping_add(1);
                let touch = state.touch_seq;
                let slot = &mut state.slots[pos];
                slot.last_touch = touch;

                let avail_end = slot.start.saturating_add(slot.data.len() as u64);
                if cur_off < avail_end {
                    let rel = (cur_off - slot.start) as usize;
                    let n = rem.min(slot.data.len() - rel);
                    dst[written..written + n].copy_from_slice(&slot.data[rel..rel + n]);
                    written += n;
                    continue;
                }

                match slot.status {
                    BlockStatus::Complete => {
                        // Server returned a shorter body than `expected_len` (premature EOF).
                        break;
                    }
                    BlockStatus::Failed => {
                        let mut removed = state.slots.swap_remove(pos);
                        let detail = removed
                            .error
                            .take()
                            .unwrap_or_else(|| "range fetch failed".into());
                        recycle_buf(&mut state.free_bufs, removed.data);
                        return Err(MovieError::Platform {
                            context: "HttpRangeReader::read_at",
                            detail,
                        });
                    }
                    BlockStatus::Fetching => {
                        state = self
                            .shared
                            .cv
                            .wait(state)
                            .unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                }
            }

            // Cache miss: abort any in-flight download of a different block so seeks switch
            // immediately, then wait for the background prefetch thread to stream `block_idx`.
            if state.prefetch_exited {
                return Err(MovieError::Platform {
                    context: "HttpRangeReader::read_at",
                    detail: "prefetch thread stopped".into(),
                });
            }
            if state
                .slots
                .iter()
                .any(|s| s.status == BlockStatus::Fetching)
            {
                self.shared.seek_gen.fetch_add(1, Ordering::Release);
            }
            self.shared.cv.notify_all();
            state = self
                .shared
                .cv
                .wait(state)
                .unwrap_or_else(|e| e.into_inner());
        }

        Ok(written)
    }
}

impl Drop for HttpRangeReader {
    fn drop(&mut self) {
        self.close();
        if let Some(handle) = self.prefetch_thread.take() {
            let _ = handle.join();
        }
    }
}

/// Maps `block_idx` to its `[start, start + len)` byte range after `header_len`, clamped to
/// `total_size`. Returns `None` once past EOF.
fn block_range(block_idx: u64, header_len: u64, total_size: u64) -> Option<(u64, usize)> {
    let raw_start = block_idx.checked_mul(BLOCK_SIZE as u64)?;
    let start = raw_start.max(header_len);
    let end = raw_start.saturating_add(BLOCK_SIZE as u64).min(total_size);
    if start >= end {
        return None;
    }
    usize::try_from(end - start).ok().map(|len| (start, len))
}

fn recycle_buf(free_bufs: &mut Vec<Vec<u8>>, mut buf: Vec<u8>) {
    buf.clear();
    if free_bufs.len() < MAX_CACHED_BLOCKS {
        free_bufs.push(buf);
    }
}

fn take_or_alloc_buf(free_bufs: &mut Vec<Vec<u8>>, expected_len: usize) -> Vec<u8> {
    if let Some(mut buf) = free_bufs.pop() {
        buf.clear();
        return buf;
    }
    // Allocated at most `MAX_CACHED_BLOCKS` times for the lifetime of the reader, then recycled.
    Vec::with_capacity(expected_len.min(BLOCK_SIZE))
}

/// Evicts the least-useful non-fetching cached block when all `MAX_CACHED_BLOCKS` slots are full.
fn evict_one_slot(state: &mut CacheState, cursor: u64) {
    let keep_lo = cursor.saturating_sub(1);
    let keep_hi = cursor.saturating_add(PREFETCH_AHEAD_BLOCKS as u64);

    // Prefer evicting a block outside `[cursor - 1 ..= cursor + PREFETCH_AHEAD_BLOCKS]`, breaking
    // ties by oldest `last_touch`.
    let victim = state
        .slots
        .iter()
        .enumerate()
        .filter(|(_, s)| s.status != BlockStatus::Fetching)
        .min_by_key(|(_, s)| {
            let in_window = s.block_idx >= keep_lo && s.block_idx <= keep_hi;
            (in_window, s.last_touch)
        })
        .map(|(i, _)| i);

    if let Some(idx) = victim {
        let removed = state.slots.swap_remove(idx);
        recycle_buf(&mut state.free_bufs, removed.data);
    }
}

/// Ensures `prefetch_exited` is always set and waiters are woken if `prefetch_loop` returns or
/// unwinds.
struct PrefetchExitGuard<'a>(&'a PrefetchShared);

impl Drop for PrefetchExitGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.prefetch_exited = true;
        self.0.cv.notify_all();
    }
}

fn prefetch_loop(shared: Arc<PrefetchShared>) {
    let _exit_guard = PrefetchExitGuard(&shared);

    loop {
        let (block_idx, start, expected_len, fetch_gen) = {
            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if shared.is_closed() {
                    return;
                }
                let next = state.cursor_block.and_then(|cursor| {
                    (0..=PREFETCH_AHEAD_BLOCKS as u64).find_map(|delta| {
                        let b = cursor.checked_add(delta)?;
                        let (s, len) = block_range(b, shared.header_len, shared.total_size)?;
                        if state.slots.iter().any(|slot| slot.block_idx == b) {
                            None
                        } else {
                            Some((b, s, len, cursor))
                        }
                    })
                });
                if let Some((b, s, len, cursor)) = next {
                    if state.slots.len() >= MAX_CACHED_BLOCKS {
                        evict_one_slot(&mut state, cursor);
                    }
                    let buf = take_or_alloc_buf(&mut state.free_bufs, len);
                    state.touch_seq = state.touch_seq.wrapping_add(1);
                    let touch = state.touch_seq;
                    state.slots.push(BlockSlot {
                        block_idx: b,
                        start: s,
                        status: BlockStatus::Fetching,
                        data: buf,
                        error: None,
                        last_touch: touch,
                    });
                    let fetch_gen = shared.seek_gen.load(Ordering::Acquire);
                    break (b, s, len, fetch_gen);
                }
                state = shared.cv.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };

        fetch_block_streaming(&shared, block_idx, start, expected_len, fetch_gen);
    }
}

fn remove_slot_by_block(shared: &PrefetchShared, block_idx: u64) {
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = state.slots.iter().position(|s| s.block_idx == block_idx) {
        let removed = state.slots.swap_remove(pos);
        recycle_buf(&mut state.free_bufs, removed.data);
    }
    shared.cv.notify_all();
}

/// Streams `[start .. start + expected_len)` into `block_idx`'s cache slot in 32 KiB chunks,
/// retrying up to 3 times on transient mobile network failures and resuming mid-block from
/// `start + received` if a connection drops partway through.
fn fetch_block_streaming(
    shared: &PrefetchShared,
    block_idx: u64,
    start: u64,
    expected_len: usize,
    fetch_gen: u64,
) {
    let mut received = 0usize;
    let mut tmp = [0u8; READ_CHUNK_SIZE];
    let mut last_err: Option<MovieError> = None;

    for (attempt, backoff_ms) in RANGE_RETRY_BACKOFFS_MS.into_iter().enumerate() {
        if shared.is_aborted(fetch_gen) {
            remove_slot_by_block(shared, block_idx);
            return;
        }
        if received >= expected_len {
            break;
        }

        let req_start = start + received as u64;
        let req_end = start + (expected_len as u64).saturating_sub(1);
        let range_hdr = format!("bytes={req_start}-{req_end}");
        let can_retry = backoff_ms.is_some() && !shared.is_aborted(fetch_gen);

        let attempt_err = match shared
            .agent
            .get(&shared.url)
            .header("Range", &range_hdr)
            .header("Accept-Encoding", "identity")
            .call()
        {
            Ok(resp) => {
                let status = resp.status().as_u16();
                if status == 206 || (status == 200 && req_start == 0) {
                    let mut reader = resp.into_body().into_reader();
                    let mut body_err = None;
                    while received < expected_len {
                        if shared.is_aborted(fetch_gen) {
                            remove_slot_by_block(shared, block_idx);
                            return;
                        }
                        let want = (expected_len - received).min(tmp.len());
                        match reader.read(&mut tmp[..want]) {
                            Ok(0) => break,
                            Ok(n) => {
                                let mut state =
                                    shared.state.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(slot) =
                                    state.slots.iter_mut().find(|s| s.block_idx == block_idx)
                                {
                                    slot.data.extend_from_slice(&tmp[..n]);
                                    received = slot.data.len();
                                } else {
                                    // Slot was somehow removed; abort cleanly.
                                    return;
                                }
                                shared.cv.notify_all();
                            }
                            Err(e) => {
                                body_err = Some(MovieError::Platform {
                                    context: "HttpRangeReader::read_body",
                                    detail: e.to_string(),
                                });
                                break;
                            }
                        }
                    }
                    match body_err {
                        None => {
                            let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
                            if let Some(slot) =
                                state.slots.iter_mut().find(|s| s.block_idx == block_idx)
                            {
                                slot.status = BlockStatus::Complete;
                            }
                            shared.cv.notify_all();
                            return;
                        }
                        Some(err) => err,
                    }
                } else if matches!(status, 502..=504) && can_retry {
                    MovieError::Platform {
                        context: "HttpRangeReader::fetch_range",
                        detail: format!("transient HTTP {status} for Range {range_hdr}"),
                    }
                } else {
                    last_err = Some(MovieError::Platform {
                        context: "HttpRangeReader::fetch_range",
                        detail: format!("unexpected HTTP {status} for Range {range_hdr}"),
                    });
                    break;
                }
            }
            Err(e) => http_err("HttpRangeReader::fetch_range", e),
        };

        last_err = Some(attempt_err);
        let Some(backoff_ms) = backoff_ms else {
            break;
        };
        if shared.is_aborted(fetch_gen) {
            remove_slot_by_block(shared, block_idx);
            return;
        }
        if let Some(err) = &last_err {
            tracing::debug!(
                %err,
                attempt = attempt + 1,
                backoff_ms,
                range = %range_hdr,
                "retrying HTTP Range fetch"
            );
        }
        if !wait_cancellable(shared, Duration::from_millis(backoff_ms), fetch_gen, None) {
            remove_slot_by_block(shared, block_idx);
            return;
        }
    }

    // All retries failed or non-retryable error occurred.
    let err_msg = last_err.map_or_else(
        || format!("failed Range for block {block_idx}"),
        |e| e.to_string(),
    );
    let speculative_cursor = {
        let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if shared.is_aborted(fetch_gen) {
            if let Some(pos) = state.slots.iter().position(|s| s.block_idx == block_idx) {
                let removed = state.slots.swap_remove(pos);
                recycle_buf(&mut state.free_bufs, removed.data);
            }
            shared.cv.notify_all();
            return;
        }
        if state.cursor_block == Some(block_idx) {
            if let Some(slot) = state.slots.iter_mut().find(|s| s.block_idx == block_idx) {
                slot.status = BlockStatus::Failed;
                slot.error = Some(err_msg);
            }
            shared.cv.notify_all();
            None
        } else {
            // Do not poison a future read for a speculative prefetch failure: evict the slot and
            // pause briefly before retrying if the cursor stays in the same window.
            tracing::debug!(
                error = %err_msg,
                block_idx,
                "speculative HTTP prefetch failed; deferring retry"
            );
            if let Some(pos) = state.slots.iter().position(|s| s.block_idx == block_idx) {
                let removed = state.slots.swap_remove(pos);
                recycle_buf(&mut state.free_bufs, removed.data);
            }
            shared.cv.notify_all();
            state.cursor_block
        }
    };

    if let Some(cursor) = speculative_cursor {
        let _ = wait_cancellable(
            shared,
            Duration::from_millis(SPECULATIVE_RETRY_COOLDOWN_MS),
            fetch_gen,
            Some(cursor),
        );
    }
}

/// Waits up to `duration` on `shared.cv`, returning immediately (`false`) if the reader closes,
/// `seek_gen` changes, or `watch_cursor` changes.
fn wait_cancellable(
    shared: &PrefetchShared,
    duration: Duration,
    expected_gen: u64,
    watch_cursor: Option<u64>,
) -> bool {
    let deadline = Instant::now() + duration;
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if shared.is_aborted(expected_gen) {
            return false;
        }
        if let Some(orig) = watch_cursor
            && state.cursor_block != Some(orig)
        {
            return false;
        }
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            return true;
        };
        if rem.is_zero() {
            return true;
        }
        let (next_state, timeout) = shared
            .cv
            .wait_timeout(state, rem)
            .unwrap_or_else(|e| e.into_inner());
        state = next_state;
        if timeout.timed_out() {
            return !shared.is_aborted(expected_gen);
        }
    }
}

/// Streams a remote URL into a temporary file on disk (fallback for Android API 26-27 where
/// `AMediaDataSource` is not present in `libmediandk.so`, or servers without Range support).
#[cfg_attr(
    not(target_os = "android"),
    allow(dead_code, reason = "used on Android API 26-27 fallback")
)]
pub(crate) fn download_to_temp_file(
    url: &str,
    cancel: &AtomicBool,
) -> Result<(std::fs::File, u64), MovieError> {
    use std::io::{Seek as _, SeekFrom, Write as _};

    let agent = build_agent();
    let resp = agent
        .get(url)
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|e| http_err("download_to_temp_file", e))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(MovieError::Platform {
            context: "download_to_temp_file",
            detail: format!("HTTP {status} for {url}"),
        });
    }

    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!("sg0-movie-{pid}-{nanos}.mp4"));
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    // On Unix/Android, unlink immediately while keeping the open fd so the file never leaks.
    #[cfg(unix)]
    let _ = std::fs::remove_file(&path);

    let mut reader = resp.into_body().into_reader();
    let mut chunk = [0u8; READ_CHUNK_SIZE];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Acquire) {
            #[cfg(not(unix))]
            {
                drop(file);
                let _ = std::fs::remove_file(&path);
            }
            return Err(MovieError::Platform {
                context: "download_to_temp_file",
                detail: "cancelled".into(),
            });
        }
        let n = reader.read(&mut chunk).map_err(MovieError::Io)?;
        if n == 0 {
            break;
        }
        file.write_all(&chunk[..n])?;
        total += n as u64;
    }
    file.flush()?;
    file.seek(SeekFrom::Start(0))?;
    Ok((file, total))
}

fn read_body_into(
    body: ureq::Body,
    out: &mut Vec<u8>,
    max_bytes: usize,
    cancel: &AtomicBool,
) -> Result<(), MovieError> {
    let mut reader = body.into_reader();
    let mut tmp = [0u8; READ_CHUNK_SIZE];
    while out.len() < max_bytes {
        if cancel.load(Ordering::Acquire) {
            return Err(MovieError::Platform {
                context: "HttpRangeReader::read_body",
                detail: "cancelled".into(),
            });
        }
        let want = (max_bytes - out.len()).min(tmp.len());
        let n = reader
            .read(&mut tmp[..want])
            .map_err(|e| MovieError::Platform {
                context: "HttpRangeReader::read_body",
                detail: e.to_string(),
            })?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&tmp[..n]);
    }
    Ok(())
}

/// Parses the total byte length from an HTTP `Content-Range` header such as
/// `bytes 0-262143/63965011`.
pub(crate) fn parse_content_range_total(header: &str) -> Option<u64> {
    let (_, total) = header.trim().rsplit_once('/')?;
    let total = total.trim();
    if total == "*" {
        return None;
    }
    total.parse::<u64>().ok()
}

fn http_err(context: &'static str, err: ureq::Error) -> MovieError {
    MovieError::Platform {
        context,
        detail: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// Deterministic test server serving a synthetic in-memory payload over HTTP/1.1 Range
    /// requests with keep-alive, optional per-chunk delay for testing seek/cancel abort, and
    /// request counting.
    struct MockRangeServer {
        url: String,
        reqs: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl MockRangeServer {
        fn start(payload: Arc<Vec<u8>>, delay_after_offset: Option<(usize, Duration)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let reqs = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let bg_reqs = Arc::clone(&reqs);
            let bg_stop = Arc::clone(&stop);

            let handle = thread::spawn(move || {
                while !bg_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let p = Arc::clone(&payload);
                            let r = Arc::clone(&bg_reqs);
                            let s = Arc::clone(&bg_stop);
                            thread::spawn(move || {
                                serve_mock_conn(stream, &p, &r, &s, delay_after_offset);
                            });
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });

            Self {
                url: format!("http://{addr}/movie.mp4"),
                reqs,
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for MockRangeServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    fn serve_mock_conn(
        mut stream: std::net::TcpStream,
        payload: &[u8],
        reqs: &AtomicUsize,
        stop: &AtomicBool,
        delay_after_offset: Option<(usize, Duration)>,
    ) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

        loop {
            if stop.load(Ordering::Acquire) {
                return;
            }
            let mut reader = BufReader::new(&stream);
            let mut req_line = String::new();
            match reader.read_line(&mut req_line) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let mut range = (0usize, payload.len().saturating_sub(1));
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
                if line.trim().is_empty() {
                    break;
                }
                if let Some((k, v)) = line.trim().split_once(':')
                    && k.eq_ignore_ascii_case("range")
                    && let Some(spec) = v.trim().strip_prefix("bytes=")
                    && let Some((s, e)) = spec.split_once('-')
                {
                    let s = s.parse::<usize>().unwrap_or(0);
                    let e = e
                        .parse::<usize>()
                        .unwrap_or(payload.len().saturating_sub(1))
                        .min(payload.len().saturating_sub(1));
                    range = (s, e);
                }
            }
            drop(reader);

            reqs.fetch_add(1, Ordering::SeqCst);
            let slice = &payload[range.0..=range.1];
            let hdr = format!(
                "HTTP/1.1 206 Partial Content\r\n\
                 Content-Range: bytes {}-{}/{}\r\n\
                 Content-Length: {}\r\n\
                 Connection: keep-alive\r\n\r\n",
                range.0,
                range.1,
                payload.len(),
                slice.len()
            );
            if stream.write_all(hdr.as_bytes()).is_err() {
                return;
            }
            let throttle = delay_after_offset.and_then(|(min_off, d)| {
                (range.0 >= min_off && range.0 < min_off + BLOCK_SIZE).then_some(d)
            });
            for chunk in slice.chunks(READ_CHUNK_SIZE) {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                if stream.write_all(chunk).is_err() {
                    return;
                }
                if let Some(d) = throttle {
                    thread::sleep(d);
                }
            }
        }
    }

    #[test]
    fn parses_content_range_totals() {
        assert_eq!(
            parse_content_range_total("bytes 0-262143/63965011"),
            Some(63_965_011)
        );
        assert_eq!(parse_content_range_total("bytes 0-0/1"), Some(1));
        assert_eq!(parse_content_range_total("bytes 0-10/*"), None);
        assert_eq!(parse_content_range_total("invalid"), None);
    }

    #[test]
    fn wait_cancellable_aborts_immediately_when_cancelled() {
        let cancel = Arc::new(AtomicBool::new(true));
        let shared = PrefetchShared {
            agent: build_agent(),
            url: String::new(),
            header_len: 0,
            total_size: 0,
            state: Mutex::new(CacheState {
                slots: Vec::new(),
                free_bufs: Vec::new(),
                cursor_block: None,
                touch_seq: 0,
                prefetch_exited: true,
            }),
            cv: Condvar::new(),
            closed: cancel,
            seek_gen: AtomicU64::new(0),
        };
        let start = Instant::now();
        assert!(!wait_cancellable(
            &shared,
            Duration::from_millis(300),
            0,
            None
        ));
        assert!(start.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn retries_transient_range_failures_up_to_three_attempts() {
        let total = HEADER_CACHE_SIZE + 4096;
        let payload: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let req_count = Arc::new(AtomicUsize::new(0));
        let bg_reqs = Arc::clone(&req_count);
        let bg_payload = payload.clone();

        let server = thread::spawn(move || {
            // Serve 4 requests:
            // #1: open() initial header range -> 206 OK
            // #2: fetch_range attempt 1 -> drop connection immediately
            // #3: fetch_range attempt 2 -> 503 Service Unavailable
            // #4: fetch_range attempt 3 -> 206 OK
            for _ in 0..4 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut range = (0usize, bg_payload.len() - 1);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.trim().split_once(':')
                        && k.eq_ignore_ascii_case("range")
                        && let Some(spec) = v.trim().strip_prefix("bytes=")
                        && let Some((s, e)) = spec.split_once('-')
                    {
                        let s = s.parse::<usize>().unwrap_or(0);
                        let e = e
                            .parse::<usize>()
                            .unwrap_or(bg_payload.len() - 1)
                            .min(bg_payload.len() - 1);
                        range = (s, e);
                    }
                }
                drop(reader);
                let n = bg_reqs.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 2 {
                    // Simulate abrupt connection reset on attempt 1.
                    drop(stream);
                    continue;
                }
                if n == 3 {
                    // Simulate transient 503 on attempt 2.
                    let _ = stream.write_all(
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                let slice = &bg_payload[range.0..=range.1];
                let hdr = format!(
                    "HTTP/1.1 206 Partial Content\r\n\
                     Content-Range: bytes {}-{}/{}\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n",
                    range.0,
                    range.1,
                    bg_payload.len(),
                    slice.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(slice);
            }
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let reader = HttpRangeReader::open(format!("http://{addr}/test.mp4"), cancel).unwrap();
        let mut buf = vec![0u8; 1024];
        let off = HEADER_CACHE_SIZE as u64;
        let got = reader.read_at(off, &mut buf).unwrap();
        assert_eq!(got, 1024);
        assert_eq!(buf, payload[HEADER_CACHE_SIZE..HEADER_CACHE_SIZE + 1024]);
        assert_eq!(req_count.load(Ordering::SeqCst), 4);
        drop(reader);
        server.join().unwrap();
    }

    #[test]
    fn async_prefetch_reads_ahead_and_serves_sequential_reads_from_cache() {
        // 6 MiB synthetic payload so header (256 KiB) + 4 blocks (blocks 0..=3) can prefetch ahead.
        let total = 6 * BLOCK_SIZE;
        let payload = Arc::new(
            (0..total)
                .map(|i| ((i * 31) ^ (i >> 8)) as u8)
                .collect::<Vec<_>>(),
        );
        let server = MockRangeServer::start(Arc::clone(&payload), None);

        let cancel = Arc::new(AtomicBool::new(false));
        let reader = HttpRangeReader::open(server.url.clone(), cancel).unwrap();
        assert_eq!(server.reqs.load(Ordering::SeqCst), 1);

        // Trigger read at start of block 0 (256 KiB); background prefetcher should automatically
        // fill blocks 0, 1, 2, 3 (3 to 4 MiB ahead) without any further reads from us.
        let mut probe = vec![0u8; 4096];
        let off0 = HEADER_CACHE_SIZE as u64;
        assert_eq!(reader.read_at(off0, &mut probe).unwrap(), 4096);
        assert_eq!(probe, payload[HEADER_CACHE_SIZE..HEADER_CACHE_SIZE + 4096]);

        // Wait up to 1s for the background thread to complete blocks 0..=3 (total 1 header + 4 blocks = 5).
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            let ready_blocks = {
                let st = reader.shared.state.lock().unwrap();
                st.slots
                    .iter()
                    .filter(|s| s.status == BlockStatus::Complete)
                    .count()
            };
            if ready_blocks > PREFETCH_AHEAD_BLOCKS {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            server.reqs.load(Ordering::SeqCst) >= 5,
            "expected async prefetch of 4 blocks (header + blocks 0..=3), got {} reqs",
            server.reqs.load(Ordering::SeqCst)
        );

        // Reading 3 MiB continuously across blocks 0..=2 must match every byte and keep cached
        // slot count bounded by MAX_CACHED_BLOCKS.
        let mut chunk = vec![0u8; 65_536];
        let mut off = HEADER_CACHE_SIZE;
        while off < 4 * BLOCK_SIZE {
            let n = reader.read_at(off as u64, &mut chunk).unwrap();
            assert_eq!(n, chunk.len());
            assert_eq!(&chunk[..], &payload[off..off + n], "mismatch at {off}");
            off += n;
        }
        let slot_count = reader.shared.state.lock().unwrap().slots.len();
        assert!(
            slot_count <= MAX_CACHED_BLOCKS,
            "cache slots grew past bound: {slot_count} > {MAX_CACHED_BLOCKS}"
        );
    }

    #[test]
    fn async_prefetch_seek_switches_immediately_and_close_joins_cleanly() {
        // Throttle block 1 (1 MiB..2 MiB) so prefetch is still busy downloading block 1 when we
        // seek to block 4 (4 MiB). Seek must abort block 1 and serve block 4 promptly.
        let total = 5 * BLOCK_SIZE;
        let payload = Arc::new((0..total).map(|i| (i % 241) as u8).collect::<Vec<_>>());
        let server = MockRangeServer::start(
            Arc::clone(&payload),
            Some((BLOCK_SIZE, Duration::from_millis(25))),
        );

        let cancel = Arc::new(AtomicBool::new(false));
        let reader = HttpRangeReader::open(server.url.clone(), cancel).unwrap();

        let mut buf = vec![0u8; 4096];
        assert_eq!(
            reader.read_at(HEADER_CACHE_SIZE as u64, &mut buf).unwrap(),
            4096
        );

        // Give prefetcher a moment to enter throttled block 1.
        thread::sleep(Duration::from_millis(40));

        // Seek to block 4 (unthrottled); must complete far faster than the ~800 ms block 1 would
        // have taken if not aborted.
        let seek_off = 4 * BLOCK_SIZE + 1234;
        let seek_start = Instant::now();
        assert_eq!(reader.read_at(seek_off as u64, &mut buf).unwrap(), 4096);
        assert_eq!(buf, payload[seek_off..seek_off + 4096]);
        assert!(
            seek_start.elapsed() < Duration::from_millis(400),
            "seek waited on stale throttled prefetch ({:?})",
            seek_start.elapsed()
        );

        // Loop back to header cache (offset 0) hits RAM lock-free.
        assert_eq!(reader.read_at(0, &mut buf).unwrap(), 4096);
        assert_eq!(buf, payload[..4096]);

        // Close and drop must stop the background thread promptly with zero leak.
        let drop_start = Instant::now();
        reader.close();
        assert!(reader.read_at(0, &mut buf).is_err());
        drop(reader);
        assert!(
            drop_start.elapsed() < Duration::from_millis(200),
            "drop took too long: {:?}",
            drop_start.elapsed()
        );
    }
}
