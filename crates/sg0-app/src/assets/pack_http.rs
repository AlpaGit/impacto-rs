//! The web pack over HTTP(S) for native platforms (PC and Android), with a persistent
//! write-through disk cache (`pack-cache/`).
//!
//! Shares the exact `manifest.txt` and `index-<hash>.txt` format and lookup logic with
//! [`super::http`] (see `WEBPACK.md`):
//! - `manifest.txt` is fetched network-first and cached on disk for offline fallback.
//! - Content-addressed indexes (`<archive>/index-<hash>.txt`) and entries (`<archive>/<file>`)
//!   are read from disk cache first; on a miss they are fetched with `Accept-Encoding: gzip`
//!   and written atomically (`.tmp` + rename) into the cache.
//! - [`PackSource`] is `Send + Sync` so a pool of loader threads shares one keep-alive
//!   connection pool and downloads concurrently without locking across network I/O.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use super::pack::{self, MANIFEST, Manifest, PackEntry};
use super::{Archive, EntryInfo, FileId, LanguageInfo, Source};

/// Upper bound on a manifest or archive index file (16 MiB); protects against runaway bodies.
const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;
/// Unique suffix for temporary files so concurrent workers never collide on `.tmp` writes.
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Streams a web pack over HTTP(S) with an optional persistent write-through disk cache.
pub struct PackSource {
    /// Base URL, always ending with `/`.
    base: String,
    /// Persistent cache directory (`<files>/pack-cache`), or `None` to disable disk caching.
    cache: Option<PathBuf>,
    /// Shared HTTP/1.1 + TLS keep-alive pool across worker threads.
    agent: ureq::Agent,
    /// Loaded once; mutex prevents parallel startup workers from fetching `manifest.txt` twice.
    manifest: Mutex<Option<Arc<Manifest>>>,
    /// Active language overlay code, or `None` for base archives.
    language: RwLock<Option<String>>,
    /// Active voice language overlay code, or `None` for base `voice` archive.
    voice_language: RwLock<Option<String>>,
    /// Incremented on language switch so stale in-flight index fetches are not cached.
    lang_gen: AtomicU64,
    /// Incremented on voice language switch so stale in-flight `voice` index fetches are not cached.
    voice_gen: AtomicU64,
    /// Cached parsed archive indexes; read lock only for lookups, never held across I/O.
    indexes: RwLock<HashMap<Archive, Arc<Vec<PackEntry>>>>,
}

