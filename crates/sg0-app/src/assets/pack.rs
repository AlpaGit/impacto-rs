//! The web pack: each archive entry as a file of its own, named after its content, with a
//! small text index per archive. Described in `WEBPACK.md`; written by `sg0-app pack`, read
//! by the web build.

#[cfg(any(not(any(target_os = "android", target_arch = "wasm32")), test))]
use std::fmt::Write as _;

use anyhow::{Context, Result, anyhow, bail, ensure};

use super::{Archive, EntryInfo, FileId, LanguageInfo};

/// The only mutable file of a pack: it names the index of each archive.
pub const MANIFEST: &str = "manifest.txt";
const MANIFEST_HEADER: &str = "sg0-pack 1";
const INDEX_HEADER: &str = "sg0-pack-index 1";

/// How an entry's file is encoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Format {
    /// The entry's bytes as the game has them (after MPK decompression).
    Orig,
    /// Written by a newer packer (WebP, GPU textures...): kept, refused when read.
    Unknown(String),
}

impl Format {
    fn parse(s: &str) -> Self {
        match s {
            "orig" => Self::Orig,
            other => Self::Unknown(other.to_owned()),
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Orig => "orig",
            Self::Unknown(s) => s,
        }
    }
}

/// One line of an archive index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackEntry {
    pub id: FileId,
    /// Bytes of the file.
    pub size: u64,
    pub format: Format,
    /// File name, relative to the archive's folder.
    pub file: String,
    /// The entry's name in the archive.
    pub name: String,
}

/// A manifest line: an archive and the path of its index, relative to the pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveIndex {
    pub archive: String,
    pub index: String,
}

/// One language overlay in a pack manifest: overrides a subset of archives (typically `script`
/// and `system`, optionally `manual`) while sharing the rest of the pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageOverlay {
    pub code: String,
    pub label: String,
    pub overrides: Vec<ArchiveIndex>,
}

/// Parsed `manifest.txt`: base archives plus optional language overlays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub archives: Vec<ArchiveIndex>,
    pub languages: Vec<LanguageOverlay>,
}

impl Manifest {
    /// Looks up `archive`'s index path, checking `lang`'s overlay first when active, then
    /// falling back to the base archives.
    pub fn lookup_index(&self, lang: Option<&str>, archive: Archive) -> Result<&str> {
        if let Some(code) = lang
            && let Some(overlay) = self.languages.iter().find(|l| l.code == code)
            && let Some(found) = overlay.overrides.iter().find(|a| a.archive == archive.0)
        {
            return Ok(found.index.as_str());
        }
        lookup_index(&self.archives, archive)
    }

    /// Languages offered by this pack, with the one matching the base `script` archive first
    /// (so a first-time player starts in the pack's primary language), then the rest by code.
    pub fn language_infos(&self) -> Vec<LanguageInfo> {
        let base_script = self
            .archives
            .iter()
            .find(|a| a.archive == Archive::SCRIPT.0)
            .map(|a| a.index.as_str());
        // Built once at startup when the manifest loads.
        let mut infos: Vec<LanguageInfo> = self
            .languages
            .iter()
            .map(|l| LanguageInfo {
                code: l.code.clone(),
                label: l.label.clone(),
            })
            .collect();
        if let Some(base_idx) = base_script
            && let Some(pos) = self.languages.iter().position(|l| {
                l.overrides
                    .iter()
                    .any(|a| a.archive == Archive::SCRIPT.0 && a.index == base_idx)
            })
            && pos > 0
        {
            let primary = infos.remove(pos);
            infos.insert(0, primary);
        }
        infos
    }
}

/// Default ASCII display label for a language code when no explicit label is provided.
/// Uses ASCII letters so every label renders cleanly on both patched and unpatched game fonts.
pub fn default_language_label(code: &str) -> String {
    match code {
        "en" => "ENGLISH".to_owned(),
        "fr" => "FRANCAIS".to_owned(),
        "ja" | "jp" => "JAPANESE".to_owned(),
        "es" => "ESPANOL".to_owned(),
        "de" => "DEUTSCH".to_owned(),
        "it" => "ITALIANO".to_owned(),
        "pt" => "PORTUGUES".to_owned(),
        "ru" => "RUSSIAN".to_owned(),
        "zh" => "CHINESE".to_owned(),
        other => other.to_ascii_uppercase(),
    }
}

/// Pack file names are plain: lowercase letters, digits, `-`, `_` and `.`, with no leading
/// dot. Nothing in a pack can point outside it.
pub fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

/// `archive/name` with both parts plain.
fn is_plain_path(path: &str) -> bool {
    path.split_once('/')
        .is_some_and(|(dir, file)| is_plain_name(dir) && is_plain_name(file))
}

