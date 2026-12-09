//! Reads a ZIP archive from a source that seeks: the central directory
//! first, then one entry at a time, so a large package is never held
//! whole. The entries, their checks, and the budget are `ZipArchive`'s.

use super::crc32::crc32;
use super::reader::{
    Entry, LOCAL_SIGNATURE, METHOD_DEFLATE, METHOD_STORED, ZipError, locate_directory,
    parse_directory, read_u16, read_u32,
};
use crate::converter::RewindableRead;
use crate::io::deflate::inflate;
use crate::limits::Budget;

/// The end of an archive that is read to find its directory: the record,
/// the longest comment, and the ZIP64 locator before them.
const TAIL: u64 = 22 + 0xFFFF + 20;
/// How much of the source is read at a step: entries that follow one
/// another in the file (a package's streams do) share a read.
const WINDOW: usize = 1 << 18;

pub struct SeekArchive<'r> {
    source: &'r mut dyn RewindableRead,
    length: u64,
    entries: Vec<Entry>,
    /// What the entries read may still inflate to, all together.
    budget: Budget,
    /// Bytes of the source from `window_start`, kept from the last read.
    window: Vec<u8>,
    window_start: u64,
}

fn truncated(what: &'static str) -> ZipError {
    ZipError::Truncated { what }
}

impl<'r> SeekArchive<'r> {
    /// Reads the central directory of the archive `source` holds in
    /// `length` bytes.
    pub fn open(
        source: &'r mut dyn RewindableRead,
        length: u64,
    ) -> Result<SeekArchive<'r>, ZipError> {
        let mut archive = SeekArchive {
            source,
            length,
            entries: Vec::new(),
            budget: Budget::default(),
            window: Vec::new(),
            window_start: 0,
        };
        let tail_start = length.saturating_sub(TAIL);
        let mut tail = Vec::new();
        archive.read_at(tail_start, (length - tail_start) as usize, &mut tail)?;
        let mut record = |at: u64| {
            let mut record = Vec::new();
            archive.read_at(at, 56, &mut record)?;
            Ok(record)
        };
        let (eocd, directory_offset, entry_count) = locate_directory(&tail, &mut record)?;
        // The directory runs to the end record at the latest.
        let directory_end = tail_start + eocd as u64;
        let directory_length = directory_end
            .checked_sub(directory_offset)
            .ok_or(truncated("central directory"))?;
        let mut directory = Vec::new();
        archive.read_at(directory_offset, directory_length as usize, &mut directory)?;
        archive.entries = parse_directory(&directory, 0, entry_count)?;
        Ok(archive)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Replaces `out` with `length` bytes of the source from `offset`.
    fn read_at(&mut self, offset: u64, length: usize, out: &mut Vec<u8>) -> Result<(), ZipError> {
        let end = offset
            .checked_add(length as u64)
            .filter(|end| *end <= self.length)
            .ok_or(truncated("entry data"))?;
        out.clear();
        let held = self.window_start + self.window.len() as u64;
        if offset >= self.window_start && end <= held {
            let start = (offset - self.window_start) as usize;
            out.extend_from_slice(&self.window[start..start + length]);
            return Ok(());
        }
        let failed = |_| truncated("entry data");
        self.source.seek_to(offset).map_err(failed)?;
        if length >= WINDOW {
            out.resize(length, 0);
            return self.source.read_exact(out).map_err(failed);
        }
        let take = (self.length - offset).min(WINDOW as u64) as usize;
        self.window.resize(take, 0);
        self.window_start = offset;
        if let Err(error) = self.source.read_exact(&mut self.window) {
            self.window.clear();
            return Err(failed(error));
        }
        out.extend_from_slice(&self.window[..length]);
        Ok(())
    }

    /// Hands the contents of the entry at `index` to `each` a piece at a
    /// time, until it says to stop: a stored entry, as a package's are,
    /// is never held whole. Charged to the budget, and checked against
    /// the entry's checksum when read to its end.
    pub fn read_pieces(
        &mut self,
        index: usize,
        each: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), ZipError> {
        let entry = self.entries.get(index).ok_or(truncated("entry"))?;
        if entry.method != METHOD_STORED || entry.flags & 1 != 0 {
            let mut whole = Vec::new();
            self.read(index, true, &mut whole)?;
            each(&whole);
            return Ok(());
        }
        let (name, size) = (entry.name.clone(), entry.compressed_size);
        let (header, expected_crc) = (entry.local_header_offset, entry.crc32);
        if size != entry.uncompressed_size {
            return Err(ZipError::BadData { name });
        }
        if self.budget.take(size).is_err() {
            return Err(ZipError::TooLarge { name });
        }
        let mut start = self.data_start(header)?;
        let end = start.checked_add(size).ok_or(truncated("entry data"))?;
        let mut piece = Vec::new();
        let mut crc = 0u32;
        while start < end {
            let length = (end - start).min(WINDOW as u64 / 2) as usize;
            self.read_at(start, length, &mut piece)?;
            crc = super::crc32::crc32_update(crc, &piece);
            start += length as u64;
            if !each(&piece) {
                return Ok(());
            }
        }
        if crc != expected_crc {
            return Err(ZipError::BadData { name });
        }
        Ok(())
    }

