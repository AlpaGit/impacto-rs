//! `sg0-app pack <USRDIR> <OUT-DIR> [ARCHIVE...]`: turns `.mpk` archives into a web pack
//! (described in `WEBPACK.md`). Entries are copied as they are for now; re-encoding (WebP,
//! GPU textures) will come with measurements, as other formats of the index.
//!
//! Incremental: files already in the pack (same content, same name) are kept, so packing
//! again after a change rewrites only what changed.

use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use impacto_io::MpkArchive;
use xxhash_rust::xxh3::xxh3_128;

use crate::assets::pack::{
    ArchiveIndex, Format, MANIFEST, PackEntry, format_index, format_manifest, is_plain_name,
    parse_manifest,
};

/// Packs `archives` (names without `.mpk`; all the archives of `usrdir` if empty) into `out`,
/// keeping the other archives already listed in its manifest.
///
/// # Errors
/// An archive is missing or invalid, or the pack cannot be written.
pub fn write(usrdir: &Path, out: &Path, archives: &[String]) -> Result<()> {
    let names = if archives.is_empty() {
        all_archives(usrdir)?
    } else {
        archives.to_vec()
    };
    fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    let manifest_path = out.join(MANIFEST);
    let mut manifest = match fs::read_to_string(&manifest_path) {
        Ok(text) => parse_manifest(&text)
            .with_context(|| format!("existing {}", manifest_path.display()))?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            return Err(error).context(format!("cannot read {}", manifest_path.display()));
        }
    };
    // The largest entry's bytes, reused for every entry.
    let mut buf = Vec::new();
    for name in &names {
        let index = pack_archive(usrdir, out, name, &mut buf)?;
        manifest.retain(|a| a.archive != *name);
        manifest.push(ArchiveIndex {
            archive: name.clone(),
            index,
        });
    }
    manifest.sort_unstable_by(|a, b| a.archive.cmp(&b.archive));
    // Written last: until then the pack still serves its previous, complete state.
    write_atomic(&manifest_path, format_manifest(&manifest).as_bytes())?;
    tracing::info!(pack = %out.display(), archives = manifest.len(), "pack written");
    Ok(())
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
fn pack_archive(usrdir: &Path, out: &Path, name: &str, buf: &mut Vec<u8>) -> Result<String> {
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
    let (mut written, mut kept, mut bytes) = (0usize, 0usize, 0u64);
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
        let file = format!("{:032x}.{}", xxh3_128(buf), extension(&entry.name));
        let target = dir.join(&file);
        if fs::metadata(&target).is_ok_and(|m| m.len() == buf.len() as u64) {
            kept += 1;
        } else {
            write_atomic(&target, buf)?;
            written += 1;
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
        bytes,
        "archive packed"
    );
    Ok(format!("{name}/{index_file}"))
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
    fn extensions_are_short_lowercase_or_bin() {
        assert_eq!(extension("BG01A.PNG"), "png");
        assert_eq!(extension("voice.ogg"), "ogg");
        assert_eq!(extension("README"), "bin");
        assert_eq!(extension("a.b/c"), "bin");
        assert_eq!(extension("x.verylongext"), "bin");
    }
}
