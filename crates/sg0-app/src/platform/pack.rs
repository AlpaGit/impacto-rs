//! `sg0-app pack <USRDIR> <OUT-DIR> [ARCHIVE...]`: turns `.mpk` archives into a web pack
//! (described in `WEBPACK.md`). Entries are copied as they are for now; re-encoding (WebP,
//! GPU textures) will come with measurements, as other formats of the index.
//!
//! Incremental: files already in the pack (same content, same name) are kept, so packing
//! again after a change rewrites only what changed.
//!
//! Entries that compress well also get a gzip copy beside them (`<file>.gz`), for servers
//! that send it with `Content-Encoding: gzip`: the browser decodes it on the fly, and the
//! game's startup files (scripts, font, message window) shrink from 29 MB to 6 MB.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use flate2::Compression;
use flate2::write::GzEncoder;
use impacto_io::MpkArchive;
use xxhash_rust::xxh3::xxh3_128;

use crate::assets::FileId;
use crate::assets::pack::{
    ArchiveIndex, Format, LanguageOverlay, MANIFEST, Manifest, PackEntry, default_language_label,
    format_index, format_manifest, is_plain_name, parse_manifest,
};
use crate::extra_voices::{EXTRA_VOICES_FILE_ID, EXTRA_VOICES_NAME, ExtraVoices};

/// Archives defaulted by `--lang` when no archive names are passed on the command line: only
/// the text/UI archives differ between translations, sharing 99.5% of the pack.
const DEFAULT_OVERLAY_ARCHIVES: &[&str] = &["script", "system", "manual"];

/// Overlay target for `sg0-app pack --lang <code>` or `--voice-lang <code>` (with optional
/// `--label <name>`). Mutually exclusive by construction.
pub enum OverlayTarget {
    Lang { code: String, label: Option<String> },
    Voice { code: String, label: Option<String> },
}

impl OverlayTarget {
    fn code(&self) -> &str {
        match self {
            Self::Lang { code, .. } | Self::Voice { code, .. } => code,
        }
    }

    fn label(&self) -> Option<&str> {
        match self {
            Self::Lang { label, .. } | Self::Voice { label, .. } => label.as_deref(),
        }
    }
}

/// Packs `archives` (names without `.mpk`; all the archives of `input` if empty, `script`/
/// `system`/`manual` for `--lang`, or `voice` for `--voice-lang`) into `out`, keeping the
/// other archives and language/voice overlays already listed in its manifest.
///
/// `input` may be a `USRDIR` folder or a single `.mpk` file (useful for packing a standalone
/// `voice.mpk` / `voice_vf_full.mpk` directly as a `--voice-lang` overlay or base archive).
///
/// `extra_voices`, when set, names a directory containing `_extra_voices.tsv` (packed at
/// `FileId(19999)` with gzip sidecar) and `<id>.ogg` files (packed at their numeric `FileId`s)
/// merged into the `voice` archive.
///
/// # Errors
/// An archive is missing or invalid, a language code/label is malformed, `--extra-voices` has
/// missing/colliding ids or is combined with `--lang`, or the pack cannot be written.
pub fn write(
    input: &Path,
    out: &Path,
    archives: &[String],
    overlay: Option<&OverlayTarget>,
    extra_voices: Option<&Path>,
) -> Result<()> {
    if let Some(target) = overlay {
        ensure!(
            is_plain_name(target.code()),
            "language code {:?} is not a plain lowercase name",
            target.code()
        );
        if let Some(label) = target.label() {
            let trimmed = label.trim();
            ensure!(
                !trimmed.is_empty() && !trimmed.contains(['\t', '\r', '\n']),
                "invalid language label {label:?}"
            );
        }
        if extra_voices.is_some() {
            ensure!(
                matches!(target, OverlayTarget::Voice { .. }),
                "--extra-voices cannot be combined with --lang"
            );
        }
    }
    let sources = resolve_sources(input, archives, overlay)?;
    if extra_voices.is_some() {
        ensure!(
            sources.iter().any(|(name, _)| name == "voice"),
            "--extra-voices requires packing the \"voice\" archive"
        );
    }
    fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    let manifest_path = out.join(MANIFEST);
    let mut manifest = match fs::read_to_string(&manifest_path) {
        Ok(text) => parse_manifest(&text)
            .with_context(|| format!("existing {}", manifest_path.display()))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Manifest::default(),
        Err(error) => {
            return Err(error).context(format!("cannot read {}", manifest_path.display()));
        }
    };
    // The largest entry's bytes and its compressed copy, reused for every entry.
    let mut buf = Vec::new();
    let mut gz = Vec::new();
    let mut packed = Vec::with_capacity(sources.len());
    for (name, mpk_path) in &sources {
        let extra = (name == "voice").then_some(extra_voices).flatten();
        let index = pack_archive(mpk_path, out, name, extra, &mut buf, &mut gz)?;
        packed.push(ArchiveIndex {
            archive: name.clone(),
            index,
        });
    }
    match overlay {
        Some(OverlayTarget::Lang { code, label }) => {
            upsert_overlay(&mut manifest.languages, code, label.as_deref(), packed);
        }
        Some(OverlayTarget::Voice { code, label }) => {
            upsert_overlay(
                &mut manifest.voice_languages,
                code,
                label.as_deref(),
                packed,
            );
        }
        None => {
            for item in packed {
                manifest.archives.retain(|a| a.archive != item.archive);
                manifest.archives.push(item);
            }
            manifest
                .archives
                .sort_unstable_by(|a, b| a.archive.cmp(&b.archive));
        }
    }
    // Written last: until then the pack still serves its previous, complete state.
    write_atomic(&manifest_path, format_manifest(&manifest).as_bytes())?;
    tracing::info!(
        pack = %out.display(),
        archives = manifest.archives.len(),
        languages = manifest.languages.len(),
        voice_languages = manifest.voice_languages.len(),
        "pack written"
    );
    Ok(())
}

