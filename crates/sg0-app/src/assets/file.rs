//! The `.mpk` files of a local `USRDIR` (PC and Android), with optional language overlay
//! folders under `USRDIR/lang/<code>/`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use impacto_io::MpkArchive;

use super::pack::{default_language_label, is_plain_name};
use super::{Archive, EntryInfo, FileId, LanguageInfo, Source};

/// Reserved code for the base `USRDIR/*.mpk` files when a single overlay folder exists under
/// `USRDIR/lang/` (or when `USRDIR/lang/base.txt` names the base language).
const BASE_CODE: &str = "default";

type Mpk = MpkArchive<BufReader<File>>;

/// Opens each archive on first use and keeps it open. Lives on the loader thread: reads are
/// synchronous, their futures complete at once.
pub struct FileSource {
    usrdir: PathBuf,
    /// Active overlay subfolder under `usrdir/lang/`, or `None` / `"default"` for base `.mpk`s.
    language: RefCell<Option<String>>,
    // A RefCell: the trait reads through `&self`, and only the loader thread touches it.
    archives: RefCell<HashMap<Archive, Mpk>>,
}

impl FileSource {
    pub fn new(usrdir: PathBuf) -> Self {
        Self {
            usrdir,
            language: RefCell::new(None),
            archives: RefCell::new(HashMap::new()),
        }
    }

    fn archive_path(&self, archive: Archive) -> PathBuf {
        let filename = format!("{}.mpk", archive.0);
        if let Some(code) = self.language.borrow().as_deref()
            && code != BASE_CODE
        {
            let overlay = self.usrdir.join("lang").join(code).join(&filename);
            if overlay.is_file() {
                return overlay;
            }
        }
        self.usrdir.join(filename)
    }

    fn with_archive<T>(
        &self,
        archive: Archive,
        f: impl FnOnce(&mut Mpk) -> Result<T>,
    ) -> Result<T> {
        let mut archives = self.archives.borrow_mut();
        let mpk = match archives.entry(archive) {
            std::collections::hash_map::Entry::Occupied(slot) => slot.into_mut(),
            std::collections::hash_map::Entry::Vacant(slot) => {
                let path = self.archive_path(archive);
                let file =
                    File::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
                slot.insert(
                    MpkArchive::open(BufReader::new(file))
                        .with_context(|| format!("invalid archive {}", path.display()))?,
                )
            }
        };
        f(mpk)
    }
}

/// Lists language overlay directories under `usrdir/lang/`. Each valid overlay is a subfolder
/// with a plain lowercase name containing at least one `.mpk` file (plus an optional `label.txt`).
fn scan_local_languages(usrdir: &Path) -> Vec<LanguageInfo> {
    let lang_dir = usrdir.join("lang");
    let Ok(entries) = fs::read_dir(&lang_dir) else {
        return Vec::new();
    };
    let mut overlays = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_ascii_lowercase) else {
            continue;
        };
        if !is_plain_name(&name) || name == BASE_CODE || !has_mpk(&path) {
            continue;
        }
        let label =
            read_label(&path.join("label.txt")).unwrap_or_else(|| default_language_label(&name));
        overlays.push(LanguageInfo { code: name, label });
    }
    if overlays.is_empty() {
        return overlays;
    }
    overlays.sort_unstable_by(|a, b| a.code.cmp(&b.code));
    // When there is a single overlay folder (or an explicit `lang/base.txt`), include the base
    // USRDIR so the user can switch between the installed base files and the overlay.
    let base_label = read_label(&lang_dir.join("base.txt"));
    if overlays.len() == 1 || base_label.is_some() {
        overlays.insert(
            0,
            LanguageInfo {
                code: BASE_CODE.to_owned(),
                label: base_label.unwrap_or_else(|| "ORIGINAL".to_owned()),
            },
        );
    }
    overlays
}

fn has_mpk(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let p = e.path();
        p.is_file()
            && p.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mpk"))
    })
}

fn read_label(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        None
    } else {
        Some(line.to_owned())
    }
}

impl Source for FileSource {
    async fn languages(&self) -> Result<Vec<LanguageInfo>> {
        Ok(scan_local_languages(&self.usrdir))
    }

    fn set_language(&self, code: Option<&str>) {
        // Owned: persists on the loader thread across archive reads.
        *self.language.borrow_mut() = code.map(str::to_owned);
        self.archives.borrow_mut().clear();
    }

    async fn index(&self, archive: Archive) -> Result<Vec<EntryInfo>> {
        self.with_archive(archive, |mpk| {
            // Built once per archive, handed to the engine.
            let mut entries: Vec<EntryInfo> = mpk
                .entries()
                .iter()
                .map(|e| EntryInfo {
                    id: e.id,
                    name: e.name.clone(),
                    size: e.size,
                })
                .collect();
            entries.sort_unstable_by_key(|e| e.id);
            Ok(entries)
        })
    }

    async fn read(&self, archive: Archive, id: FileId, mut buf: Vec<u8>) -> Result<Vec<u8>> {
        self.with_archive(archive, |mpk| {
            let index = mpk
                .find_by_id(id)
                .with_context(|| format!("{}.mpk has no file {}", archive.0, id.0))?;
            buf.clear();
            mpk.open_entry(index)?
                .read_to_end(&mut buf)
                .with_context(|| format!("cannot read file {} of {}.mpk", id.0, archive.0))?;
            Ok(buf)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("sg0-file-source-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn scans_local_language_overlays_and_resolves_paths() {
        let root = temp_dir("langs");
        fs::write(root.join("script.mpk"), b"base").unwrap();
        fs::write(root.join("bg.mpk"), b"bg").unwrap();

        let source = FileSource::new(root.clone());
        assert!(pollster::block_on(source.languages()).unwrap().is_empty());

        // One overlay folder: base USRDIR is included as "default" so the user can toggle.
        let en = root.join("lang").join("en");
        fs::create_dir_all(&en).unwrap();
        fs::write(en.join("script.mpk"), b"en").unwrap();
        let langs = pollster::block_on(source.languages()).unwrap();
        assert_eq!(
            langs,
            vec![
                LanguageInfo {
                    code: "default".into(),
                    label: "ORIGINAL".into(),
                },
                LanguageInfo {
                    code: "en".into(),
                    label: "ENGLISH".into(),
                },
            ]
        );

        source.set_language(Some("en"));
        assert_eq!(source.archive_path(Archive::SCRIPT), en.join("script.mpk"));
        assert_eq!(
            source.archive_path(Archive::BG),
            root.join("bg.mpk"),
            "non-overridden archive falls back to base USRDIR"
        );

        // Two overlay folders with custom label.txt: lists both overlays sorted by code.
        let fr = root.join("lang").join("fr");
        fs::create_dir_all(&fr).unwrap();
        fs::write(fr.join("script.mpk"), b"fr").unwrap();
        fs::write(fr.join("label.txt"), "FRANCAIS\n").unwrap();
        let langs = pollster::block_on(source.languages()).unwrap();
        assert_eq!(
            langs,
            vec![
                LanguageInfo {
                    code: "en".into(),
                    label: "ENGLISH".into(),
                },
                LanguageInfo {
                    code: "fr".into(),
                    label: "FRANCAIS".into(),
                },
            ]
        );

        let _ = fs::remove_dir_all(&root);
    }
}
