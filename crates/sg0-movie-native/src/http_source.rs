//! Pure-Rust HTTP(S) Range streaming reader (`ureq` 3 + `rustls` + `webpki-roots`).
//!
//! Backs Android's `AMediaDataSource` (loaded via `dlsym` on API 28+) so `AMediaExtractor`
//! streams remote MP4 movies directly inside a pure-C `NativeActivity` without Java/JNI or
//! OpenSSL, and provides a temp-file download fallback for API 26-27.

use std::io::Read as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::MovieError;

/// Initial header prefix cached in RAM on open (256 KiB): covers `ftyp` + `moov` on our
/// `+faststart` MP4s so container probing and loop-back seeks to 0 hit RAM immediately.
const HEADER_CACHE_SIZE: usize = 256 * 1024;

/// Sliding read-ahead window (512 KiB, single reusable buffer) so `AMediaExtractor`'s tiny
/// box/sample reads hit memory instead of firing thousands of HTTP Range round trips.
const WINDOW_SIZE: usize = 512 * 1024;

/// Chunk size used when reading HTTP bodies so cancellation is noticed promptly.
const READ_CHUNK_SIZE: usize = 32 * 1024;

/// Backoff delays (ms) after each failed Range fetch attempt (3 attempts total: 100 ms, 300 ms,
/// then give up).
const RANGE_RETRY_BACKOFFS_MS: [Option<u64>; 3] = [Some(100), Some(300), None];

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
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(30)))
        .build();
    ureq::Agent::new_with_config(config)
}

struct ReadWindow {
    start: u64,
    len: usize,
    /// Single reusable buffer (allocated once, kept at `WINDOW_SIZE` capacity).
    buf: Vec<u8>,
}

/// Thread-safe random-access HTTP(S) Range reader with a cached `+faststart` header prefix
/// and a single reusable 512 KiB sliding read-ahead window.
pub struct HttpRangeReader {
    agent: ureq::Agent,
    url: String,
    total_size: u64,
    /// Cached bytes `[0..header.len())`, immutable after `open` (lock-free reads).
    header: Vec<u8>,
    window: Mutex<ReadWindow>,
    closed: Arc<AtomicBool>,
}

impl HttpRangeReader {
    /// Probes `url` with a single initial `Range: bytes=0-262143` request to learn the total
    /// size and cache the `+faststart` MP4 header prefix in RAM.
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

        tracing::debug!(
            total_size,
            cached_header = header.len(),
            "HttpRangeReader opened"
        );