    /// Where the data of the entry whose local header is at `header`
    /// starts.
    fn data_start(&mut self, header: u64) -> Result<u64, ZipError> {
        let mut record = Vec::new();
        self.read_at(header, 30, &mut record)?;
        if read_u32(&record, 0)? != LOCAL_SIGNATURE {
            return Err(ZipError::BadSignature {
                what: "local file header",
                offset: header as usize,
            });
        }
        let name_length = u64::from(read_u16(&record, 26)?);
        let extra_length = u64::from(read_u16(&record, 28)?);
        Ok(header + 30 + name_length + extra_length)
    }

    /// Replaces `out` with the contents of the entry at `index`, charged
    /// to the budget; `verify` checks them against the entry's checksum
    /// (a second read of an entry need not).
    pub fn read(&mut self, index: usize, verify: bool, out: &mut Vec<u8>) -> Result<(), ZipError> {
        let entry = self.entries.get(index).ok_or(truncated("entry"))?;
        let (name, method, flags) = (entry.name.clone(), entry.method, entry.flags);
        let (compressed, uncompressed) = (entry.compressed_size, entry.uncompressed_size);
        let (header, expected_crc) = (entry.local_header_offset, entry.crc32);
        if flags & 1 != 0 {
            return Err(ZipError::Encrypted { name });
        }
        if method != METHOD_STORED && method != METHOD_DEFLATE {
            return Err(ZipError::UnsupportedMethod { name, method });
        }
        if self.budget.take(uncompressed).is_err() {
            return Err(ZipError::TooLarge { name });
        }
        let compressed = usize::try_from(compressed).map_err(|_| truncated("entry data"))?;
        let data_start = self.data_start(header)?;
        if method == METHOD_STORED {
            self.read_at(data_start, compressed, out)?;
        } else {
            let mut data = Vec::new();
            self.read_at(data_start, compressed, &mut data)?;
            out.clear();
            let inflated = inflate(&data, out, uncompressed as usize);
            if let Err(error) = inflated {
                return Err(ZipError::Inflate { name, error });
            }
        }
        if out.len() as u64 != uncompressed || (verify && crc32(out) != expected_crc) {
            return Err(ZipError::BadData { name });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::zip::{ZipArchive, ZipWriter};
    use std::io::Cursor;

    #[test]
    fn entries_read_one_at_a_time_match_the_archive_in_memory() {
        let mut zip = ZipWriter::new(Vec::new());
        let large: Vec<u8> = (0..(WINDOW * 2 + 17)).map(|index| index as u8).collect();
        zip.add("stored.bin", b"hello").unwrap();
        zip.add_deflated("deflated.txt", &b"abc".repeat(5000))
            .unwrap();
        zip.add("large.bin", &large).unwrap();
        zip.add("last.bin", b"end").unwrap();
        let bytes = zip.finish().unwrap();
        let whole = ZipArchive::parse(&bytes).unwrap();
        let mut source = Cursor::new(&bytes);
        let mut archive = SeekArchive::open(&mut source, bytes.len() as u64).unwrap();
        assert_eq!(archive.entries(), whole.entries());
        let mut out = Vec::new();
        // Out of order, and twice: the window serves what it holds.
        for index in [3usize, 0, 1, 2, 0, 3] {
            archive.read(index, true, &mut out).unwrap();
            let expected = whole.contents(&whole.entries()[index]).unwrap();
            assert_eq!(out, expected.as_ref(), "entry {index}");
        }
        // A piece at a time, to the end or until told to stop.
        for index in 0..4 {
            let mut pieces = Vec::new();
            archive
                .read_pieces(index, &mut |piece| {
                    pieces.extend_from_slice(piece);
                    true
                })
                .unwrap();
            let expected = whole.contents(&whole.entries()[index]).unwrap();
            assert_eq!(pieces, expected.as_ref(), "entry {index}");
        }
        let mut count = 0;
        archive
            .read_pieces(2, &mut |_| {
                count += 1;
                false
            })
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn a_corrupt_entry_and_a_short_source_fail() {
        let mut zip = ZipWriter::new(Vec::new());
        zip.add("a.txt", b"hello").unwrap();
        let mut bytes = zip.finish().unwrap();
        let position = bytes
            .windows(5)
            .position(|window| window == b"hello")
            .unwrap();
        bytes[position] = b'j';
        let mut source = Cursor::new(&bytes);
        let mut archive = SeekArchive::open(&mut source, bytes.len() as u64).unwrap();
        let mut out = Vec::new();
        assert!(matches!(
            archive.read(0, true, &mut out),
            Err(ZipError::BadData { .. })
        ));
        archive.read(0, false, &mut out).unwrap();
        assert!(matches!(
            archive.read_pieces(0, &mut |_| true),
            Err(ZipError::BadData { .. })
        ));
        // Every read is charged: an entry read over and over stops.
        archive.budget = Budget::new(9);
        archive.read(0, false, &mut out).unwrap();
        assert!(matches!(
            archive.read(0, false, &mut out),
            Err(ZipError::TooLarge { .. })
        ));
        assert!(matches!(
            archive.read_pieces(0, &mut |_| true),
            Err(ZipError::TooLarge { .. })
        ));
        let mut source = Cursor::new(b"hello".to_vec());
        assert!(matches!(
            SeekArchive::open(&mut source, 5).err(),
            Some(ZipError::NotZip)
        ));
    }
}