fn upsert_overlay(
    overlays: &mut Vec<LanguageOverlay>,
    code: &str,
    label: Option<&str>,
    packed: Vec<ArchiveIndex>,
) {
    let entry = match overlays.iter_mut().find(|l| l.code == code) {
        Some(existing) => {
            if let Some(label) = label {
                existing.label = label.trim().to_owned();
            }
            existing
        }
        None => {
            overlays.push(LanguageOverlay {
                code: code.to_owned(),
                label: label
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_else(|| default_language_label(code)),
                overrides: Vec::new(),
            });
            // INVARIANT: just pushed above.
            overlays.last_mut().expect("overlay just pushed")
        }
    };
    for item in packed {
        entry.overrides.retain(|a| a.archive != item.archive);
        entry.overrides.push(item);
    }
    entry
        .overrides
        .sort_unstable_by(|a, b| a.archive.cmp(&b.archive));
    overlays.sort_unstable_by(|a, b| a.code.cmp(&b.code));
}

/// Resolves `(archive_name, mpk_path)` pairs from either a single `.mpk` file or a `USRDIR`
/// directory.
fn resolve_sources(
    input: &Path,
    archives: &[String],
    overlay: Option<&OverlayTarget>,
) -> Result<Vec<(String, PathBuf)>> {
    if input.is_file() {
        let name = match (overlay, archives) {
            (Some(OverlayTarget::Voice { .. }), []) => "voice".to_owned(),
            (_, [single]) => single.to_ascii_lowercase(),
            (_, []) => input
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .with_context(|| format!("cannot infer archive name from {}", input.display()))?,
            _ => bail!(
                "single file {} can only pack one archive, got {} names",
                input.display(),
                archives.len()
            ),
        };
        return Ok(vec![(name, input.to_path_buf())]);
    }
    let names = if !archives.is_empty() {
        archives.iter().map(|a| a.to_ascii_lowercase()).collect()
    } else {
        match overlay {
            Some(OverlayTarget::Voice { .. }) => {
                ensure!(
                    input.join("voice.mpk").is_file(),
                    "no voice.mpk in {}",
                    input.display()
                );
                vec!["voice".to_owned()]
            }
            Some(OverlayTarget::Lang { .. }) => overlay_archives(input)?,
            None => all_archives(input)?,
        }
    };
    Ok(names
        .into_iter()
        .map(|name| {
            let path = input.join(format!("{name}.mpk"));
            (name, path)
        })
        .collect())
}

