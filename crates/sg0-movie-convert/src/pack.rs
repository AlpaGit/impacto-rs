//! The `movie` archive of a web pack (`crates/sg0-app/WEBPACK.md`, version 1): one MP4 file
//! per movie named after its content, an index by movie id, a manifest line. It mirrors
//! `sg0-app`'s pack code, which this 32-bit tool cannot link (it brings wgpu); `sg0-app pack`
//! keeps the manifest lines of archives it does not pack, so the two tools share a pack.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use sg0_movies::PACK_ARCHIVE;
use xxhash_rust::xxh3::{Xxh3, xxh3_128};

const MANIFEST: &str = "manifest.txt";
const MANIFEST_HEADER: &str = "sg0-pack 1";
const INDEX_HEADER: &str = "sg0-pack-index 1";

/// A line of the movie index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub size: u64,
    pub format: String,
    /// File name in the archive's folder: `<xxh3-128>.mp4`.
    pub file: String,
    /// `<name>.bk2`, the game's file.
    pub name: String,
}

/// The movie entries of the pack at `pack`, by id; empty when it has none yet.
pub fn read_index(pack: &Path) -> Result<BTreeMap<u8, Entry>> {
    let manifest = match fs::read_to_string(pack.join(MANIFEST)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e).context(format!("cannot read {}", pack.join(MANIFEST).display())),
    };
    let Some(index) = manifest_lines(&manifest)?
        .into_iter()
        .find_map(|(archive, index)| (archive == PACK_ARCHIVE).then_some(index))
    else {
        return Ok(BTreeMap::new());
    };
    ensure!(is_plain_path(index), "index path {index:?} leaves the pack");
    let path = pack.join(index);
    parse_index(
        &fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?,
    )
    .with_context(|| format!("invalid {}", path.display()))
}

/// Writes the index, then the manifest that names it: until the manifest is replaced, the
/// pack serves its previous, complete state. Returns the index path, relative to the pack.
pub fn write_index(pack: &Path, entries: &BTreeMap<u8, Entry>) -> Result<String> {
    let index = format_index(entries);
    let index_path = format!(
        "{PACK_ARCHIVE}/index-{:032x}.txt",
        xxh3_128(index.as_bytes())
    );
    write_atomic(&pack.join(&index_path), index.as_bytes())?;
    let manifest_path = pack.join(MANIFEST);
    let existing = match fs::read_to_string(&manifest_path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).context(format!("cannot read {}", manifest_path.display())),
    };
    let manifest = merge_manifest(existing.as_deref(), &index_path)?;
    write_atomic(&manifest_path, manifest.as_bytes())?;
    Ok(index_path)
}

/// The XXH3 128-bit hash of a file, read in 1 MiB blocks.
pub fn hash_file(path: &Path) -> Result<u128> {
    let mut file = File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut hasher = Xxh3::new();
    // One block, reused: movie files are tens of megabytes.
    let mut block = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut block)?;
        if n == 0 {
            return Ok(hasher.digest128());
        }
        hasher.update(&block[..n]);
    }
}

fn manifest_lines(text: &str) -> Result<Vec<(&str, &str)>> {
    let mut lines = text.lines();
    ensure!(
        lines.next() == Some(MANIFEST_HEADER),
        "not a version 1 pack manifest"
    );
    lines
        .filter(|l| !l.is_empty())
        .map(|l| {
            l.split_once(' ')
                .with_context(|| format!("malformed manifest line {l:?}"))
        })
        .collect()
}

/// `existing` with the movie archive's line replaced (or added), lines sorted by archive.
fn merge_manifest(existing: Option<&str>, index_path: &str) -> Result<String> {
    let mut lines = match existing {
        Some(text) => manifest_lines(text)?,
        None => Vec::new(),
    };
    lines.retain(|(archive, _)| *archive != PACK_ARCHIVE);
    lines.push((PACK_ARCHIVE, index_path));
    lines.sort_unstable_by_key(|(archive, _)| *archive);
    let mut text = format!("{MANIFEST_HEADER}\n");
    for (archive, index) in lines {
        // INVARIANT: writing to a String cannot fail.
        writeln!(text, "{archive} {index}").expect("write to String");
    }
    Ok(text)
}

fn format_index(entries: &BTreeMap<u8, Entry>) -> String {
    let mut text = format!("{INDEX_HEADER}\n");
    for (id, e) in entries {
        // INVARIANT: writing to a String cannot fail.
        writeln!(
            text,
            "{id}\t{}\t{}\t{}\t{}",
            e.size, e.format, e.file, e.name
        )
        .expect("write to String");
    }
    text
}

fn parse_index(text: &str) -> Result<BTreeMap<u8, Entry>> {
    let mut lines = text.lines();
    ensure!(
        lines.next() == Some(INDEX_HEADER),
        "not a version 1 pack index"
    );
    let mut entries = BTreeMap::new();
    for line in lines.filter(|l| !l.is_empty()) {
        let bad = || format!("malformed index line {line:?}");
        let mut fields = line.splitn(5, '\t');
        let mut field = || fields.next().with_context(bad);
        let id: u8 = field()?.parse().with_context(bad)?;
        let size = field()?.parse().with_context(bad)?;
        let format = field()?.to_owned();
        let file = field()?.to_owned();
        let name = field()?.to_owned();
        ensure!(is_plain_path(&file) && !file.contains('/'), "{}", bad());
        if entries
            .insert(
                id,
                Entry {
                    size,
                    format,
                    file,
                    name,
                },
            )
            .is_some()
        {
            bail!("movie {id} listed twice");
        }
    }
    Ok(entries)
}

/// Lowercase letters, digits, `-`, `_`, `.` and `/` between names, no leading dot: nothing
/// that leaves the pack.
fn is_plain_path(path: &str) -> bool {
    path.split('/').all(|part| {
        !part.is_empty()
            && !part.starts_with('.')
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
    })
}

/// Writes through a temporary file then renames it.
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
    fn the_movie_line_joins_the_manifest_in_order() {
        let old = "sg0-pack 1\nbg bg/index-1.txt\nvoice voice/index-2.txt\n";
        let merged = merge_manifest(Some(old), "movie/index-3.txt").unwrap();
        assert_eq!(
            merged,
            "sg0-pack 1\nbg bg/index-1.txt\nmovie movie/index-3.txt\nvoice voice/index-2.txt\n"
        );
        // A new conversion replaces the line.
        let again = merge_manifest(Some(&merged), "movie/index-4.txt").unwrap();
        assert!(again.contains("movie movie/index-4.txt\n") && !again.contains("index-3"));
        assert_eq!(
            merge_manifest(None, "movie/index-5.txt").unwrap(),
            "sg0-pack 1\nmovie movie/index-5.txt\n"
        );
        assert!(merge_manifest(Some("hello\n"), "movie/index-6.txt").is_err());
    }

    #[test]
    fn the_index_round_trips_and_rejects_paths_out_of_the_pack() {
        let entries = BTreeMap::from([(
            32,
            Entry {
                size: 1234,
                format: "mp4".to_owned(),
                file: format!("{:032x}.mp4", 7),
                name: "intro.bk2".to_owned(),
            },
        )]);
        let text = format_index(&entries);
        assert_eq!(parse_index(&text).unwrap(), entries);
        assert!(parse_index("sg0-pack-index 1\n0\t1\tmp4\t../x.mp4\tend01.bk2\n").is_err());
        assert!(
            parse_index("sg0-pack-index 1\n0\t1\tmp4\ta.mp4\tx\n0\t1\tmp4\tb.mp4\ty\n").is_err()
        );
    }
}