impl PackSource {
    /// Creates a source for `base` (`http://...` or `https://...`), storing downloaded files
    /// under `cache` when provided.
    ///
    /// # Errors
    /// `base` is not an `http://` or `https://` URL.
    pub fn new(mut base: String, cache: Option<PathBuf>) -> Result<Self> {
        ensure!(
            base.starts_with("http://") || base.starts_with("https://"),
            "pack URL must start with http:// or https://: {base:?}"
        );
        if !base.ends_with('/') {
            base.push('/');
        }
        // Install rustls's ring CryptoProvider once; Err means another caller already did.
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
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(120)))
            .max_idle_connections_per_host(8)
            .build();
        Ok(Self {
            base,
            cache,
            agent: config.into(),
            manifest: Mutex::new(None),
            language: RwLock::new(None),
            voice_language: RwLock::new(None),
            lang_gen: AtomicU64::new(0),
            voice_gen: AtomicU64::new(0),
            indexes: RwLock::new(HashMap::new()),
        })
    }

    fn cache_path(&self, rel: &str) -> Option<PathBuf> {
        self.cache.as_ref().map(|dir| dir.join(rel))
    }

    /// Reads the pack's `movie` archive index when present, returning `id -> (file, size)`.
    /// Returns `Ok(None)` if the pack has no converted movies.
    ///
    /// # Errors
    /// The manifest or movie index cannot be fetched or parsed.
    pub fn movie_entries(&self) -> Result<Option<HashMap<u8, (String, u64)>>> {
        let manifest = self.manifest()?;
        if !manifest
            .archives
            .iter()
            .any(|a| a.archive == Archive::MOVIE.0)
        {
            return Ok(None);
        }
        let index = self.index_of(Archive::MOVIE)?;
        let mut entries = HashMap::with_capacity(index.len());
        for entry in index.iter() {
            if let Ok(id) = u8::try_from(entry.id.0) {
                // Built once at startup for at most 33 movies.
                entries.insert(id, (entry.file.clone(), entry.size));
            }
        }
        Ok(Some(entries))
    }

    /// Returns a local cached file when the movie is already on disk, or its direct HTTP(S)
    /// URL for progressive streaming without waiting for a full download.
    pub fn movie_source(&self, file: &str, size: u64) -> sg0_movie_native::MovieSource {
        let rel = format!("{}/{file}", Archive::MOVIE.0);
        if let Some(path) = self.cache_path(&rel)
            && fs::metadata(&path).is_ok_and(|meta| meta.len() == size)
        {
            return sg0_movie_native::MovieSource::File(path);
        }
        sg0_movie_native::MovieSource::Url(format!("{}{rel}", self.base))
    }

    fn manifest(&self) -> Result<Arc<Manifest>> {
        let mut slot = self
            .manifest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(manifest) = slot.as_ref() {
            return Ok(Arc::clone(manifest));
        }
        let url = format!("{}{MANIFEST}", self.base);
        let parsed = match self.fetch_text(&url, true) {
            Ok(text) => {
                let parsed = pack::parse_manifest(&text).with_context(|| url.clone())?;
                if let Some(path) = self.cache_path(MANIFEST) {
                    write_atomic_best_effort(&path, text.as_bytes());
                }
                parsed
            }
            Err(net_err) => {
                // Offline fallback: use the previously cached manifest if present and valid.
                if let Some(path) = self.cache_path(MANIFEST)
                    && let Ok(cached) = fs::read_to_string(&path)
                    && let Ok(parsed) = pack::parse_manifest(&cached)
                {
                    tracing::warn!(%net_err, path = %path.display(), "using cached pack manifest");
                    parsed
                } else {
                    return Err(net_err);
                }
            }
        };
        let manifest = Arc::new(parsed);
        *slot = Some(Arc::clone(&manifest));
        Ok(manifest)
    }

    fn index_of(&self, archive: Archive) -> Result<Arc<Vec<PackEntry>>> {
        let lang_gen = self.lang_gen.load(Ordering::Acquire);
        let voice_gen = self.voice_gen.load(Ordering::Acquire);
        {
            let guard = self
                .indexes
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(index) = guard.get(&archive) {
                return Ok(Arc::clone(index));
            }
        }
        let manifest = self.manifest()?;
        let rel = {
            let lang = self
                .language
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let voice = self
                .voice_language
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Owned: releases the read locks before network/disk I/O in `load_index`.
            manifest
                .lookup_index(lang.as_deref(), voice.as_deref(), archive)?
                .to_owned()
        };
        let parsed = self.load_index(&rel)?;
        let index = Arc::new(parsed);
        let same_gen = || {
            self.lang_gen.load(Ordering::Acquire) == lang_gen
                && (archive != Archive::VOICE
                    || self.voice_gen.load(Ordering::Acquire) == voice_gen)
        };
        if same_gen() {
            let mut guard = self
                .indexes
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if same_gen() {
                let entry = guard.entry(archive).or_insert_with(|| Arc::clone(&index));
                return Ok(Arc::clone(entry));
            }
        }
        Ok(index)
    }

    fn load_index(&self, rel: &str) -> Result<Vec<PackEntry>> {
        if let Some(path) = self.cache_path(rel)
            && let Ok(cached) = fs::read_to_string(&path)
        {
            match pack::parse_index(&cached) {
                Ok(parsed) => return Ok(parsed),
                Err(error) => {
                    tracing::warn!(%error, path = %path.display(), "ignoring corrupted cached index");
                }
            }
        }
        let url = format!("{}{rel}", self.base);
        let text = self.fetch_text(&url, false)?;
        let parsed = pack::parse_index(&text).with_context(|| url.clone())?;
        if let Some(path) = self.cache_path(rel) {
            write_atomic_best_effort(&path, text.as_bytes());
        }
        Ok(parsed)
    }

    fn fetch_text(&self, url: &str, no_cache: bool) -> Result<String> {
        let mut buf = Vec::new();
        self.fetch_into(url, no_cache, MAX_TEXT_BYTES, &mut buf)?;
        String::from_utf8(buf).map_err(|_| anyhow!("{url} is not UTF-8 text"))
    }

    /// GETs `url` into `buf` (cleared first, capacity reused). `ureq`'s `gzip` feature sends
    /// `Accept-Encoding: gzip` and decompresses gzipped responses transparently.
    fn fetch_into(&self, url: &str, no_cache: bool, limit: u64, buf: &mut Vec<u8>) -> Result<()> {
        let mut req = self.agent.get(url);
        if no_cache {
            req = req.header("Cache-Control", "no-cache");
        }
        let response = req
            .call()
            .map_err(|error| anyhow!("serveur injoignable ({url}) : {error}"))?;
        let body = response.into_body();
        // `into_reader` has no 10 MiB cap (font_a.dds is 16 MiB); `take` bounds memory instead.
        let mut reader = body.into_reader().take(limit);
        buf.clear();
        reader
            .read_to_end(buf)
            .with_context(|| format!("transfert interrompu ({url})"))?;
        Ok(())
    }
}

