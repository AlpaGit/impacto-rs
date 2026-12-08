//! Integration tests against real converted STEINS;GATE 0 movies in `D:\sg0-webpack\movie`
//! (Windows Media Foundation hardware decoder).

#![cfg(windows)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use sg0_movie_native::{
    ColorMatrix, ColorRange, DecodedPacket, Decoder, HttpRangeReader, MoviePlayer, MovieSource,
    Nv12Frame, OpenOptions, PollStatus, audio_channel, nv12_alpha_to_rgba, nv12_to_rgba,
};
use sg0_movies::MovieId;

const PACK_MOVIE_DIR: &str = r"D:\sg0-webpack\movie";
const SHOTS_DIR: &str = r"C:\Users\Alpa\AppData\Local\Temp\sg0-movie-native-shots";

/// Looks up a movie file (e.g. `"intro.bk2"`, `"imv005.bk2"`) in `D:\sg0-webpack\movie\index-*.txt`.
fn find_pack_movie(bk2_name: &str) -> Option<PathBuf> {
    let dir = Path::new(PACK_MOVIE_DIR);
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("index-") || !name.ends_with(".txt") {
            continue;
        }
        let text = fs::read_to_string(entry.path()).ok()?;
        for line in text.lines().skip(1) {
            let mut cols = line.split('\t');
            let _id = cols.next();
            let _size = cols.next();
            let _fmt = cols.next();
            let filename = cols.next()?;
            let orig = cols.next()?;
            if orig.eq_ignore_ascii_case(bk2_name) {
                let path = dir.join(filename);
                if path.exists() {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    let file = File::create(path).unwrap();
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut png_writer = encoder.write_header().unwrap();
    png_writer.write_image_data(rgba).unwrap();
}

/// Minimal HTTP/1.1 file server with `HEAD` and `Range: bytes=...` (206 Partial Content) support
/// for testing Windows Media Foundation progressive URL streaming.
struct LocalHttpServer {
    url: String,
    bytes_served: Arc<AtomicU64>,
    requests_served: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LocalHttpServer {
    fn start(file_path: PathBuf) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let bytes_served = Arc::new(AtomicU64::new(0));
        let requests_served = Arc::new(AtomicU64::new(0));
        let bg_stop = Arc::clone(&stop);
        let bg_bytes = Arc::clone(&bytes_served);
        let bg_reqs = Arc::clone(&requests_served);

        let handle = thread::spawn(move || {
            while !bg_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let path = file_path.clone();
                        let conn_stop = Arc::clone(&bg_stop);
                        let conn_bytes = Arc::clone(&bg_bytes);
                        let conn_reqs = Arc::clone(&bg_reqs);
                        thread::spawn(move || {
                            serve_connection(stream, &path, &conn_stop, &conn_bytes, &conn_reqs);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            url: format!("http://{addr}/movie.mp4"),
            bytes_served,
            requests_served,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for LocalHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve_connection(
    mut stream: std::net::TcpStream,
    path: &Path,
    stop: &AtomicBool,
    bytes_served: &AtomicU64,
    requests_served: &AtomicU64,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let file_len = match fs::metadata(path) {
        Ok(m) => m.len(),
        Err(_) => return,
    };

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
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        if method != "GET" && method != "HEAD" {
            return;
        }

        let mut range: Option<(u64, u64)> = None;
        let mut close = false;
        loop {
            let mut hdr = String::new();
            match reader.read_line(&mut hdr) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            let trimmed = hdr.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                if k.eq_ignore_ascii_case("range")
                    && let Some(spec) = v.trim().strip_prefix("bytes=")
                    && let Some((s, e)) = spec.split_once('-')
                    && let Ok(start) = s.parse::<u64>()
                {
                    let end = if e.is_empty() {
                        file_len.saturating_sub(1)
                    } else {
                        e.parse::<u64>()
                            .unwrap_or(file_len.saturating_sub(1))
                            .min(file_len.saturating_sub(1))
                    };
                    if start <= end && start < file_len {
                        range = Some((start, end));
                    }
                } else if k.eq_ignore_ascii_case("connection")
                    && v.trim().eq_ignore_ascii_case("close")
                {
                    close = true;
                }
            }
        }
        drop(reader);

        let (status, start, end) = match range {
            Some((s, e)) => ("206 Partial Content", s, e),
            None => ("200 OK", 0, file_len.saturating_sub(1)),
        };
        requests_served.fetch_add(1, Ordering::Relaxed);
        let len = end - start + 1;
        let mut header = format!(
            "HTTP/1.1 {status}\r\n\
             Content-Type: video/mp4\r\n\
             Accept-Ranges: bytes\r\n\
             Content-Length: {len}\r\n"
        );
        if range.is_some() {
            header.push_str(&format!(
                "Content-Range: bytes {start}-{end}/{file_len}\r\n"
            ));
        }
        header.push_str("Connection: keep-alive\r\n\r\n");

        if stream.write_all(header.as_bytes()).is_err() {
            return;
        }
        if method == "GET" {
            let Ok(mut file) = File::open(path) else {
                return;
            };
            if file.seek(SeekFrom::Start(start)).is_err() {
                return;
            }
            let mut remaining = len;
            let mut buf = [0u8; 65536];
            while remaining > 0 && !stop.load(Ordering::Acquire) {
                let want = (remaining as usize).min(buf.len());
                match file.read(&mut buf[..want]) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => {
                        if stream.write_all(&buf[..n]).is_err() {
                            return;
                        }
                        bytes_served.fetch_add(n as u64, Ordering::Relaxed);
                        remaining -= n as u64;
                    }
                }
            }
        }
        if close {
            return;
        }
    }
}

#[test]
fn decode_intro_frames_audio_and_export_pngs() {
    let Some(intro_path) = find_pack_movie("intro.bk2") else {
        eprintln!("skipping: {PACK_MOVIE_DIR} not present");
        return;
    };

    let mut decoder = Decoder::open(
        &MovieSource::File(intro_path),
        OpenOptions {
            looping: false,
            audio_sample_rate: 48_000,
            decode_audio: true,
        },
    )
    .unwrap();

    let info = decoder.video_info();
    assert_eq!((info.width, info.height), (1920, 1080));
    assert!(info.has_audio, "intro.mp4 must have an audio track");
    assert_eq!(info.audio_sample_rate, 48_000);
    assert_eq!(info.audio_channels, 2);

    let mut frame = Nv12Frame::default();
    let mut audio = Vec::with_capacity(4096);
    let mut video_frames = 0u32;
    let mut prev_pts = -1i64;
    let mut audio_sum_sq = 0.0f64;
    let mut audio_samples = 0u64;
    let mut rgba = Vec::new();
    let mut saved_45 = false;
    let mut saved_570 = false;

    while video_frames <= 575 {
        audio.clear();
        match decoder.read_next(&mut frame, &mut audio).unwrap() {
            DecodedPacket::Video => {
                assert_eq!((frame.width, frame.height), (1920, 1080));
                assert_eq!(frame.y.len(), 1920 * 1080);
                assert_eq!(frame.uv.len(), 1920 * 540);
                assert_eq!(frame.color_matrix, ColorMatrix::Bt709);
                assert_eq!(frame.color_range, ColorRange::Limited);
                assert!(
                    frame.pts_us >= prev_pts,
                    "video PTS moved backwards: {} < {}",
                    frame.pts_us,
                    prev_pts
                );
                prev_pts = frame.pts_us;

                if video_frames == 45 {
                    nv12_to_rgba(&frame, &mut rgba);
                    write_rgba_png(
                        &Path::new(SHOTS_DIR).join("intro_frame_045.png"),
                        frame.width,
                        frame.height,
                        &rgba,
                    );
                    saved_45 = true;
                } else if video_frames == 570 {
                    nv12_to_rgba(&frame, &mut rgba);
                    write_rgba_png(
                        &Path::new(SHOTS_DIR).join("intro_frame_570.png"),
                        frame.width,
                        frame.height,
                        &rgba,
                    );
                    saved_570 = true;
                }
                video_frames += 1;
            }
            DecodedPacket::Audio { .. } => {
                assert_eq!(audio.len() % 2, 0);
                for &s in &audio {
                    audio_sum_sq += f64::from(s) * f64::from(s);
                }
                audio_samples += audio.len() as u64;
            }
            DecodedPacket::Eof => break,
        }
    }

    assert!(
        saved_45 && saved_570,
        "expected both PNG shots to be written"
    );
    assert!(
        audio_samples > 48_000 * 2 * 10,
        "expected >10s of stereo audio"
    );
    let rms = (audio_sum_sq / audio_samples as f64).sqrt();
    assert!(rms > 0.01, "expected non-silent intro audio, got RMS {rms}");
}

#[test]
fn alpha_stacked_imv005_loops_cleanly_and_exports_png() {
    let Some(imv005_path) = find_pack_movie("imv005.bk2") else {
        eprintln!("skipping: {PACK_MOVIE_DIR} not present");
        return;
    };

    let info = MovieId::new(8).unwrap().info();
    assert!(info.alpha);
    assert_eq!(info.frames, 120);

    let mut player = MoviePlayer::open(
        MovieSource::File(imv005_path),
        OpenOptions {
            looping: true,
            audio_sample_rate: 48_000,
            decode_audio: false,
        },
    )
    .unwrap();

    let mut count = 0u32;
    let mut saw_wrap = false;
    let mut max_first_loop_pts = 0i64;
    let mut prev_pts = -1i64;
    let mut rgba = Vec::new();
    let mut saw_transparent_and_opaque = false;

    while count < 135 {
        let status = player.next_frame_blocking();
        assert_eq!(status, PollStatus::NewFrame, "err: {:?}", player.error());
        let frame = player.current_frame().unwrap();
        assert_eq!((frame.width, frame.height), (1920, 2160));
        assert_eq!(frame.y.len(), 1920 * 2160);
        assert_eq!(frame.uv.len(), 1920 * 1080);

        // Position reported to SC3 scripts must stay Some across the loop boundary.
        let pos = player.position(&info);
        assert!(pos.is_some(), "looping movie position must stay Some");

        if count == 30 {
            nv12_alpha_to_rgba(frame, &mut rgba);
            let mut min_a = 255u8;
            let mut max_a = 0u8;
            for px in rgba.chunks_exact(4) {
                min_a = min_a.min(px[3]);
                max_a = max_a.max(px[3]);
            }
            saw_transparent_and_opaque = min_a < 16 && max_a > 200;
            write_rgba_png(
                &Path::new(SHOTS_DIR).join("imv005_frame_030_rgba.png"),
                frame.width,
                frame.height / 2,
                &rgba,
            );

            let mut stacked = Vec::new();
            nv12_to_rgba(frame, &mut stacked);
            write_rgba_png(
                &Path::new(SHOTS_DIR).join("imv005_frame_030_stacked.png"),
                frame.width,
                frame.height,
                &stacked,
            );
        }

        if prev_pts > 2_000_000 && frame.pts_us < 100_000 {
            saw_wrap = true;
        }
        if !saw_wrap {
            max_first_loop_pts = max_first_loop_pts.max(frame.pts_us);
        }
        prev_pts = frame.pts_us;
        count += 1;
    }

    assert!(
        saw_wrap,
        "expected looping imv005 (120 frames) to wrap PTS back near 0 after {max_first_loop_pts} us"
    );
    assert!(
        saw_transparent_and_opaque,
        "expected imv005 alpha plane to carry both transparent and visible pixels"
    );

    // Verify clean early drop while looping decoder is still active.
    let drop_start = Instant::now();
    drop(player);
    assert!(
        drop_start.elapsed() < Duration::from_secs(2),
        "dropping active looping player took too long"
    );
}

#[test]
fn streams_over_local_http_url_with_audio_tap_and_early_drop() {
    // Use the 189 MB opening movie (which has music from the start and proves progressive
    // HTTP Range streaming without downloading the full file).
    let Some(movie_path) = find_pack_movie("op.bk2").or_else(|| find_pack_movie("intro.bk2"))
    else {
        eprintln!("skipping: {PACK_MOVIE_DIR} not present");
        return;
    };
    let file_size = fs::metadata(&movie_path).unwrap().len();

    let server = LocalHttpServer::start(movie_path);

    let mut player = MoviePlayer::open(
        MovieSource::Url(server.url.clone()),
        OpenOptions {
            looping: false,
            audio_sample_rate: 48_000,
            decode_audio: true,
        },
    )
    .unwrap();

    let (mut audio_ctrl, mut audio_tap) = audio_channel();
    let audio = player.take_audio().unwrap();
    assert_eq!(audio.sample_rate(), 48_000);
    audio_ctrl.attach(audio, 1.0).unwrap();

    let mut audio_buf = vec![0.0f32; 2048];
    let mut audio_frames_read = 0usize;
    let mut audio_sum_sq = 0.0f64;

    let mut frames_decoded = 0u32;
    let mut last_pts = -1i64;
    while frames_decoded < 90 {
        // Drain audio ring as video decodes (just like the real-time audio callback).
        loop {
            audio_buf.fill(0.0);
            let n = audio_tap.mix_interleaved(&mut audio_buf);
            if n == 0 {
                break;
            }
            for &s in &audio_buf[..n * 2] {
                audio_sum_sq += f64::from(s) * f64::from(s);
            }
            audio_frames_read += n;
        }

        let status = player.next_frame_blocking();
        assert_eq!(status, PollStatus::NewFrame, "err: {:?}", player.error());
        let frame = player.current_frame().unwrap();
        assert_eq!((frame.width, frame.height), (1920, 1080));
        assert!(frame.pts_us >= last_pts);
        last_pts = frame.pts_us;
        frames_decoded += 1;
    }

    // Drain any remaining buffered audio samples.
    loop {
        audio_buf.fill(0.0);
        let n = audio_tap.mix_interleaved(&mut audio_buf);
        if n == 0 {
            break;
        }
        for &s in &audio_buf[..n * 2] {
            audio_sum_sq += f64::from(s) * f64::from(s);
        }
        audio_frames_read += n;
    }

    assert_eq!(frames_decoded, 90);
    assert!(
        last_pts >= 2_500_000,
        "expected 90 frames (~3s) over HTTP, last_pts={last_pts}"
    );
    assert!(
        audio_frames_read > 48_000,
        "expected >1s of 48 kHz audio over HTTP, got {audio_frames_read} frames"
    );
    let rms = (audio_sum_sq / (audio_frames_read * 2) as f64).sqrt();
    assert!(rms > 0.01, "expected non-silent HTTP audio, got RMS {rms}");

    // Verify progressive streaming: we should not have downloaded the whole 189 MB file.
    let served = server.bytes_served.load(Ordering::Relaxed);
    assert!(
        served < file_size / 2,
        "expected progressive streaming (< half of {file_size} bytes), served {served}"
    );

    // Verify clean early cancel/drop mid-stream.
    let drop_start = Instant::now();
    drop(player);
    audio_ctrl.clear();
    let mut drain = [0.0f32; 64];
    let _ = audio_tap.mix_interleaved(&mut drain);
    audio_ctrl.reclaim();
    assert!(
        drop_start.elapsed() < Duration::from_secs(2),
        "early cancel/drop of HTTP stream took too long"
    );
}

#[test]
fn http_range_reader_serves_real_movies_with_caching_seeks_and_clamping() {
    let Some(intro_path) = find_pack_movie("intro.bk2") else {
        eprintln!("skipping: {PACK_MOVIE_DIR} not present");
        return;
    };
    let Some(op_path) = find_pack_movie("op.bk2") else {
        eprintln!("skipping: op.bk2 not present");
        return;
    };

    for path in [intro_path, op_path] {
        let mut disk = File::open(&path).unwrap();
        let file_len = disk.metadata().unwrap().len();
        let server = LocalHttpServer::start(path.clone());

        let cancel = Arc::new(AtomicBool::new(false));
        let reader = HttpRangeReader::open(server.url.clone(), Arc::clone(&cancel)).unwrap();
        assert_eq!(reader.total_size(), file_len);
        assert_eq!(server.requests_served.load(Ordering::Relaxed), 1);

        let mut expected = Vec::new();
        let mut actual = Vec::new();

        // 1. Small sequential reads inside the cached 256 KiB `+faststart` header (ftyp + moov)
        //    must match disk byte-for-byte with ZERO additional HTTP requests.
        for i in 0..64u64 {
            let off = i * 4000;
            expected.resize(4000, 0);
            actual.resize(4000, 0);
            disk.seek(SeekFrom::Start(off)).unwrap();
            disk.read_exact(&mut expected).unwrap();
            let n = reader.read_at(off, &mut actual).unwrap();
            assert_eq!(n, 4000);
            assert_eq!(actual, expected, "header mismatch at {off}");
        }
        assert_eq!(
            server.requests_served.load(Ordering::Relaxed),
            1,
            "header reads should hit the 256 KiB cache with zero extra requests"
        );

        // 2. Sequential reads crossing the 256 KiB header cache into the async 1 MiB read-ahead
        //    blocks (cursor reaches block 1, so prefetcher may fetch blocks 0..=4 at most).
        let reqs_before_seq = server.requests_served.load(Ordering::Relaxed);
        let mut off = 250 * 1024u64;
        for _ in 0..256 {
            let chunk = 4096usize;
            expected.resize(chunk, 0);
            actual.resize(chunk, 0);
            disk.seek(SeekFrom::Start(off)).unwrap();
            disk.read_exact(&mut expected).unwrap();
            let n = reader.read_at(off, &mut actual).unwrap();
            assert_eq!(n, chunk);
            assert_eq!(actual, expected, "sequential mismatch at {off}");
            off += chunk as u64;
        }
        let seq_reqs = server.requests_served.load(Ordering::Relaxed) - reqs_before_seq;
        assert!(
            seq_reqs <= 6,
            "256 x 4 KiB (1 MiB) sequential reads should take <= 6 async read-ahead Range requests, took {seq_reqs}"
        );

        // 3. Random seek deep into the movie (halfway through 64 MB / 189 MB file).
        let mid = file_len / 2;
        expected.resize(16_384, 0);
        actual.resize(16_384, 0);
        disk.seek(SeekFrom::Start(mid)).unwrap();
        disk.read_exact(&mut expected).unwrap();
        let n = reader.read_at(mid, &mut actual).unwrap();
        assert_eq!(n, 16_384);
        assert_eq!(actual, expected, "mid-file seek mismatch at {mid}");

        // 4. EOF clamping: read past end of file returns exact remaining tail bytes.
        let tail_start = file_len - 1000;
        expected.resize(1000, 0);
        actual.resize(4096, 0);
        disk.seek(SeekFrom::Start(tail_start)).unwrap();
        disk.read_exact(&mut expected).unwrap();
        let n = reader.read_at(tail_start, &mut actual).unwrap();
        assert_eq!(n, 1000);
        assert_eq!(&actual[..n], &expected[..], "EOF tail mismatch");

        // 5. At and past EOF return Ok(0).
        assert_eq!(reader.read_at(file_len, &mut actual).unwrap(), 0);
        assert_eq!(reader.read_at(file_len + 1234, &mut actual).unwrap(), 0);

        // 6. Loop seek back to 0 hits the immutable header cache with zero extra requests.
        let reqs_before_loop = server.requests_served.load(Ordering::Relaxed);
        expected.resize(1024, 0);
        actual.resize(1024, 0);
        disk.seek(SeekFrom::Start(0)).unwrap();
        disk.read_exact(&mut expected).unwrap();
        assert_eq!(reader.read_at(0, &mut actual).unwrap(), 1024);
        assert_eq!(actual, expected);
        assert_eq!(
            server.requests_served.load(Ordering::Relaxed),
            reqs_before_loop,
            "loop-back read at offset 0 should hit header cache"
        );

        // 7. Close/cancel aborts subsequent reads immediately.
        reader.close();
        assert!(reader.read_at(0, &mut actual).is_err());
    }
}