/// Default archives to pack for `--lang`: whichever of `script`, `system`, `manual` exist as
/// `.mpk` files in `usrdir`.
fn overlay_archives(usrdir: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for &name in DEFAULT_OVERLAY_ARCHIVES {
        if usrdir.join(format!("{name}.mpk")).is_file() {
            names.push(name.to_owned());
        }
    }
    ensure!(
        !names.is_empty(),
        "no script.mpk, system.mpk or manual.mpk in {}",
        usrdir.display()
    );
    Ok(names)
}

/// The names of the `.mpk` files of `usrdir`, sorted.
fn all_archives(usrdir: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in
        fs::read_dir(usrdir).with_context(|| format!("cannot list {}", usrdir.display()))?
    {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mpk"))
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            names.push(stem.to_ascii_lowercase());
        }
    }
    names.sort_unstable();
    ensure!(!names.is_empty(), "no .mpk archive in {}", usrdir.display());
    Ok(names)
}

#[derive(Default)]
struct PackStats {
    written: usize,
    kept: usize,
    compressed: usize,
    bytes: u64,
}

/// Writes one content-addressed entry (and optional `.gz` sidecar) into `dir`.
fn write_pack_entry(
    dir: &Path,
    id: FileId,
    entry_name: &str,
    data: &[u8],
    gz: &mut Vec<u8>,
    stats: &mut PackStats,
) -> Result<PackEntry> {
    // Named after the content: a file never changes once published, and identical
    // entries are stored once.
    let ext = extension(entry_name);
    let file = format!("{:032x}.{ext}", xxh3_128(data));
    let target = dir.join(&file);
    if fs::metadata(&target).is_ok_and(|m| m.len() == data.len() as u64) {
        stats.kept += 1;
    } else {
        write_atomic(&target, data)?;
        stats.written += 1;
    }
    if worth_compressing(&ext) {
        let gz_target = dir.join(format!("{file}.gz"));
        if fs::metadata(&gz_target).is_ok() {
            stats.compressed += 1;
        } else if gzip(data, gz)? {
            write_atomic(&gz_target, gz)?;
            stats.compressed += 1;
        }
    }
    stats.bytes += data.len() as u64;
    Ok(PackEntry {
        id,
        size: data.len() as u64,
        format: Format::Orig,
        file,
        name: entry_name.to_owned(),
    })
}

/// Writes the entries and the index of one archive; returns the index path for the manifest.
fn pack_archive(
    path: &Path,
    out: &Path,
    name: &str,
    extra_voices: Option<&Path>,
    buf: &mut Vec<u8>,
    gz: &mut Vec<u8>,
) -> Result<String> {
    ensure!(
        is_plain_name(name),
        "archive name {name:?} is not a plain lowercase name"
    );
    let file = File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut mpk = MpkArchive::open(BufReader::new(file))
        .with_context(|| format!("invalid archive {}", path.display()))?;
    let dir = out.join(name);
    fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;

    let mut order: Vec<usize> = (0..mpk.entries().len()).collect();
    order.sort_unstable_by_key(|&i| mpk.entries()[i].id);
    let mut entries = Vec::with_capacity(order.len());
    let mut stats = PackStats::default();
    for i in order {
        buf.clear();
        mpk.open_entry(i)?.read_to_end(buf).with_context(|| {
            format!(
                "cannot read {:?} in {}",
                mpk.entries()[i].name,
                path.display()
            )
        })?;
        let entry = &mpk.entries()[i];
        entries.push(write_pack_entry(
            &dir,
            entry.id,
            &entry.name,
            buf,
            gz,
            &mut stats,
        )?);
    }
    if let Some(extra_dir) = extra_voices {
        pack_extra_voices(extra_dir, &dir, &mut entries, buf, gz, &mut stats)?;
    }
    let index = format_index(&entries)?;
    let index_file = format!("index-{:032x}.txt", xxh3_128(index.as_bytes()));
    write_atomic(&dir.join(&index_file), index.as_bytes())?;
    tracing::info!(
        archive = name,
        files = entries.len(),
        written = stats.written,
        kept = stats.kept,
        compressed = stats.compressed,
        bytes = stats.bytes,
        "archive packed"
    );
    Ok(format!("{name}/{index_file}"))
}

