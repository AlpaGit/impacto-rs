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

use crate::assets::pack::{
    ArchiveIndex, Format, LanguageOverlay, MANIFEST, Manifest, PackEntry, default_language_label,
    format_index, format_manifest, is_plain_name, parse_manifest,
};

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
/// # Errors
/// An archive is missing or invalid, a language code/label is malformed, or the pack cannot
/// be written.
pub fn write(
    input: &Path,
    out: &Path,
    archives: &[String],
    overlay: Option<&OverlayTarget>,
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
    }
    let sources = resolve_sources(input, archives, overlay)?;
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
        let index = pack_archive(mpk_path, out, name, &mut buf, &mut gz)?;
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

/// Writes the entries and the index of one archive; returns the index path for the manifest.
fn pack_archive(
    path: &Path,
    out: &Path,
    name: &str,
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
    let (mut written, mut kept, mut bytes, mut compressed) = (0usize, 0usize, 0u64, 0usize);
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
        // Named after the content: a file never changes once published, and identical
        // entries are stored once.
        let ext = extension(&entry.name);
        let file = format!("{:032x}.{ext}", xxh3_128(buf));
        let target = dir.join(&file);
        if fs::metadata(&target).is_ok_and(|m| m.len() == buf.len() as u64) {
            kept += 1;
        } else {
            write_atomic(&target, buf)?;
            written += 1;
        }
        if worth_compressing(&ext) {
            let gz_target = dir.join(format!("{file}.gz"));
            if fs::metadata(&gz_target).is_ok() {
                compressed += 1;
            } else if gzip(buf, gz)? {
                write_atomic(&gz_target, gz)?;
                compressed += 1;
            }
        }
        bytes += buf.len() as u64;
        entries.push(PackEntry {
            id: entry.id,
            size: buf.len() as u64,
            format: Format::Orig,
            file,
            name: entry.name.clone(),
        });
    }
    let index = format_index(&entries)?;
    let index_file = format!("index-{:032x}.txt", xxh3_128(index.as_bytes()));
    write_atomic(&dir.join(&index_file), index.as_bytes())?;
    tracing::info!(
        archive = name,
        files = entries.len(),
        written,
        kept,
        compressed,
        bytes,
        "archive packed"
    );
    Ok(format!("{name}/{index_file}"))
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
        write(&jp_mpk, &out, &[], Some(&jp)).unwrap();
        write(&fr_mpk, &out, &[], Some(&fr)).unwrap();
        // Update base `voice` archive directly from the FR MPK file.
        write(&fr_mpk, &out, &["voice".into()], None).unwrap();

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
}