/// # Errors
/// Not a manifest of this version, or a malformed line.
pub fn parse_manifest(text: &str) -> Result<Manifest> {
    let mut lines = text.lines();
    ensure!(
        lines.next() == Some(MANIFEST_HEADER),
        "not a pack manifest (expected \"{MANIFEST_HEADER}\" on the first line)"
    );
    let mut archives = Vec::new();
    let mut languages: Vec<LanguageOverlay> = Vec::new();
    let find_or_add = |languages: &mut Vec<LanguageOverlay>, code: &str| -> usize {
        if let Some(i) = languages.iter().position(|l| l.code == code) {
            return i;
        }
        languages.push(LanguageOverlay {
            code: code.to_owned(),
            label: default_language_label(code),
            overrides: Vec::new(),
        });
        languages.len() - 1
    };
    for line in lines.filter(|line| !line.is_empty()) {
        let (key, value) = line
            .split_once(' ')
            .with_context(|| format!("malformed manifest line {line:?}"))?;
        if let Some(rest) = key.strip_prefix("lang.") {
            if let Some((code, archive)) = rest.split_once('.') {
                ensure!(
                    is_plain_name(code) && is_plain_name(archive) && is_plain_path(value),
                    "malformed manifest line {line:?}"
                );
                let i = find_or_add(&mut languages, code);
                languages[i].overrides.retain(|a| a.archive != archive);
                languages[i].overrides.push(ArchiveIndex {
                    archive: archive.to_owned(),
                    index: value.to_owned(),
                });
            } else {
                let label = value.trim();
                ensure!(
                    is_plain_name(rest) && !label.is_empty() && !label.contains(['\t', '\r', '\n']),
                    "malformed manifest line {line:?}"
                );
                let i = find_or_add(&mut languages, rest);
                languages[i].label = label.to_owned();
            }
        } else {
            ensure!(
                is_plain_name(key) && is_plain_path(value),
                "malformed manifest line {line:?}"
            );
            archives.push(ArchiveIndex {
                archive: key.to_owned(),
                index: value.to_owned(),
            });
        }
    }
    languages.sort_unstable_by(|a, b| a.code.cmp(&b.code));
    for l in &mut languages {
        l.overrides
            .sort_unstable_by(|a, b| a.archive.cmp(&b.archive));
    }
    Ok(Manifest {
        archives,
        languages,
    })
}

/// Looks up `archive`'s index path in a parsed manifest.
pub fn lookup_index(manifest: &[ArchiveIndex], archive: Archive) -> Result<&str> {
    manifest
        .iter()
        .find(|a| a.archive == archive.0)
        .map(|a| a.index.as_str())
        .with_context(|| format!("the pack has no {} archive", archive.0))
}

/// Looks up entry `id` in a parsed (sorted) archive index and verifies its format is readable.
pub fn lookup_entry(index: &[PackEntry], archive: Archive, id: FileId) -> Result<&PackEntry> {
    // Indexes are sorted by id (checked when parsed).
    let entry = index
        .binary_search_by_key(&id, |e| e.id)
        .map(|i| &index[i])
        .map_err(|_| anyhow!("the pack has no file {} in {}", id.0, archive.0))?;
    if entry.format != Format::Orig {
        bail!(
            "{} is packed as \"{}\", which this version cannot read",
            entry.name,
            entry.format.as_str()
        );
    }
    Ok(entry)
}

/// Converts a parsed archive index into the engine's [`EntryInfo`] list.
pub fn entry_infos(index: &[PackEntry]) -> Vec<EntryInfo> {
    // Built once per archive index request, handed to the engine.
    index
        .iter()
        .map(|e| EntryInfo {
            id: e.id,
            name: e.name.clone(),
            size: e.size,
        })
        .collect()
}

#[cfg(any(not(any(target_os = "android", target_arch = "wasm32")), test))]
pub fn format_manifest(manifest: &Manifest) -> String {
    let mut text = format!("{MANIFEST_HEADER}\n");
    for a in &manifest.archives {
        // Writing to a String cannot fail.
        let _ = writeln!(text, "{} {}", a.archive, a.index);
    }
    for l in &manifest.languages {
        let _ = writeln!(text, "lang.{} {}", l.code, l.label);
        for a in &l.overrides {
            let _ = writeln!(text, "lang.{}.{} {}", l.code, a.archive, a.index);
        }
    }
    text
}