/// Validates and merges `_extra_voices.tsv` (`FileId(19999)`) and `<id>.ogg` files from
/// `extra_dir` into `entries` (keeping `entries` strictly sorted by `FileId`).
fn pack_extra_voices(
    extra_dir: &Path,
    out_dir: &Path,
    entries: &mut Vec<PackEntry>,
    buf: &mut Vec<u8>,
    gz: &mut Vec<u8>,
    stats: &mut PackStats,
) -> Result<()> {
    let tsv_path = extra_dir.join(EXTRA_VOICES_NAME);
    let tsv_bytes =
        fs::read(&tsv_path).with_context(|| format!("cannot read {}", tsv_path.display()))?;
    let tsv_text = std::str::from_utf8(&tsv_bytes)
        .with_context(|| format!("{} is not valid UTF-8", tsv_path.display()))?;
    let table =
        ExtraVoices::parse(tsv_text).with_context(|| format!("invalid {}", tsv_path.display()))?;

    let mut oggs: Vec<(FileId, PathBuf, String)> = Vec::new();
    for item in
        fs::read_dir(extra_dir).with_context(|| format!("cannot list {}", extra_dir.display()))?
    {
        let item = item?;
        let path = item.path();
        if !path.is_file() {
            continue;
        }
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("ogg"))
        {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let id: u32 = stem
            .parse()
            .with_context(|| format!("non-numeric extra voice filename {}", path.display()))?;
        let file_id = FileId(id);
        ensure!(
            file_id != EXTRA_VOICES_FILE_ID,
            "extra voice {} collides with reserved table id {}",
            path.display(),
            EXTRA_VOICES_FILE_ID.0
        );
        let name = format!("{id}.ogg");
        oggs.push((file_id, path, name));
    }
    oggs.sort_unstable_by_key(|(id, _, _)| *id);
    for pair in oggs.windows(2) {
        ensure!(
            pair[0].0 != pair[1].0,
            "duplicate extra voice id {} in {}",
            pair[0].0.0,
            extra_dir.display()
        );
    }

    // Ensure no collision with base archive ids (`entries` is already sorted by id).
    ensure!(
        entries
            .binary_search_by_key(&EXTRA_VOICES_FILE_ID, |e| e.id)
            .is_err(),
        "base voice archive already contains reserved id {}",
        EXTRA_VOICES_FILE_ID.0
    );
    for (id, path, _) in &oggs {
        ensure!(
            entries.binary_search_by_key(id, |e| e.id).is_err(),
            "extra voice {} (id {}) collides with an existing entry in voice.mpk",
            path.display(),
            id.0
        );
    }

    // Verify every file_id referenced in `_extra_voices.tsv` exists in `extra_dir`.
    for row in table.entries() {
        ensure!(
            oggs.binary_search_by_key(&row.file_id, |(id, _, _)| *id)
                .is_ok(),
            "{} references missing voice file {}.ogg in {}",
            tsv_path.display(),
            row.file_id.0,
            extra_dir.display()
        );
    }

    entries.reserve(1 + oggs.len());
    entries.push(write_pack_entry(
        out_dir,
        EXTRA_VOICES_FILE_ID,
        EXTRA_VOICES_NAME,
        &tsv_bytes,
        gz,
        stats,
    )?);
    for (id, path, name) in &oggs {
        buf.clear();
        File::open(path)
            .with_context(|| format!("cannot open {}", path.display()))?
            .read_to_end(buf)
            .with_context(|| format!("cannot read {}", path.display()))?;
        entries.push(write_pack_entry(out_dir, *id, name, buf, gz, stats)?);
    }
    entries.sort_unstable_by_key(|e| e.id);
    Ok(())
}

/// Formats that are already compressed (pictures, sound, video) gain nothing from gzip.
fn worth_compressing(ext: &str) -> bool {
    !matches!(ext, "png" | "jpg" | "ogg" | "bik" | "bk2" | "webm" | "mp4")
}

/// Compresses `data` into `out` (cleared first); returns whether it saves a tenth at least.
fn gzip(data: &[u8], out: &mut Vec<u8>) -> Result<bool> {
    out.clear();
    let mut encoder = GzEncoder::new(std::mem::take(out), Compression::best());
    encoder.write_all(data)?;
    *out = encoder.finish()?;
    Ok(out.len() < data.len() / 10 * 9)
}

