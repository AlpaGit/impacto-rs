//! The game's save data kept by the host: the system data and the 96 slots as the VM hands
//! them out ([`Vm::system_bytes`], [`Vm::slot_bytes`]), and the slots' thumbnails, one blob
//! each, in a folder on PC and Android and in IndexedDB on the web. The scripts ask for storage and wait for the answer
//! ([`StorageRequest`]); a store does the work, at once or later, and the app hands the
//! result back to the VM.

use std::fmt;

use anyhow::Result;
use impacto_vm::Vm;
use impacto_vm::save::{SLOTS, SaveKind, SaveTime, StorageRequest, StorageStatus};

/// A blob of save data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    System,
    Slot(SaveKind, u8),
    /// The slot's picture, which the host keeps (see `thumbnails`).
    Thumbnail(SaveKind, u8),
}

impl Key {
    /// The key named `name` ([`Key`]'s display), if it is one.
    pub fn parse(name: &str) -> Option<Self> {
        if name == "system" {
            return Some(Self::System);
        }
        let (thumbnail, name) = match name.strip_prefix("thumb-") {
            Some(name) => (true, name),
            None => (false, name),
        };
        let (kind, slot) = name.split_once('-')?;
        let kind = match kind {
            "normal" => SaveKind::Normal,
            "quick" => SaveKind::Quick,
            _ => return None,
        };
        let slot: u8 = slot.parse().ok()?;
        if usize::from(slot) >= SLOTS {
            return None;
        }
        Some(if thumbnail {
            Self::Thumbnail(kind, slot)
        } else {
            Self::Slot(kind, slot)
        })
    }
}

/// The name a store keeps the blob under: `system`, `normal-07`, `quick-12`,
/// `thumb-quick-12`.
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (prefix, kind, slot) = match *self {
            Self::System => return f.write_str("system"),
            Self::Slot(kind, slot) => ("", kind, slot),
            Self::Thumbnail(kind, slot) => ("thumb-", kind, slot),
        };
        let kind = match kind {
            SaveKind::Normal => "normal",
            SaveKind::Quick => "quick",
        };
        write!(f, "{prefix}{kind}-{slot:02}")
    }
}

/// What a store is asked to do.
#[derive(Debug)]
pub enum Job {
    /// Is there save data?
    Probe,
    /// Every blob stored.
    Read,
    /// Store these blobs; `None` deletes one. The bytes are copied out of the VM because a
    /// store may finish after the next frame.
    Write(Vec<(Key, Option<Vec<u8>>)>),
    /// The same for the host's own blobs (thumbnails): no script waits for it.
    Keep(Vec<(Key, Option<Vec<u8>>)>),
}

/// A finished [`Job`].
#[derive(Debug)]
pub enum Done {
    Probe(Result<bool>),
    Read(Result<Vec<(Key, Vec<u8>)>>),
    Write(Result<()>),
    Kept(Result<()>),
}

/// Where the platform keeps save data.
pub trait SaveStore {
    /// Starts `job`; its result comes out of [`Self::poll`], this frame or later.
    fn start(&mut self, job: Job);

    /// A finished job, if any.
    fn poll(&mut self) -> Option<Done>;

    /// The local date and time, stamped on the slots the scripts write.
    fn now(&self) -> SaveTime;
}

/// The VM's request turned into a job: a write takes the blobs that changed.
pub fn job(vm: &mut Vm, request: StorageRequest) -> Job {
    match request {
        StorageRequest::Probe => Job::Probe,
        StorageRequest::Read => Job::Read,
        StorageRequest::Write => {
            let dirty = vm.take_dirty();
            let mut blobs = Vec::new();
            if dirty.system {
                blobs.push((Key::System, Some(vm.system_bytes().to_vec())));
            }
            for kind in [SaveKind::Normal, SaveKind::Quick] {
                for slot in dirty.slots(kind) {
                    let bytes = vm.slot_bytes(kind, slot).map(<[u8]>::to_vec);
                    // INVARIANT: slots are below SLOTS = 48.
                    let slot = slot as u8;
                    if bytes.is_none() {
                        // An emptied slot loses its picture too.
                        blobs.push((Key::Thumbnail(kind, slot), None));
                    }
                    blobs.push((Key::Slot(kind, slot), bytes));
                }
            }
            Job::Write(blobs)
        }
    }
}

/// Hands a finished job back to the VM, which then answers the waiting script; gives back
/// the host's own blobs that were read (thumbnails).
pub fn finish(vm: &mut Vm, done: Done) -> Vec<(Key, Vec<u8>)> {
    let mut kept = Vec::new();
    let status = match done {
        Done::Probe(Ok(true)) | Done::Write(Ok(())) => StorageStatus::OK,
        Done::Probe(Ok(false)) => StorageStatus::NO_DATA,
        Done::Read(Ok(blobs)) => {
            for (key, bytes) in blobs {
                match key {
                    Key::System => vm.load_system_bytes(&bytes),
                    Key::Thumbnail(..) => kept.push((key, bytes)),
                    Key::Slot(kind, slot) => {
                        // The slot is then shown as damaged, as the game does.
                        if let Err(error) = vm.load_slot_bytes(kind, usize::from(slot), &bytes) {
                            tracing::warn!(%key, %error, "save slot refused");
                        }
                    }
                }
            }
            StorageStatus::OK
        }
        Done::Probe(Err(error)) | Done::Read(Err(error)) | Done::Write(Err(error)) => {
            tracing::warn!("save data: {error:#}");
            StorageStatus::FAILED
        }
        Done::Kept(result) => {
            if let Err(error) = result {
                tracing::warn!("save picture: {error:#}");
            }
            return kept;
        }
    };
    vm.storage_done(status);
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_read_back_from_their_names() {
        for key in [
            Key::System,
            Key::Slot(SaveKind::Normal, 0),
            Key::Slot(SaveKind::Quick, 47),
            Key::Thumbnail(SaveKind::Normal, 7),
        ] {
            assert_eq!(Key::parse(&key.to_string()), Some(key));
        }
    }

    #[test]
    fn other_names_are_not_keys() {
        for name in [
            "",
            "quick-48",
            "normal-x",
            "other-01",
            "system.tmp",
            "normal",
            "thumb-",
            "thumb-system",
        ] {
            assert_eq!(Key::parse(name), None, "{name}");
        }
    }
}