        Ok(Self {
            agent,
            url,
            total_size,
            header,
            window: Mutex::new(ReadWindow {
                start: 0,
                len: 0,
                // Pre-allocated once for the sliding read-ahead window; reused on every fetch.
                buf: Vec::with_capacity(WINDOW_SIZE),
            }),
            closed: cancel,
        })
    }

    /// Total length of the remote file in bytes.
    pub fn total_size(&self) -> u64 {
        self.total_size
    }

    /// Marks the reader closed so any active or future `read_at` aborts promptly.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// Returns true once [`Self::close`] has been called or the shared cancel flag was set.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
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

        // Fast path 2 + windowed Range fetches under the window mutex.
        let mut win = self.window.lock().unwrap_or_else(|e| e.into_inner());
        while written < target {
            if self.is_closed() {
                return Err(MovieError::Platform {
                    context: "HttpRangeReader::read_at",
                    detail: "reader closed".into(),
                });
            }

            let cur_off = offset + written as u64;
            let rem = target - written;

            // Serve from sliding window if `cur_off` falls inside `[win.start, win.start + win.len)`.
            let win_end = win.start.saturating_add(win.len as u64);
            if cur_off >= win.start && cur_off < win_end {
                let rel = (cur_off - win.start) as usize;
                let n = rem.min(win.len - rel);
                dst[written..written + n].copy_from_slice(&win.buf[rel..rel + n]);
                written += n;
                continue;
            }

            // Refill the sliding window starting at `cur_off` (clamped to EOF).
            let avail = (self.total_size - cur_off) as usize;
            let fetch_len = WINDOW_SIZE.min(avail);
            self.fetch_range_into(cur_off, fetch_len, &mut win.buf)?;
            win.start = cur_off;
            win.len = win.buf.len();
            if win.len == 0 {
                break;
            }

            let n = rem.min(win.len);
            dst[written..written + n].copy_from_slice(&win.buf[..n]);
            written += n;
        }

        Ok(written)
    }

    fn fetch_range_into(
        &self,
        start: u64,
        len: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), MovieError> {
        let end = start + (len as u64).saturating_sub(1);
        let range_hdr = format!("bytes={start}-{end}");

        // Up to 3 attempts (initial + 2 retries at 100 ms, 300 ms) for mobile network hiccups
        // and idle keep-alive resets, aborting immediately if the reader is closed.
        let mut last_err = None;
        for (attempt, backoff_ms) in RANGE_RETRY_BACKOFFS_MS.into_iter().enumerate() {
            if self.is_closed() {
                return Err(MovieError::Platform {
                    context: "HttpRangeReader::fetch_range",
                    detail: "reader closed".into(),
                });
            }
            let can_retry = backoff_ms.is_some() && !self.is_closed();
            let attempt_err = match self
                .agent
                .get(&self.url)
                .header("Range", &range_hdr)
                .header("Accept-Encoding", "identity")
                .call()
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if status == 206 || (status == 200 && start == 0) {
                        out.clear();
                        match read_body_into(resp.into_body(), out, len, &self.closed) {
                            Ok(()) => return Ok(()),
                            Err(e) => e,
                        }
                    } else if matches!(status, 502..=504) && can_retry {
                        MovieError::Platform {
                            context: "HttpRangeReader::fetch_range",
                            detail: format!("transient HTTP {status} for Range {range_hdr}"),
                        }
                    } else {
                        return Err(MovieError::Platform {
                            context: "HttpRangeReader::fetch_range",
                            detail: format!("unexpected HTTP {status} for Range {range_hdr}"),
                        });
                    }
                }
                Err(e) => http_err("HttpRangeReader::fetch_range", e),
            };

            let Some(backoff_ms) = backoff_ms else {
                return Err(attempt_err);
            };
            if self.is_closed() {
                return Err(attempt_err);
            }
            tracing::debug!(
                %attempt_err,
                attempt = attempt + 1,
                backoff_ms,
                range = %range_hdr,
                "retrying HTTP Range fetch"
            );
            last_err = Some(attempt_err);
            if !sleep_cancellable(backoff_ms, &self.closed) {
                return Err(MovieError::Platform {
                    context: "HttpRangeReader::fetch_range",
                    detail: "reader closed".into(),
                });
            }
        }
        Err(last_err.unwrap_or_else(|| MovieError::Platform {
            context: "HttpRangeReader::fetch_range",
            detail: format!("failed Range {range_hdr}"),
        }))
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

/// Sleeps up to `total_ms` milliseconds in short slices so cancellation takes effect promptly.
/// Returns `true` if the full delay elapsed, or `false` if `cancel` became true.
fn sleep_cancellable(total_ms: u64, cancel: &AtomicBool) -> bool {
    const SLICE_MS: u64 = 10;
    let mut rem = total_ms;
    while rem > 0 {
        if cancel.load(Ordering::Acquire) {
            return false;
        }
        let step = rem.min(SLICE_MS);
        std::thread::sleep(Duration::from_millis(step));
        rem -= step;
    }
    !cancel.load(Ordering::Acquire)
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
    fn sleep_cancellable_aborts_immediately_when_cancelled() {
        let cancel = AtomicBool::new(true);
        let start = std::time::Instant::now();
        assert!(!sleep_cancellable(300, &cancel));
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

        let server = std::thread::spawn(move || {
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
        server.join().unwrap();
    }
}
