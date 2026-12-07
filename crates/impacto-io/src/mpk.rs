//! MPK archives, version 2.0 (port of impacto's `MpkArchive`).
//!
//! Layout: a 0x40-byte header (magic `MPK\0`, minor and major version as little-endian
//! `u16`, file count as `u32`), then at 0x40 a table of contents of 0x100-byte entries:
//! compression (`u32`), id (`u32`), offset, compressed size and size (`u64` each), and a
//! NUL-terminated name in 224 bytes. All integers are little-endian. An entry with offset 0
//! ends the table, as in impacto.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::{self, Read, Seek, SeekFrom};

use flate2::read::ZlibDecoder;

const MAGIC: [u8; 4] = *b"MPK\0";
const TOC_OFFSET: u64 = 0x40;
const ENTRY_LEN: usize = 0x100;
const NAME_OFFSET: usize = 0x20;

/// Id of a file inside one archive; the engine's scripts refer to files by id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Zlib,
    /// A type impacto does not know either; kept so the entry stays listed, refused on open.
    Unknown(u32),
}

impl From<u32> for Compression {
    fn from(raw: u32) -> Self {
        match raw {
            0 => Self::None,
            1 => Self::Zlib,
            other => Self::Unknown(other),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct MpkEntry {
    pub id: FileId,
    pub name: String,
    pub compression: Compression,
    /// Start of the data, from the beginning of the archive.
    pub offset: u64,
    /// Bytes the data takes in the archive.
    pub stored_size: u64,
    /// Bytes once decompressed.
    pub size: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum MpkError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("not an MPK archive")]
    BadMagic,
    #[error("unsupported MPK version {major}.{minor} (only 2.0 is supported)")]
    UnsupportedVersion { major: u16, minor: u16 },
    #[error("the header announces {count} files, more than the archive can hold")]
    BadFileCount { count: u32 },
    #[error("entry {index}: the name is not NUL-terminated valid UTF-8")]
    BadName { index: u32 },
    #[error(
        "file {name:?}: its data ({offset} + {len} bytes) goes past the end of the archive ({archive_len} bytes)"
    )]
    OutOfBounds {
        name: String,
        offset: u64,
        len: u64,
        archive_len: u64,
    },
    #[error(
        "file {name:?}: stored uncompressed but its stored size {stored_size} differs from its size {size}"
    )]
    StoredSizeMismatch {
        name: String,
        stored_size: u64,
        size: u64,
    },
    #[error("duplicate file id {}", .0.0)]
    DuplicateId(FileId),
    #[error("duplicate file name {0:?}")]
    DuplicateName(String),
    #[error("file {name:?}: unknown compression type {raw}")]
    UnknownCompression { name: String, raw: u32 },
    #[error("file {name:?} is too large to be loaded in memory ({size} bytes)")]
    TooLarge { name: String, size: u64 },
}

/// An opened MPK archive: the table of contents is read once, file data is read on demand.
pub struct MpkArchive<R> {
    reader: R,
    entries: Vec<MpkEntry>,
    by_id: HashMap<FileId, usize>,
    by_name: HashMap<String, usize>,
}

