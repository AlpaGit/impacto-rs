//! The `.mpk` files of a local `USRDIR` (PC and Android).

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::PathBuf;

use anyhow::{Context, Result};
use impacto_io::MpkArchive;

use super::{Archive, EntryInfo, FileId, Source};

type Mpk = MpkArchive<BufReader<File>>;

/// Opens each archive on first use and keeps it open. Lives on the loader thread: reads are
/// synchronous, their futures complete at once.
pub struct FileSource {
    usrdir: PathBuf,
    // A RefCell: the trait reads through `&self`, and only the loader thread touches it.
    archives: RefCell<HashMap<Archive, Mpk>>,
}

impl FileSource {
    pub fn new(usrdir: PathBuf) -> Self {
        Self {
            usrdir,
            archives: RefCell::new(HashMap::new()),
        }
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
                let path = self.usrdir.join(format!("{}.mpk", archive.0));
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

impl Source for FileSource {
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
