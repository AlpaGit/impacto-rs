//! Save data in a folder (PC and Android): one file per blob, named by its [`Key`]. The
//! files are a few kilobytes and written only when the scripts save, so the work is done at
//! once on the calling thread.

use std::collections::VecDeque;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{Context, Result};
use impacto_vm::save::SaveTime;

use super::clock;
use crate::storage::{Done, Job, Key, SaveStore};

pub struct DirStore {
    dir: PathBuf,
    done: VecDeque<Done>,
}

impl DirStore {
    /// Keeps the saves in `dir`, created at the first write.
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            done: VecDeque::new(),
        }
    }

    fn probe(&self) -> Result<bool> {
        let path = self.dir.join(Key::System.to_string());
        path.try_exists()
            .with_context(|| format!("cannot look for {}", path.display()))
    }

    fn read(&self) -> Result<Vec<(Key, Vec<u8>)>> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| format!("cannot list {}", self.dir.display()));
            }
        };
        let mut blobs = Vec::new();
        for entry in entries {
            let entry = entry.with_context(|| format!("cannot list {}", self.dir.display()))?;
            // Other files (a write cut short, anything the player put there) are not ours.
            let Some(key) = entry.file_name().to_str().and_then(Key::parse) else {
                continue;
            };
            let path = entry.path();
            let bytes =
                fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            blobs.push((key, bytes));
        }
        Ok(blobs)
    }

    /// Each blob goes to a temporary file first, then replaces the old one: a crash midway
    /// leaves the previous save whole.
    fn write(&self, blobs: Vec<(Key, Option<Vec<u8>>)>) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("cannot create {}", self.dir.display()))?;
        for (key, bytes) in blobs {
            let path = self.dir.join(key.to_string());
            match bytes {
                Some(bytes) => {
                    let temp = path.with_extension("tmp");
                    fs::write(&temp, bytes)
                        .with_context(|| format!("cannot write {}", temp.display()))?;
                    fs::rename(&temp, &path)
                        .with_context(|| format!("cannot replace {}", path.display()))?;
                }
                None => match fs::remove_file(&path) {
                    Err(error) if error.kind() != ErrorKind::NotFound => {
                        return Err(error)
                            .with_context(|| format!("cannot delete {}", path.display()));
                    }
                    _ => {}
                },
            }
        }
        Ok(())
    }
}

impl SaveStore for DirStore {
    fn start(&mut self, job: Job) {
        let done = match job {
            Job::Probe => Done::Probe(self.probe()),
            Job::Read => Done::Read(self.read()),
            Job::Write(blobs) => Done::Write(self.write(blobs)),
            Job::Keep(blobs) => Done::Kept(self.write(blobs)),
        };
        self.done.push_back(done);
    }

    fn poll(&mut self) -> Option<Done> {
        self.done.pop_front()
    }

    fn now(&self) -> SaveTime {
        clock::local_time()
    }
}

#[cfg(test)]
mod tests {
    use impacto_vm::save::SaveKind;

    use super::*;

    fn store(name: &str) -> DirStore {
        let dir = std::env::temp_dir().join(format!("sg0-dir-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        DirStore::new(dir)
    }

    fn run(store: &mut DirStore, job: Job) -> Done {
        store.start(job);
        store.poll().unwrap()
    }

    #[test]
    fn a_new_folder_has_no_save_data() {
        let mut store = store("empty");
        assert!(matches!(
            run(&mut store, Job::Probe),
            Done::Probe(Ok(false))
        ));
        assert!(matches!(run(&mut store, Job::Read), Done::Read(Ok(b)) if b.is_empty()));
    }

    #[test]
    fn written_blobs_read_back_and_deleted_ones_go() {
        let mut store = store("roundtrip");
        let slot = Key::Slot(SaveKind::Quick, 3);
        let write = Job::Write(vec![(Key::System, Some(vec![1, 2])), (slot, Some(vec![3]))]);
        assert!(matches!(run(&mut store, write), Done::Write(Ok(()))));
        assert!(matches!(run(&mut store, Job::Probe), Done::Probe(Ok(true))));
        let Done::Read(Ok(mut blobs)) = run(&mut store, Job::Read) else {
            panic!("read failed");
        };
        blobs.sort_by_key(|(key, _)| key.to_string());
        assert_eq!(blobs, [(slot, vec![3]), (Key::System, vec![1, 2])]);

        let delete = Job::Write(vec![(slot, None)]);
        assert!(matches!(run(&mut store, delete), Done::Write(Ok(()))));
        let Done::Read(Ok(blobs)) = run(&mut store, Job::Read) else {
            panic!("read failed");
        };
        assert_eq!(blobs, [(Key::System, vec![1, 2])]);
        let _ = fs::remove_dir_all(&store.dir);
    }
}
