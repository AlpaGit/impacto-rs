//! `.mpk` archives read by byte ranges, asynchronously: today the files of a folder picked in
//! the browser (`Blob.slice`), tomorrow `.mpk` files on a server through HTTP Range requests,
//! as one more [`RangeRead`].
//!
//! Only the table of contents is kept in memory; each entry is fetched on demand, then
//! decompressed by `impacto-io` from that fetched span.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom};
use std::rc::Rc;

use anyhow::{Context, Result, ensure};
use impacto_io::{Compression, MpkArchive};

use super::{Archive, EntryInfo, FileId, Source};

/// Header bytes read before the table of contents (see `impacto_io::mpk`).
const HEADER_LEN: u64 = 0x40;
const TOC_ENTRY_LEN: u64 = 0x100;

/// A file read by byte ranges.
pub trait RangeRead {
    /// Bytes in the file.
    fn size(&self) -> u64;

    /// The `len` bytes from `start`, written into `buf` (cleared first, capacity reused).
    fn read_range(
        &self,
        start: u64,
        len: u64,
        buf: Vec<u8>,
    ) -> impl Future<Output = Result<Vec<u8>>>;
}

/// The bytes fetched last; the archive's reader sees them at their place in the file.
struct Span {
    start: u64,
    data: Vec<u8>,
}

/// What `MpkArchive` reads: the whole file in appearance, only the current span in fact.
struct Window {
    // Shared with the source, which swaps in each entry's span before decoding it; one
    // thread (the Web Worker), hence Rc.
    span: Rc<RefCell<Span>>,
    len: u64,
    pos: u64,
}

