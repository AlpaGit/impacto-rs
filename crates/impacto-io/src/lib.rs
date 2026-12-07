//! Reading the game data of MAGES. engine titles.
//!
//! Port of the `io` module of impacto (Committee of Zero), limited for now to what
//! STEINS;GATE 0 (Steam) needs.

pub mod mpk;

pub use mpk::{Compression, EntryReader, FileId, MpkArchive, MpkEntry, MpkError};