impl<R: Read + Seek> MpkArchive<R> {
    /// Reads the header and the table of contents, and checks every entry against the
    /// archive's length.
    ///
    /// # Errors
    /// Any I/O error, or an [`MpkError`] describing what in the archive is invalid.
    pub fn open(mut reader: R) -> Result<Self, MpkError> {
        let archive_len = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;

        let mut header = [0u8; 12];
        reader.read_exact(&mut header)?;
        if header[0..4] != MAGIC {
            return Err(MpkError::BadMagic);
        }
        let minor = u16::from_le_bytes([header[4], header[5]]);
        let major = u16::from_le_bytes([header[6], header[7]]);
        if (major, minor) != (2, 0) {
            return Err(MpkError::UnsupportedVersion { major, minor });
        }
        let count = u32_at(&header, 8);

        // Checked before allocating, so a corrupt count cannot ask for gigabytes.
        let toc_len = u64::from(count) * ENTRY_LEN as u64;
        if toc_len > archive_len.saturating_sub(TOC_OFFSET) {
            return Err(MpkError::BadFileCount { count });
        }
        let mut toc =
            vec![0u8; usize::try_from(toc_len).map_err(|_| MpkError::BadFileCount { count })?];
        reader.seek(SeekFrom::Start(TOC_OFFSET))?;
        reader.read_exact(&mut toc)?;

        let mut entries = Vec::with_capacity(toc.len() / ENTRY_LEN);
        let mut by_id = HashMap::with_capacity(entries.capacity());
        let mut by_name = HashMap::with_capacity(entries.capacity());
        for (index, raw) in (0u32..).zip(toc.chunks_exact(ENTRY_LEN)) {
            let offset = u64_at(raw, 8);
            if offset == 0 {
                break;
            }
            let entry = MpkEntry {
                compression: Compression::from(u32_at(raw, 0)),
                id: FileId(u32_at(raw, 4)),
                offset,
                stored_size: u64_at(raw, 16),
                size: u64_at(raw, 24),
                name: parse_name(&raw[NAME_OFFSET..]).ok_or(MpkError::BadName { index })?,
            };
            entry.check(archive_len)?;

            let position = entries.len();
            match by_id.entry(entry.id) {
                Entry::Occupied(_) => return Err(MpkError::DuplicateId(entry.id)),
                Entry::Vacant(slot) => slot.insert(position),
            };
            match by_name.entry(entry.name.clone()) {
                Entry::Occupied(slot) => return Err(MpkError::DuplicateName(slot.key().clone())),
                // The map owns its own copy of the name: built once at load, and borrowing
                // from `entries` would make the archive self-referential.
                Entry::Vacant(slot) => slot.insert(position),
            };
            entries.push(entry);
        }

        Ok(Self {
            reader,
            entries,
            by_id,
            by_name,
        })
    }

    /// The files in table-of-contents order.
    pub fn entries(&self) -> &[MpkEntry] {
        &self.entries
    }

    pub fn find_by_id(&self, id: FileId) -> Option<usize> {
        self.by_id.get(&id).copied()
    }

    pub fn find_by_name(&self, name: &str) -> Option<usize> {
        self.by_name.get(name).copied()
    }

    /// Streams the decompressed content of the entry at `index` (from [`Self::entries`]).
    /// The reader fails with [`io::ErrorKind::InvalidData`] if the data is shorter or
    /// longer than the entry's declared size.
    ///
    /// # Errors
    /// An unknown compression type, or an I/O error while seeking to the data.
    ///
    /// # Panics
    /// If `index` is not an index of [`Self::entries`].
    pub fn open_entry(&mut self, index: usize) -> Result<EntryReader<'_, R>, MpkError> {
        let entry = &self.entries[index];
        let source = match entry.compression {
            Compression::None => Source::Stored,
            Compression::Zlib => Source::Zlib,
            Compression::Unknown(raw) => {
                return Err(MpkError::UnknownCompression {
                    name: entry.name.clone(),
                    raw,
                });
            }
        };
        let (offset, stored_size, size) = (entry.offset, entry.stored_size, entry.size);
        self.reader.seek(SeekFrom::Start(offset))?;
        let data = (&mut self.reader).take(stored_size);
        let inner = match source {
            Source::Stored => Inner::Stored(data),
            Source::Zlib => Inner::Zlib(ZlibDecoder::new(data)),
        };
        Ok(EntryReader {
            inner,
            remaining: size,
        })
    }

    /// Reads the whole decompressed content of the entry at `index`.
    ///
    /// # Errors
    /// As [`Self::open_entry`], plus a size that does not fit in memory and data that does
    /// not decompress to the declared size.
    ///
    /// # Panics
    /// If `index` is not an index of [`Self::entries`].
    pub fn read_entry(&mut self, index: usize) -> Result<Vec<u8>, MpkError> {
        let entry = &self.entries[index];
        let size = usize::try_from(entry.size).map_err(|_| MpkError::TooLarge {
            name: entry.name.clone(),
            size: entry.size,
        })?;
        let mut data = Vec::with_capacity(size);
        self.open_entry(index)?.read_to_end(&mut data)?;
        Ok(data)
    }
}