impl Read for Window {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let span = self.span.borrow();
        let end = span.start + span.data.len() as u64;
        if self.pos >= self.len || buf.is_empty() {
            return Ok(0);
        }
        if self.pos < span.start || self.pos >= end {
            return Err(io::Error::other(
                "read outside the fetched part of the archive",
            ));
        }
        // Both below the span's length, which is a usize.
        let from = (self.pos - span.start) as usize;
        let n = buf.len().min(span.data.len() - from);
        buf[..n].copy_from_slice(&span.data[from..from + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Window {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let pos = match from {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(offset) => self.len.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.pos.checked_add_signed(offset),
        };
        self.pos = pos.ok_or_else(|| io::Error::other("seek before the start of the archive"))?;
        Ok(self.pos)
    }
}

struct Opened {
    mpk: MpkArchive<Window>,
    span: Rc<RefCell<Span>>,
}

/// The archives of a set of files read by ranges, opened on first use.
pub struct RangeSource<R> {
    files: HashMap<Archive, R>,
    opened: RefCell<HashMap<Archive, Opened>>,
    /// Output buffer of the last decompression, reused.
    spare: RefCell<Vec<u8>>,
}

impl<R: RangeRead> RangeSource<R> {
    pub fn new(files: HashMap<Archive, R>) -> Self {
        Self {
            files,
            opened: RefCell::new(HashMap::new()),
            spare: RefCell::new(Vec::new()),
        }
    }

    async fn ensure_open(&self, archive: Archive) -> Result<()> {
        if self.opened.borrow().contains_key(&archive) {
            return Ok(());
        }
        let file = self
            .files
            .get(&archive)
            .with_context(|| format!("{}.mpk is missing", archive.0))?;
        let len = file.size();
        let header = file.read_range(0, HEADER_LEN.min(len), Vec::new()).await?;
        ensure!(header.len() >= 12, "{}.mpk is too short", archive.0);
        let count = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
        // impacto-io checks the count against the length; this only bounds the fetch.
        let toc_end = (HEADER_LEN + u64::from(count) * TOC_ENTRY_LEN).min(len);
        let head = file.read_range(0, toc_end, header).await?;
        let span = Rc::new(RefCell::new(Span {
            start: 0,
            data: head,
        }));
        let window = Window {
            span: Rc::clone(&span),
            len,
            pos: 0,
        };
        let mpk = MpkArchive::open(window)
            .with_context(|| format!("invalid archive {}.mpk", archive.0))?;
        self.opened
            .borrow_mut()
            .insert(archive, Opened { mpk, span });
        Ok(())
    }
}

impl<R: RangeRead> Source for RangeSource<R> {
    async fn index(&self, archive: Archive) -> Result<Vec<EntryInfo>> {
        self.ensure_open(archive).await?;
        let opened = self.opened.borrow();
        // INVARIANT: ensure_open inserted it, and nothing removes entries.
        let mpk = &opened[&archive].mpk;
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
    }

    async fn read(&self, archive: Archive, id: FileId, buf: Vec<u8>) -> Result<Vec<u8>> {
        self.ensure_open(archive).await?;
        let (index, offset, stored_size, size, compression) = {
            let opened = self.opened.borrow();
            let mpk = &opened[&archive].mpk;
            let index = mpk
                .find_by_id(id)
                .with_context(|| format!("{}.mpk has no file {}", archive.0, id.0))?;
            let e = &mpk.entries()[index];
            (index, e.offset, e.stored_size, e.size, e.compression)
        };
        let file = &self.files[&archive];
        let bytes = file.read_range(offset, stored_size, buf).await?;
        ensure!(
            bytes.len() as u64 == stored_size,
            "file {} of {}.mpk is truncated",
            id.0,
            archive.0
        );
        if compression == Compression::None {
            // Stored as is: the fetched bytes are the content, no copy.
            return Ok(bytes);
        }
        let mut opened = self.opened.borrow_mut();
        let opened = opened
            .get_mut(&archive)
            .context("archive closed during a read")?;
        *opened.span.borrow_mut() = Span {
            start: offset,
            data: bytes,
        };
        let mut out = std::mem::take(&mut *self.spare.borrow_mut());
        out.clear();
        out.reserve(usize::try_from(size).unwrap_or(0));
        opened
            .mpk
            .open_entry(index)?
            .read_to_end(&mut out)
            .with_context(|| format!("cannot decompress file {} of {}.mpk", id.0, archive.0))?;
        *self.spare.borrow_mut() = std::mem::take(&mut opened.span.borrow_mut().data);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    impl RangeRead for Vec<u8> {
        fn size(&self) -> u64 {
            self.as_slice().len() as u64
        }

        async fn read_range(&self, start: u64, len: u64, mut buf: Vec<u8>) -> Result<Vec<u8>> {
            buf.clear();
            buf.extend_from_slice(&self[start as usize..(start + len) as usize]);
            Ok(buf)
        }
    }

    /// An MPK 2.0 archive with `(id, name, content, zlib)` entries.
    fn mpk(files: &[(u32, &str, &[u8], bool)]) -> Vec<u8> {
        let toc_end = HEADER_LEN as usize + files.len() * TOC_ENTRY_LEN as usize;
        let mut out = vec![0u8; toc_end];
        out[..4].copy_from_slice(b"MPK\0");
        out[6..8].copy_from_slice(&2u16.to_le_bytes());
        out[8..12].copy_from_slice(&(files.len() as u32).to_le_bytes());
        for (i, &(id, name, content, zlib)) in files.iter().enumerate() {
            let stored = if zlib {
                let mut e = flate2::write::ZlibEncoder::new(Vec::new(), Default::default());
                e.write_all(content).unwrap();
                e.finish().unwrap()
            } else {
                content.to_vec()
            };
            let at = HEADER_LEN as usize + i * TOC_ENTRY_LEN as usize;
            let toc = &mut out[at..at + TOC_ENTRY_LEN as usize];
            toc[0..4].copy_from_slice(&u32::from(zlib).to_le_bytes());
            toc[4..8].copy_from_slice(&id.to_le_bytes());
            toc[0x20..0x20 + name.len()].copy_from_slice(name.as_bytes());
            let data_at = out.len() as u64;
            let toc = &mut out[at..at + TOC_ENTRY_LEN as usize];
            toc[8..16].copy_from_slice(&data_at.to_le_bytes());
            toc[16..24].copy_from_slice(&(stored.len() as u64).to_le_bytes());
            toc[24..32].copy_from_slice(&(content.len() as u64).to_le_bytes());
            out.extend_from_slice(&stored);
        }
        out
    }

    fn source() -> RangeSource<Vec<u8>> {
        let archive = mpk(&[
            (9, "LATE.txt", b"stored as is", false),
            (
                2,
                "EARLY.png",
                b"compressed with zlib, compressed with zlib",
                true,
            ),
        ]);
        RangeSource::new(HashMap::from([(Archive::BG, archive)]))
    }

    #[test]
    fn index_is_sorted_by_id() {
        let entries = pollster::block_on(source().index(Archive::BG)).unwrap();
        let ids: Vec<(u32, &str, u64)> = entries
            .iter()
            .map(|e| (e.id.0, e.name.as_str(), e.size))
            .collect();
        assert_eq!(ids, [(2, "EARLY.png", 42), (9, "LATE.txt", 12)]);
    }

    #[test]
    fn reads_stored_and_compressed_entries() {
        let source = source();
        let read = |id| pollster::block_on(source.read(Archive::BG, FileId(id), Vec::new()));
        assert_eq!(read(9).unwrap(), b"stored as is");
        assert_eq!(
            read(2).unwrap(),
            b"compressed with zlib, compressed with zlib"
        );
        assert_eq!(read(9).unwrap(), b"stored as is");
        assert!(read(3).is_err());
    }

    #[test]
    fn missing_archive_is_an_error() {
        let source = RangeSource::<Vec<u8>>::new(HashMap::new());
        let error = pollster::block_on(source.index(Archive::BG)).unwrap_err();
        assert!(error.to_string().contains("bg.mpk"));
    }
}
