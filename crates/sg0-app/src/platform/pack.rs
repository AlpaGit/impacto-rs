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
use std::path::Path;

use anyhow::{Context, Result, ensure};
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

/// Language overlay target for `sg0-app pack --lang <code> [--label <name>]`.
pub struct LangOverlay {
    pub code: String,
    pub label: Option<String>,
}

/// Packs `archives` (names without `.mpk`; all the archives of `usrdir` if empty, or the
/// existing subset of `script`/`system`/`manual` when `lang` is set) into `out`, keeping the
/// other archives and language overlays already listed in its manifest.
///
/// # Errors
/// An archive is missing or invalid, a language code/label is malformed, or the pack cannot
/// be written.
pub fn write(
    usrdir: &Path,
    out: &Path,
    archives: &[String],
    lang: Option<&LangOverlay>,
) -> Result<()> {
    if let Some(overlay) = lang {
        ensure!(
            is_plain_name(&overlay.code),
            "language code {:?} is not a plain lowercase name",
            overlay.code
        );
        if let Some(label) = &overlay.label {
            let trimmed = label.trim();
            ensure!(
                !trimmed.is_empty() && !trimmed.contains(['\t', '\r', '\n']),
                "invalid language label {label:?}"
            );
        }
    }
    let names = if !archives.is_empty() {
        archives.to_vec()
    } else if lang.is_some() {
        overlay_archives(usrdir)?
    } else {
        all_archives(usrdir)?
    };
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
    let mut packed = Vec::with_capacity(names.len());
    for name in &names {
        let index = pack_archive(usrdir, out, name, &mut buf, &mut gz)?;
        packed.push(ArchiveIndex {
            archive: name.clone(),
            index,
        });
    }
    if let Some(overlay) = lang {
        let entry = match manifest
            .languages
            .iter_mut()
            .find(|l| l.code == overlay.code)
        {
            Some(existing) => {
                if let Some(label) = &overlay.label {
                    existing.label = label.trim().to_owned();
                }
                existing
            }
            None => {
                manifest.languages.push(LanguageOverlay {
                    code: overlay.code.clone(),
                    label: overlay
                        .label
                        .as_deref()
                        .map(|s| s.trim().to_owned())
                        .unwrap_or_else(|| default_language_label(&overlay.code)),
                    overrides: Vec::new(),
                });
                // INVARIANT: just pushed above.
                manifest.languages.last_mut().expect("overlay just pushed")
            }
        };
        for item in packed {
            entry.overrides.retain(|a| a.archive != item.archive);
            entry.overrides.push(item);
        }
        entry
            .overrides
            .sort_unstable_by(|a, b| a.archive.cmp(&b.archive));
        manifest
            .languages
            .sort_unstable_by(|a, b| a.code.cmp(&b.code));
    } else {
        for item in packed {
            manifest.archives.retain(|a| a.archive != item.archive);
            manifest.archives.push(item);
        }
        manifest
            .archives
            .sort_unstable_by(|a, b| a.archive.cmp(&b.archive));
    }
    // Written last: until then the pack still serves its previous, complete state.
    write_atomic(&manifest_path, format_manifest(&manifest).as_bytes())?;
    tracing::info!(
        pack = %out.display(),
        archives = manifest.archives.len(),
        languages = manifest.languages.len(),
        "pack written"
    );
    Ok(())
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
    usrdir: &Path,
    out: &Path,
    name: &str,
    buf: &mut Vec<u8>,
    gz: &mut Vec<u8>,
) -> Result<String> {
    ensure!(
        is_plain_name(name),
        "archive name {name:?} is not a plain lowercase name"
    );
    let path = usrdir.join(format!("{name}.mpk"));
    let file = File::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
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
}
