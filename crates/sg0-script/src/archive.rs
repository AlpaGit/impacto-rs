//! Scripts read from `script.mpk`.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result};
use impacto_io::{FileId, MpkArchive};
use impacto_vm::{Script, ScriptId, ScriptSource};

pub struct Scripts {
    mpk: MpkArchive<BufReader<File>>,
}

impl Scripts {
    pub fn open(usrdir: &Path) -> Result<Self> {
        let path = usrdir.join("script.mpk");
        let file = File::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
        let mpk = MpkArchive::open(BufReader::new(file))
            .with_context(|| format!("invalid archive {}", path.display()))?;
        Ok(Self { mpk })
    }

    /// Ids of every script, in archive order.
    pub fn ids(&self) -> Vec<ScriptId> {
        self.mpk
            .entries()
            .iter()
            .map(|e| ScriptId(e.id.0))
            .collect()
    }

    /// Finds a script by file name (with or without `.scx`) or by id.
    pub fn find(&self, name_or_id: &str) -> Option<ScriptId> {
        if let Ok(id) = name_or_id.parse::<u32>() {
            return self.mpk.find_by_id(FileId(id)).map(|_| ScriptId(id));
        }
        self.mpk
            .entries()
            .iter()
            .find(|e| {
                e.name.eq_ignore_ascii_case(name_or_id)
                    || e.name
                        .strip_suffix(".scx")
                        .is_some_and(|stem| stem.eq_ignore_ascii_case(name_or_id))
            })
            .map(|e| ScriptId(e.id.0))
    }

    pub fn name(&self, id: ScriptId) -> &str {
        self.mpk
            .find_by_id(FileId(id.0))
            .map_or("?", |i| self.mpk.entries()[i].name.as_str())
    }

    pub fn load(&mut self, id: ScriptId) -> Result<Script> {
        // A fresh buffer: the script owns its bytes for as long as it is loaded.
        let mut buf = Vec::new();
        self.read(id, &mut buf)?;
        Script::new(buf).with_context(|| format!("{} ({id})", self.name(id)))
    }
}

impl ScriptSource for Scripts {
    type Error = io::Error;

    fn read(&mut self, id: ScriptId, buf: &mut Vec<u8>) -> io::Result<()> {
        let index = self.mpk.find_by_id(FileId(id.0)).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("no {id} in script.mpk"))
        })?;
        self.mpk
            .open_entry(index)
            .map_err(io::Error::other)?
            .read_to_end(buf)?;
        Ok(())
    }
}