/// The lowercase extension of an entry name, if it is a short alphanumeric one, else `bin`.
fn extension(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((_, ext))
            if (1..=8).contains(&ext.len()) && ext.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            ext.to_ascii_lowercase()
        }
        _ => "bin".to_owned(),
    }
}

/// Writes through a temporary file then renames it, so that a reader (or an interrupted
/// run) never sees a partial file under its final, immutable name.
fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    fs::write(&tmp, data).with_context(|| format!("cannot write {}", path.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_copies_decode_to_the_entry_and_only_when_they_save_space() {
        use flate2::read::GzDecoder;
        let text = b"Une ligne de script. ".repeat(100);
        let mut out = Vec::new();
        assert!(gzip(&text, &mut out).unwrap());
        let mut decoded = Vec::new();
        GzDecoder::new(&out[..]).read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, text);
        // Already dense data (xorshift bytes) stays as it is.
        let mut x = 0x2545_f491_u32;
        let noise: Vec<u8> = (0..4096)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        assert!(!gzip(&noise, &mut out).unwrap());
    }

    #[test]
    fn extensions_are_short_lowercase_or_bin() {
        assert_eq!(extension("BG01A.PNG"), "png");
        assert_eq!(extension("voice.ogg"), "ogg");
        assert_eq!(extension("README"), "bin");
        assert_eq!(extension("a.b/c"), "bin");
        assert_eq!(extension("x.verylongext"), "bin");
    }

    fn write_test_mpk(path: &Path, entries: &[(u32, &str, &[u8])]) {
        let count = entries.len() as u32;
        let mut data = vec![0u8; 0x40 + entries.len() * 0x100];
        data[0..4].copy_from_slice(b"MPK\0");
        data[4..6].copy_from_slice(&0u16.to_le_bytes()); // minor = 0
        data[6..8].copy_from_slice(&2u16.to_le_bytes()); // major = 2
        data[8..12].copy_from_slice(&count.to_le_bytes());
        for (i, &(id, name, payload)) in entries.iter().enumerate() {
            let offset = data.len() as u64;
            let len = payload.len() as u64;
            data.extend_from_slice(payload);
            let toc = 0x40 + i * 0x100;
            data[toc..toc + 4].copy_from_slice(&0u32.to_le_bytes()); // uncompressed
            data[toc + 4..toc + 8].copy_from_slice(&id.to_le_bytes());
            data[toc + 8..toc + 16].copy_from_slice(&offset.to_le_bytes());
            data[toc + 16..toc + 24].copy_from_slice(&len.to_le_bytes());
            data[toc + 24..toc + 32].copy_from_slice(&len.to_le_bytes());
            let name_bytes = name.as_bytes();
            data[toc + 0x20..toc + 0x20 + name_bytes.len()].copy_from_slice(name_bytes);
        }
        fs::write(path, data).unwrap();
    }

    #[test]
    fn packs_standalone_voice_mpks_and_deduplicates_identical_entries() {
        let root = std::env::temp_dir().join(format!("sg0-pack-voice-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let out = root.join("pack");
        fs::create_dir_all(&root).unwrap();

        let jp_mpk = root.join("voice_jp.mpk");
        let fr_mpk = root.join("voice_vf_full.mpk");
        write_test_mpk(
            &jp_mpk,
            &[
                (0, "00000.ogg", b"shared-ogg"),
                (1, "00001.ogg", b"jp-line"),
            ],
        );
        write_test_mpk(
            &fr_mpk,
            &[
                (0, "00000.ogg", b"shared-ogg"),
                (1, "00001.ogg", b"fr-line"),
            ],
        );

        let jp = OverlayTarget::Voice {
            code: "jp".into(),
            label: Some("JAPONAIS".into()),
        };
        let fr = OverlayTarget::Voice {
            code: "fr".into(),
            label: Some("FRANCAIS".into()),
        };
        write(&jp_mpk, &out, &[], Some(&jp), None).unwrap();
        write(&fr_mpk, &out, &[], Some(&fr), None).unwrap();
        // Update base `voice` archive directly from the FR MPK file.
        write(&fr_mpk, &out, &["voice".into()], None, None).unwrap();

        let manifest = parse_manifest(&fs::read_to_string(out.join(MANIFEST)).unwrap()).unwrap();
        let voices = manifest.voice_language_infos();
        assert_eq!(voices.len(), 2);
        // Base `voice` matches FR, so FR comes first.
        assert_eq!(voices[0].code, "fr");
        assert_eq!(voices[0].label, "FRANCAIS");
        assert_eq!(voices[1].code, "jp");
        assert_eq!(voices[1].label, "JAPONAIS");

        // Shared entry (id 0) was written once; 2 distinct entries for id 1 -> 3 .ogg files total.
        let ogg_count = fs::read_dir(out.join("voice"))
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "ogg"))
            .count();
        assert_eq!(ogg_count, 3);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn packs_extra_voices_with_gzip_tsv_dedup_and_validates_missing_or_colliding_ids() {
        let root = std::env::temp_dir().join(format!("sg0-pack-extra-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let out = root.join("pack");
        let extra_dir = root.join("extra");
        fs::create_dir_all(&extra_dir).unwrap();

        let fr_mpk = root.join("voice_fr.mpk");
        write_test_mpk(&fr_mpk, &[(0, "00000.ogg", b"shared-ogg-bytes")]);

        // Build a compressible `_extra_voices.tsv` (> 50 lines so gzip saves > 10%).
        let mut tsv = String::from("sg0-extra-voices 1\n");
        for i in 0..60u16 {
            let file_id = if i % 2 == 0 { 20_000 } else { 20_001 };
            let speaker = if i % 2 == 0 { -1 } else { 3 };
            tsv.push_str(&format!("16\t{i}\t{file_id}\t{speaker}\n"));
        }
        fs::write(extra_dir.join(EXTRA_VOICES_NAME), &tsv).unwrap();
        // 20000.ogg duplicates entry 0's exact bytes (dedup test); 20001.ogg is distinct.
        fs::write(extra_dir.join("20000.ogg"), b"shared-ogg-bytes").unwrap();
        fs::write(extra_dir.join("20001.ogg"), b"unique-extra-ogg").unwrap();

        let fr_all = OverlayTarget::Voice {
            code: "fr_all".into(),
            label: Some("FR TOUT".into()),
        };
        write(&fr_mpk, &out, &[], Some(&fr_all), Some(&extra_dir)).unwrap();

        let manifest = parse_manifest(&fs::read_to_string(out.join(MANIFEST)).unwrap()).unwrap();
        let idx_rel = manifest
            .lookup_index(None, Some("fr_all"), crate::assets::Archive::VOICE)
            .unwrap();
        let entries =
            crate::assets::pack::parse_index(&fs::read_to_string(out.join(idx_rel)).unwrap())
                .unwrap();
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].id, FileId(0));
        assert_eq!(entries[1].id, EXTRA_VOICES_FILE_ID);
        assert_eq!(entries[1].name, EXTRA_VOICES_NAME);
        assert_eq!(entries[2].id, FileId(20_000));
        assert_eq!(entries[3].id, FileId(20_001));
        // Deduplication: FileId(0) and FileId(20000) point to the exact same packed file.
        assert_eq!(entries[0].file, entries[2].file);
        // `_extra_voices.tsv` got a `.gz` sidecar automatically.
        assert!(
            out.join("voice")
                .join(format!("{}.gz", entries[1].file))
                .is_file(),
            "_extra_voices.tsv must be precompressed with gzip"
        );

        // Missing referenced voice file id must be rejected.
        let bad_missing = root.join("extra_missing");
        fs::create_dir_all(&bad_missing).unwrap();
        fs::write(
            bad_missing.join(EXTRA_VOICES_NAME),
            "sg0-extra-voices 1\n16\t0\t20999\t-1\n",
        )
        .unwrap();
        assert!(write(&fr_mpk, &out, &[], Some(&fr_all), Some(&bad_missing)).is_err());

        // Collision with base archive id (FileId(0)) must be rejected.
        let bad_collide = root.join("extra_collide");
        fs::create_dir_all(&bad_collide).unwrap();
        fs::write(
            bad_collide.join(EXTRA_VOICES_NAME),
            "sg0-extra-voices 1\n16\t0\t0\t-1\n",
        )
        .unwrap();
        fs::write(bad_collide.join("0.ogg"), b"collision").unwrap();
        assert!(write(&fr_mpk, &out, &[], Some(&fr_all), Some(&bad_collide)).is_err());

        let _ = fs::remove_dir_all(&root);
    }
}