impl MpkEntry {
    fn check(&self, archive_len: u64) -> Result<(), MpkError> {
        let in_bounds = self
            .offset
            .checked_add(self.stored_size)
            .is_some_and(|end| end <= archive_len);
        if !in_bounds {
            return Err(MpkError::OutOfBounds {
                name: self.name.clone(),
                offset: self.offset,
                len: self.stored_size,
                archive_len,
            });
        }
        if self.compression == Compression::None && self.stored_size != self.size {
            return Err(MpkError::StoredSizeMismatch {
                name: self.name.clone(),
                stored_size: self.stored_size,
                size: self.size,
            });
        }
        Ok(())
    }
}

enum Source {
    Stored,
    Zlib,
}

enum Inner<'a, R> {
    Stored(io::Take<&'a mut R>),
    Zlib(ZlibDecoder<io::Take<&'a mut R>>),
}

/// Decompressed content of one entry; checks that it has exactly the declared size.
pub struct EntryReader<'a, R> {
    inner: Inner<'a, R>,
    remaining: u64,
}

impl<R: Read> Read for EntryReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = match &mut self.inner {
            Inner::Stored(data) => data.read(buf)?,
            Inner::Zlib(data) => data.read(buf)?,
        };
        if read == 0 {
            if self.remaining != 0 && !buf.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "MPK entry ends {} bytes before its declared size",
                        self.remaining
                    ),
                ));
            }
            return Ok(0);
        }
        // Lossless: usize is at most 64 bits on every supported target.
        let read_u64 = read as u64;
        if read_u64 > self.remaining {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "MPK entry decompresses to more than its declared size",
            ));
        }
        self.remaining -= read_u64;
        Ok(read)
    }
}