impl Source for PackSource {
    async fn languages(&self) -> Result<Vec<LanguageInfo>> {
        let manifest = self.manifest()?;
        Ok(manifest.language_infos())
    }

    fn set_language(&self, code: Option<&str>) {
        {
            let mut lang = self
                .language
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Owned: shared across worker threads after the caller returns.
            *lang = code.map(str::to_owned);
        }
        self.lang_gen.fetch_add(1, Ordering::Release);
        self.indexes
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    async fn voice_languages(&self) -> Result<Vec<LanguageInfo>> {
        let manifest = self.manifest()?;
        Ok(manifest.voice_language_infos())
    }

    fn set_voice_language(&self, code: Option<&str>) {
        {
            let mut voice = self
                .voice_language
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // Owned: shared across worker threads after the caller returns.
            *voice = code.map(str::to_owned);
        }
        self.voice_gen.fetch_add(1, Ordering::Release);
        self.indexes
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&Archive::VOICE);
    }

    async fn index(&self, archive: Archive) -> Result<Vec<EntryInfo>> {
        let index = self.index_of(archive)?;
        Ok(pack::entry_infos(&index))
    }

    async fn read(&self, archive: Archive, id: FileId, mut buf: Vec<u8>) -> Result<Vec<u8>> {
        let index = self.index_of(archive)?;
        let entry = pack::lookup_entry(&index, archive, id)?;
        let rel = format!("{}/{}", archive.0, entry.file);
        if let Some(path) = self.cache_path(&rel)
            && read_cached(&path, entry.size, &mut buf)
        {
            return Ok(buf);
        }
        let url = format!("{}{rel}", self.base);
        // Reserve the expected size once so read_to_end avoids repeated reallocations.
        if let Ok(expected) = usize::try_from(entry.size)
            && buf.capacity() < expected
        {
            buf.reserve(expected - buf.len());
        }
        self.fetch_into(&url, false, entry.size.saturating_add(1), &mut buf)?;
        ensure!(
            buf.len() as u64 == entry.size,
            "{url}: {} bytes received, {} expected",
            buf.len(),
            entry.size
        );
        if let Some(path) = self.cache_path(&rel) {
            write_atomic_best_effort(&path, &buf);
        }
        Ok(buf)
    }
}

/// Reads a cached file into `buf` (reusing its capacity) if it exists and has `expected_size`.
fn read_cached(path: &Path, expected_size: u64, buf: &mut Vec<u8>) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    if let Ok(meta) = file.metadata()
        && meta.len() != expected_size
    {
        tracing::warn!(
            path = %path.display(),
            got = meta.len(),
            expected = expected_size,
            "ignoring cached pack file with unexpected size"
        );
        return false;
    }
    buf.clear();
    if let Ok(expected) = usize::try_from(expected_size)
        && buf.capacity() < expected
    {
        buf.reserve(expected - buf.len());
    }
    match file.read_to_end(buf) {
        Ok(_) if buf.len() as u64 == expected_size => true,
        Ok(got) => {
            tracing::warn!(
                path = %path.display(),
                got,
                expected = expected_size,
                "ignoring short cached pack file"
            );
            false
        }
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "cannot read cached pack file");
            false
        }
    }
}