/// # Errors
/// Not an index of this version, a malformed line, or ids not strictly increasing.
pub fn parse_index(text: &str) -> Result<Vec<PackEntry>> {
    let mut lines = text.lines();
    ensure!(
        lines.next() == Some(INDEX_HEADER),
        "not a pack index (expected \"{INDEX_HEADER}\" on the first line)"
    );
    let mut entries: Vec<PackEntry> = Vec::new();
    for line in lines.filter(|line| !line.is_empty()) {
        let bad = || format!("malformed index line {line:?}");
        let mut fields = line.splitn(5, '\t');
        let mut field = || fields.next().with_context(bad);
        let id = FileId(field()?.parse().with_context(bad)?);
        let size = field()?.parse().with_context(bad)?;
        let format = Format::parse(field()?);
        let file = field()?;
        let name = field()?;
        ensure!(is_plain_name(file), "{}", bad());
        if let Some(previous) = entries.last()
            && previous.id >= id
        {
            bail!("index ids are not strictly increasing at {line:?}");
        }
        entries.push(PackEntry {
            id,
            size,
            format,
            file: file.to_owned(),
            name: name.to_owned(),
        });
    }
    Ok(entries)
}

/// # Errors
/// An entry name holds a tab or a line break, which the format cannot carry.
#[cfg(any(not(any(target_os = "android", target_arch = "wasm32")), test))]
pub fn format_index(entries: &[PackEntry]) -> Result<String> {
    let mut text = format!("{INDEX_HEADER}\n");
    for e in entries {
        ensure!(
            !e.name.contains(['\t', '\n', '\r']),
            "entry name {:?} cannot be written to an index",
            e.name
        );
        let _ = writeln!(
            text,
            "{}\t{}\t{}\t{}\t{}",
            e.id.0,
            e.size,
            e.format.as_str(),
            e.file,
            e.name
        );
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u32, name: &str) -> PackEntry {
        PackEntry {
            id: FileId(id),
            size: 12,
            format: Format::Orig,
            file: format!("{id:032x}.png"),
            name: name.to_owned(),
        }
    }

    #[test]
    fn index_round_trips_with_spaces_in_names() {
        let entries = [entry(0, "BG01A.png"), entry(7, "a name with spaces.png")];
        let text = format_index(&entries).unwrap();
        assert_eq!(parse_index(&text).unwrap(), entries);
    }

    #[test]
    fn unknown_formats_are_kept() {
        let text = "sg0-pack-index 1\n3\t9\twebp-q90\tab.webp\tBG.png\n";
        assert_eq!(
            parse_index(text).unwrap()[0].format,
            Format::Unknown("webp-q90".into())
        );
    }

    #[test]
    fn index_rejects_unsorted_ids_paths_and_bad_headers() {
        let unsorted = format_index(&[entry(5, "a"), entry(5, "b")]).unwrap();
        assert!(parse_index(&unsorted).is_err());
        assert!(parse_index("sg0-pack-index 1\n1\t2\torig\t../x\tn\n").is_err());
        assert!(parse_index("sg0-pack-index 1\n1\t2\torig\n").is_err());
        assert!(parse_index("sg0-pack-index 2\n").is_err());
        let mut tab = entry(1, "a\tb");
        tab.name = "a\tb".into();
        assert!(format_index(&[tab]).is_err());
    }

    #[test]
    fn manifest_round_trips_and_rejects_paths_out_of_the_pack() {
        let manifest = Manifest {
            archives: vec![
                ArchiveIndex {
                    archive: "bg".into(),
                    index: "bg/index-0123abcd.txt".into(),
                },
                ArchiveIndex {
                    archive: "script".into(),
                    index: "script/index-base.txt".into(),
                },
            ],
            languages: vec![
                LanguageOverlay {
                    code: "en".into(),
                    label: "ENGLISH".into(),
                    overrides: vec![ArchiveIndex {
                        archive: "script".into(),
                        index: "script/index-en.txt".into(),
                    }],
                },
                LanguageOverlay {
                    code: "fr".into(),
                    label: "FRANÇAIS".into(),
                    overrides: vec![ArchiveIndex {
                        archive: "script".into(),
                        index: "script/index-fr.txt".into(),
                    }],
                },
            ],
        };
        let parsed = parse_manifest(&format_manifest(&manifest)).unwrap();
        assert_eq!(parsed, manifest);
        assert_eq!(
            parsed.lookup_index(Some("en"), Archive::SCRIPT).unwrap(),
            "script/index-en.txt"
        );
        assert_eq!(
            parsed.lookup_index(Some("en"), Archive::BG).unwrap(),
            "bg/index-0123abcd.txt",
            "non-overridden archive falls back to base"
        );
        assert_eq!(
            parsed.lookup_index(None, Archive::SCRIPT).unwrap(),
            "script/index-base.txt"
        );
        assert!(parse_manifest("sg0-pack 1\nbg ../index.txt\n").is_err());
        assert!(parse_manifest("sg0-pack 1\nbg /etc/passwd\n").is_err());
        assert!(parse_manifest("sg0-pack 1\nlang.en.script ../evil.txt\n").is_err());
        assert!(parse_manifest("hello\n").is_err());
    }
}
