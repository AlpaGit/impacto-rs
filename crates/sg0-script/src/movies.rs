//! Frame counts of the movies, from their Bink 2 headers: the headless player "watches" a
//! movie by jumping to its last frame, which is what the scripts wait for.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub struct Movies {
    /// Files of `movie/1920x1080`, in name order: a movie id is an index in this list.
    files: Vec<PathBuf>,
}

impl Movies {
    pub fn open(usrdir: &Path) -> Result<Self> {
        let dir = usrdir.join("movie").join("1920x1080");
        let mut files: Vec<PathBuf> = fs::read_dir(&dir)
            .with_context(|| format!("cannot list {}", dir.display()))?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<std::io::Result<_>>()?;
        // Byte order of the names, as the engine's directory listing.
        files.sort();
        Ok(Self { files })
    }

    /// Frames in movie `id`.
    pub fn frames(&self, id: i32) -> Result<i32> {
        let path = usize::try_from(id)
            .ok()
            .and_then(|i| self.files.get(i))
            .with_context(|| format!("no movie {id}"))?;
        // Bink 2 header: "KB2" and a revision byte, the file size minus 8, the frame count.
        let mut header = [0u8; 12];
        File::open(path)
            .and_then(|mut f| f.read_exact(&mut header))
            .with_context(|| format!("cannot read {}", path.display()))?;
        if &header[..3] != b"KB2" {
            bail!("{} is not a Bink 2 movie", path.display());
        }
        let frames = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
        i32::try_from(frames).with_context(|| format!("{}: bad frame count", path.display()))
    }
}