/// Writes `bytes` to `dest` via a sibling temporary file + rename. Logs on failure and leaves
/// no partial file behind so gameplay continues even if storage is full.
fn write_atomic_best_effort(dest: &Path, bytes: &[u8]) {
    if let Err(error) = write_atomic(dest, bytes) {
        tracing::warn!(%error, path = %dest.display(), "cannot write pack cache entry");
    }
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("entry");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dest.with_file_name(format!(".{name}.{seq}.tmp"));
    let write_res = (|| -> Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.flush()?;
        Ok(())
    })();
    if let Err(error) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&tmp, dest) {
        // On Windows, renaming over an existing file fails: if another worker cached the same
        // content-addressed entry concurrently, or manifest.txt already exists, replace it.
        if dest.is_file() {
            if name == MANIFEST {
                let _ = fs::remove_file(dest);
                if fs::rename(&tmp, dest).is_ok() {
                    return Ok(());
                }
            } else {
                let _ = fs::remove_file(&tmp);
                return Ok(());
            }
        }
        let _ = fs::remove_file(&tmp);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    struct TestServer {
        base: String,
        hits: Arc<AtomicUsize>,
        stop: Arc<AtomicUsize>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl TestServer {
        fn start(routes: HashMap<String, (Vec<u8>, bool)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let hits = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicUsize::new(0));
            let hits_bg = Arc::clone(&hits);
            let stop_bg = Arc::clone(&stop);
            let handle = std::thread::spawn(move || {
                while stop_bg.load(Ordering::Relaxed) == 0 {
                    let Ok((mut stream, _)) = listener.accept() else {
                        std::thread::sleep(Duration::from_millis(5));
                        continue;
                    };
                    stream.set_nonblocking(false).unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).is_err() {
                        continue;
                    }
                    let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let mut accepts_gzip = false;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        if line.to_ascii_lowercase().starts_with("accept-encoding:")
                            && line.to_ascii_lowercase().contains("gzip")
                        {
                            accepts_gzip = true;
                        }
                    }
                    hits_bg.fetch_add(1, Ordering::Relaxed);
                    match routes.get(&path) {
                        Some((body, gzip)) if *gzip && accepts_gzip => {
                            let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
                            enc.write_all(body).unwrap();
                            let compressed = enc.finish().unwrap();
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                compressed.len()
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&compressed);
                        }
                        Some((body, _)) => {
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(body);
                        }
                        None => {
                            let _ = stream.write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    }
                }
            });
            Self {
                base: format!("http://{addr}/pack/"),
                hits,
                stop,
                handle: Some(handle),
            }
        }

        fn shutdown(&mut self) {
            self.stop.store(1, Ordering::Relaxed);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    fn temp_cache_dir(label: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "sg0-pack-http-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn streams_gzip_and_serves_offline_from_disk_cache() {
        let payload = b"hello steins;gate 0 pack payload repeated repeated repeated".to_vec();
        let manifest = "sg0-pack 1\nscript script/index-0123.txt\n"
            .as_bytes()
            .to_vec();
        let index = format!(
            "sg0-pack-index 1\n0\t{}\torig\tabcd.scx\t_startup.scx\n",
            payload.len()
        )
        .into_bytes();
        let mut routes = HashMap::new();
        routes.insert("/pack/manifest.txt".into(), (manifest, false));
        routes.insert("/pack/script/index-0123.txt".into(), (index, true));
        routes.insert("/pack/script/abcd.scx".into(), (payload.clone(), true));

        let mut server = TestServer::start(routes);
        let cache = temp_cache_dir("offline");

        // Cold load: fetches manifest, gzipped index, and gzipped entry from server.
        let source = PackSource::new(server.base.clone(), Some(cache.clone())).unwrap();
        let entries = pollster::block_on(source.index(Archive::SCRIPT)).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "_startup.scx");
        let got = pollster::block_on(source.read(Archive::SCRIPT, FileId(0), Vec::new())).unwrap();
        assert_eq!(got, payload);
        assert_eq!(server.hits.load(Ordering::Relaxed), 3);

        // Shut the server down: a brand-new PackSource must work completely offline from cache.
        let base = server.base.clone();
        server.shutdown();
        let offline = PackSource::new(base, Some(cache.clone())).unwrap();
        let entries2 = pollster::block_on(offline.index(Archive::SCRIPT)).unwrap();
        assert_eq!(entries2.len(), 1);
        let got2 =
            pollster::block_on(offline.read(Archive::SCRIPT, FileId(0), Vec::new())).unwrap();
        assert_eq!(got2, payload);

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn corrupted_cached_file_refetches_from_network() {
        let payload = b"valid-bytes-12345".to_vec();
        let manifest = "sg0-pack 1\nscript script/index-aaaa.txt\n"
            .as_bytes()
            .to_vec();
        let index = format!(
            "sg0-pack-index 1\n7\t{}\torig\tdeadbeef.scx\ttest.scx\n",
            payload.len()
        )
        .into_bytes();
        let mut routes = HashMap::new();
        routes.insert("/pack/manifest.txt".into(), (manifest, false));
        routes.insert("/pack/script/index-aaaa.txt".into(), (index, false));
        routes.insert("/pack/script/deadbeef.scx".into(), (payload.clone(), false));

        let server = TestServer::start(routes);
        let cache = temp_cache_dir("corrupt");
        fs::create_dir_all(cache.join("script")).unwrap();
        // Truncated cached entry: size mismatch must trigger a clean re-fetch.
        fs::write(cache.join("script/deadbeef.scx"), b"short").unwrap();

        let source = PackSource::new(server.base.clone(), Some(cache.clone())).unwrap();
        let got = pollster::block_on(source.read(Archive::SCRIPT, FileId(7), Vec::new())).unwrap();
        assert_eq!(got, payload);
        assert_eq!(
            fs::read(cache.join("script/deadbeef.scx")).unwrap(),
            payload
        );

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn language_overlay_switches_overridden_archive_and_shares_base() {
        let fr_script = b"script-fr-content".to_vec();
        let en_script = b"script-en-content!".to_vec();
        let shared_bg = b"shared-bg-bytes".to_vec();
        let manifest = "\
sg0-pack 1
bg bg/index-bg.txt
script script/index-fr.txt
lang.en ENGLISH
lang.en.script script/index-en.txt
lang.fr FRANÇAIS
lang.fr.script script/index-fr.txt
"
        .as_bytes()
        .to_vec();
        let idx_bg = format!(
            "sg0-pack-index 1\n0\t{}\torig\tbg0.png\tBG0.png\n",
            shared_bg.len()
        )
        .into_bytes();
        let idx_fr = format!(
            "sg0-pack-index 1\n0\t{}\torig\tfr0.scx\t_startup.scx\n",
            fr_script.len()
        )
        .into_bytes();
        let idx_en = format!(
            "sg0-pack-index 1\n0\t{}\torig\ten0.scx\t_startup.scx\n",
            en_script.len()
        )
        .into_bytes();
        let mut routes = HashMap::new();
        routes.insert("/pack/manifest.txt".into(), (manifest, false));
        routes.insert("/pack/bg/index-bg.txt".into(), (idx_bg, false));
        routes.insert("/pack/bg/bg0.png".into(), (shared_bg.clone(), false));
        routes.insert("/pack/script/index-fr.txt".into(), (idx_fr, false));
        routes.insert("/pack/script/fr0.scx".into(), (fr_script.clone(), false));
        routes.insert("/pack/script/index-en.txt".into(), (idx_en, false));
        routes.insert("/pack/script/en0.scx".into(), (en_script.clone(), false));

        let server = TestServer::start(routes);
        let cache = temp_cache_dir("lang");
        let source = PackSource::new(server.base.clone(), Some(cache.clone())).unwrap();

        let langs = pollster::block_on(source.languages()).unwrap();
        assert_eq!(langs.len(), 2);
        // Base script matches `fr`, so `fr` is listed first as the pack's primary language.
        assert_eq!(langs[0].code, "fr");
        assert_eq!(langs[1].code, "en");

        source.set_language(Some("fr"));
        assert_eq!(
            pollster::block_on(source.read(Archive::SCRIPT, FileId(0), Vec::new())).unwrap(),
            fr_script
        );
        assert_eq!(
            pollster::block_on(source.read(Archive::BG, FileId(0), Vec::new())).unwrap(),
            shared_bg
        );

        source.set_language(Some("en"));
        assert_eq!(
            pollster::block_on(source.read(Archive::SCRIPT, FileId(0), Vec::new())).unwrap(),
            en_script
        );
        assert_eq!(
            pollster::block_on(source.read(Archive::BG, FileId(0), Vec::new())).unwrap(),
            shared_bg
        );

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn voice_language_overlay_switches_voice_independently_of_text_language() {
        let fr_script = b"script-fr".to_vec();
        let fr_voice = b"voice-fr-ogg-bytes".to_vec();
        let jp_voice = b"voice-jp-ogg-bytes!".to_vec();
        let manifest = "\
sg0-pack 1
script script/index-fr.txt
voice voice/index-fr.txt
lang.fr FRANCAIS
lang.fr.script script/index-fr.txt
voice.fr FRANCAIS
voice.fr.voice voice/index-fr.txt
voice.jp JAPONAIS
voice.jp.voice voice/index-jp.txt
"
        .as_bytes()
        .to_vec();
        let idx_script = format!(
            "sg0-pack-index 1\n0\t{}\torig\tfr0.scx\t_startup.scx\n",
            fr_script.len()
        )
        .into_bytes();
        let idx_vfr = format!(
            "sg0-pack-index 1\n0\t{}\torig\tvfr0.ogg\t00000.ogg\n",
            fr_voice.len()
        )
        .into_bytes();
        let idx_vjp = format!(
            "sg0-pack-index 1\n0\t{}\torig\tvjp0.ogg\t00000.ogg\n",
            jp_voice.len()
        )
        .into_bytes();
        let mut routes = HashMap::new();
        routes.insert("/pack/manifest.txt".into(), (manifest, false));
        routes.insert("/pack/script/index-fr.txt".into(), (idx_script, false));
        routes.insert("/pack/script/fr0.scx".into(), (fr_script.clone(), false));
        routes.insert("/pack/voice/index-fr.txt".into(), (idx_vfr, false));
        routes.insert("/pack/voice/vfr0.ogg".into(), (fr_voice.clone(), false));
        routes.insert("/pack/voice/index-jp.txt".into(), (idx_vjp, false));
        routes.insert("/pack/voice/vjp0.ogg".into(), (jp_voice.clone(), false));

        let server = TestServer::start(routes);
        let cache = temp_cache_dir("voice-lang");
        let source = PackSource::new(server.base.clone(), Some(cache.clone())).unwrap();

        let voices = pollster::block_on(source.voice_languages()).unwrap();
        assert_eq!(voices.len(), 2);
        assert_eq!(voices[0].code, "fr");
        assert_eq!(voices[1].code, "jp");

        source.set_language(Some("fr"));
        source.set_voice_language(Some("fr"));
        assert_eq!(
            pollster::block_on(source.read(Archive::VOICE, FileId(0), Vec::new())).unwrap(),
            fr_voice
        );
        assert_eq!(
            pollster::block_on(source.read(Archive::SCRIPT, FileId(0), Vec::new())).unwrap(),
            fr_script
        );

        let hits_before_voice_switch = server.hits.load(Ordering::Relaxed);
        source.set_voice_language(Some("jp"));
        assert_eq!(
            pollster::block_on(source.read(Archive::VOICE, FileId(0), Vec::new())).unwrap(),
            jp_voice
        );
        // Script index stayed cached across the voice-only switch.
        let hits_after_voice = server.hits.load(Ordering::Relaxed);
        assert_eq!(
            pollster::block_on(source.read(Archive::SCRIPT, FileId(0), Vec::new())).unwrap(),
            fr_script
        );
        assert_eq!(
            server.hits.load(Ordering::Relaxed),
            hits_after_voice,
            "voice switch must not invalidate non-voice caches"
        );
        assert!(hits_after_voice > hits_before_voice_switch);

        let _ = fs::remove_dir_all(&cache);
    }
}