fn parse_name(raw: &[u8]) -> Option<String> {
    let end = raw.iter().position(|&b| b == 0)?;
    // Owned because the entry outlives the table-of-contents buffer it is parsed from.
    std::str::from_utf8(&raw[..end]).ok().map(str::to_owned)
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let mut le = [0u8; 4];
    le.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(le)
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut le = [0u8; 8];
    le.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(le)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression as Level;
    use flate2::write::ZlibEncoder;
    use std::io::{Cursor, Write};

    struct TestFile<'a> {
        id: u32,
        name: &'a str,
        data: &'a [u8],
        zlib: bool,
    }

    /// Builds an archive the way the games' archives are laid out; `size_delta` changes the
    /// declared size of every file, to fake a corrupt table of contents.
    fn build(files: &[TestFile], size_delta: i64) -> Vec<u8> {
        let count = u32::try_from(files.len()).unwrap();
        let mut out = vec![0u8; TOC_OFFSET as usize + files.len() * ENTRY_LEN];
        out[0..4].copy_from_slice(&MAGIC);
        out[6..8].copy_from_slice(&2u16.to_le_bytes());
        out[8..12].copy_from_slice(&count.to_le_bytes());
        for (i, file) in files.iter().enumerate() {
            let payload = if file.zlib {
                let mut enc = ZlibEncoder::new(Vec::new(), Level::default());
                enc.write_all(file.data).unwrap();
                enc.finish().unwrap()
            } else {
                file.data.to_vec()
            };
            let offset = out.len() as u64;
            let size = (file.data.len() as i64 + size_delta) as u64;
            let stored = if file.zlib {
                payload.len() as u64
            } else {
                size
            };
            let e = TOC_OFFSET as usize + i * ENTRY_LEN;
            out[e..e + 4].copy_from_slice(&u32::from(file.zlib).to_le_bytes());
            out[e + 4..e + 8].copy_from_slice(&file.id.to_le_bytes());
            out[e + 8..e + 16].copy_from_slice(&offset.to_le_bytes());
            out[e + 16..e + 24].copy_from_slice(&stored.to_le_bytes());
            out[e + 24..e + 32].copy_from_slice(&size.to_le_bytes());
            out[e + 32..e + 32 + file.name.len()].copy_from_slice(file.name.as_bytes());
            out.extend_from_slice(&payload);
        }
        out
    }

    fn sample(size_delta: i64) -> Vec<u8> {
        build(
            &[
                TestFile {
                    id: 0,
                    name: "_phone.scx",
                    data: b"stored bytes",
                    zlib: false,
                },
                TestFile {
                    id: 7,
                    name: "bg001.png",
                    data: &[42u8; 5000],
                    zlib: true,
                },
            ],
            size_delta,
        )
    }

    #[test]
    fn lists_and_reads_stored_and_zlib_files() {
        let mut mpk = MpkArchive::open(Cursor::new(sample(0))).unwrap();
        let names: Vec<_> = mpk.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["_phone.scx", "bg001.png"]);
        assert_eq!(mpk.entries()[1].compression, Compression::Zlib);

        let stored = mpk.find_by_name("_phone.scx").unwrap();
        assert_eq!(mpk.read_entry(stored).unwrap(), b"stored bytes");
        let zlib = mpk.find_by_id(FileId(7)).unwrap();
        assert_eq!(mpk.read_entry(zlib).unwrap(), [42u8; 5000]);
        assert_eq!(mpk.find_by_id(FileId(3)), None);
    }

    #[test]
    fn rejects_other_formats_and_versions() {
        assert!(matches!(
            MpkArchive::open(Cursor::new(vec![0u8; 0x40])),
            Err(MpkError::BadMagic)
        ));
        let mut v1 = sample(0);
        v1[6] = 1;
        assert!(matches!(
            MpkArchive::open(Cursor::new(v1)),
            Err(MpkError::UnsupportedVersion { major: 1, minor: 0 })
        ));
    }

    #[test]
    fn rejects_a_file_count_larger_than_the_archive() {
        let mut bad = sample(0);
        bad[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(
            MpkArchive::open(Cursor::new(bad)),
            Err(MpkError::BadFileCount { .. })
        ));
    }

    #[test]
    fn rejects_data_past_the_end() {
        let mut truncated = sample(0);
        truncated.truncate(truncated.len() - 1);
        assert!(matches!(
            MpkArchive::open(Cursor::new(truncated)),
            Err(MpkError::OutOfBounds { .. })
        ));
    }

    #[test]
    fn rejects_duplicate_ids() {
        let bytes = build(
            &[
                TestFile {
                    id: 1,
                    name: "a",
                    data: b"a",
                    zlib: false,
                },
                TestFile {
                    id: 1,
                    name: "b",
                    data: b"b",
                    zlib: false,
                },
            ],
            0,
        );
        assert!(matches!(
            MpkArchive::open(Cursor::new(bytes)),
            Err(MpkError::DuplicateId(FileId(1)))
        ));
    }

    #[test]
    fn fails_when_zlib_data_is_shorter_or_longer_than_declared() {
        for delta in [1, -1] {
            let bytes = build(
                &[TestFile {
                    id: 0,
                    name: "z",
                    data: &[9u8; 300],
                    zlib: true,
                }],
                delta,
            );
            let mut mpk = MpkArchive::open(Cursor::new(bytes)).unwrap();
            match mpk.read_entry(0) {
                Err(MpkError::Io(err)) => assert_eq!(err.kind(), io::ErrorKind::InvalidData),
                other => panic!("size delta {delta}: expected InvalidData, got {other:?}"),
            }
        }
    }

    #[test]
    fn keeps_unknown_compression_listed_but_refuses_to_open_it() {
        let mut bytes = sample(0);
        bytes[TOC_OFFSET as usize] = 5;
        let mut mpk = MpkArchive::open(Cursor::new(bytes)).unwrap();
        assert_eq!(mpk.entries()[0].compression, Compression::Unknown(5));
        assert!(matches!(
            mpk.open_entry(0),
            Err(MpkError::UnknownCompression { raw: 5, .. })
        ));
    }

    #[test]
    fn stops_at_an_entry_with_offset_zero() {
        let mut bytes = sample(0);
        let second = TOC_OFFSET as usize + ENTRY_LEN;
        bytes[second + 8..second + 16].fill(0);
        let mpk = MpkArchive::open(Cursor::new(bytes)).unwrap();
        assert_eq!(mpk.entries().len(), 1);
    }
}
