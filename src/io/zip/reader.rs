//! Reads a ZIP archive held in memory: the central directory first, then
//! any entry on demand. Handles stored and deflated entries and the ZIP64
//! extensions for sizes and offsets.

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;

use super::crc32::crc32;
use crate::io::deflate::inflate::PIECE;
use crate::io::deflate::{InflateError, inflate};
use crate::limits::{Budget, LimitError};

const EOCD_SIGNATURE: u32 = 0x0605_4B50;
const EOCD64_LOCATOR_SIGNATURE: u32 = 0x0706_4B50;
const EOCD64_SIGNATURE: u32 = 0x0606_4B50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4B50;
pub(super) const LOCAL_SIGNATURE: u32 = 0x0403_4B50;
pub(super) const METHOD_STORED: u16 = 0;
pub(super) const METHOD_DEFLATE: u16 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZipError {
    /// No end-of-central-directory record: not a ZIP file.
    NotZip,
    /// A record extends past the end of the data.
    Truncated {
        what: &'static str,
    },
    /// A signature that is not what the structure requires.
    BadSignature {
        what: &'static str,
        offset: usize,
    },
    /// A compression method other than stored or deflate.
    UnsupportedMethod {
        name: String,
        method: u16,
    },
    /// Encrypted entry.
    Encrypted {
        name: String,
    },
    /// Checksum or size of the inflated data did not match the directory.
    BadData {
        name: String,
    },
    /// The archive's entries together inflate past the budget.
    TooLarge {
        name: String,
    },
    Inflate {
        name: String,
        error: InflateError,
    },
}

impl fmt::Display for ZipError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ZipError::NotZip => write!(formatter, "not a ZIP archive"),
            ZipError::Truncated { what } => write!(formatter, "ZIP {what} is truncated"),
            ZipError::BadSignature { what, offset } => {
                write!(formatter, "ZIP {what} at byte {offset} has a bad signature")
            }
            ZipError::UnsupportedMethod { name, method } => {
                write!(
                    formatter,
                    "ZIP entry {name:?} uses unsupported compression method {method}"
                )
            }
            ZipError::Encrypted { name } => write!(formatter, "ZIP entry {name:?} is encrypted"),
            ZipError::BadData { name } => {
                write!(formatter, "ZIP entry {name:?} failed its checksum")
            }
            ZipError::Inflate { name, error } => write!(formatter, "ZIP entry {name:?}: {error}"),
            ZipError::TooLarge { name } => {
                write!(formatter, "ZIP entry {name:?}: {}", LimitError::OverBudget)
            }
        }
    }
}

impl std::error::Error for ZipError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub method: u16,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub crc32: u32,
    pub flags: u16,
    pub(super) local_header_offset: u64,
}

impl Entry {
    pub fn is_directory(&self) -> bool {
        self.name.ends_with('/')
    }
}

pub struct ZipArchive<'a> {
    bytes: &'a [u8],
    entries: Vec<Entry>,
    /// What the entries read may still inflate to, all together: a
    /// package of bombs, or one entry read many times, stops here.
    budget: Cell<Budget>,
}

impl<'a> ZipArchive<'a> {
    /// Parses the central directory of an archive held in `bytes`.
    pub fn parse(bytes: &'a [u8]) -> Result<ZipArchive<'a>, ZipError> {
        let mut record = |at: u64| {
            let at = usize::try_from(at).unwrap_or(usize::MAX);
            slice(bytes, at, 56, "record").map(<[u8]>::to_vec)
        };
        let (_, directory_offset, entry_count) = locate_directory(bytes, &mut record)?;
        let entries = parse_directory(bytes, directory_offset as usize, entry_count)?;
        Ok(ZipArchive {
            bytes,
            entries,
            budget: Cell::new(Budget::default()),
        })
    }

    /// The archive with `budget` in place of the default, so a test can
    /// tell how many times an entry was read.
    #[cfg(test)]
    pub(crate) fn with_budget(self, budget: Budget) -> ZipArchive<'a> {
        ZipArchive {
            budget: Cell::new(budget),
            ..self
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn find(&self, name: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// Decompresses `entry` a piece at a time (`EntryStream::next_piece`),
    /// verifying its checksum at the end, so a large part is never held
    /// whole.
    pub fn stream(&self, entry: &Entry) -> Result<EntryStream<'a>, ZipError> {
        let data = self.data(entry)?;
        self.spend(entry)?;
        let inflater = match entry.method {
            METHOD_STORED => None,
            METHOD_DEFLATE => Some(crate::io::deflate::Inflater::new()),
            method => {
                return Err(ZipError::UnsupportedMethod {
                    name: entry.name.clone(),
                    method,
                });
            }
        };
        Ok(EntryStream {
            name: entry.name.clone(),
            data,
            consumed: 0,
            inflater,
            crc: 0,
            produced: 0,
            expected_crc: entry.crc32,
            expected_size: entry.uncompressed_size,
            done: false,
        })
    }

    /// Charges the size `entry` declares (and must inflate to) to the
    /// archive's budget.
    fn spend(&self, entry: &Entry) -> Result<(), ZipError> {
        let mut budget = self.budget.get();
        budget
            .take(entry.uncompressed_size)
            .map_err(|_| ZipError::TooLarge {
                name: entry.name.clone(),
            })?;
        self.budget.set(budget);
        Ok(())
    }

    /// The bytes `entry` holds in the archive, still compressed.
    fn data(&self, entry: &Entry) -> Result<&'a [u8], ZipError> {
        if entry.flags & 1 != 0 {
            return Err(ZipError::Encrypted {
                name: entry.name.clone(),
            });
        }
        let header = entry.local_header_offset as usize;
        if read_u32(self.bytes, header)? != LOCAL_SIGNATURE {
            return Err(ZipError::BadSignature {
                what: "local file header",
                offset: header,
            });
        }
        let name_length = usize::from(read_u16(self.bytes, header + 26)?);
        let extra_length = usize::from(read_u16(self.bytes, header + 28)?);
        let data_start = header + 30 + name_length + extra_length;
        slice(
            self.bytes,
            data_start,
            entry.compressed_size as usize,
            "entry data",
        )
    }

    /// The contents of `entry`, checksum verified and charged to the
    /// budget once: a stored entry as the archive's own bytes, with no
    /// copy, and a deflated one inflated.
    pub fn contents(&self, entry: &Entry) -> Result<Cow<'a, [u8]>, ZipError> {
        if entry.method != METHOD_STORED {
            let mut inflated = Vec::new();
            self.read(entry, &mut inflated)?;
            return Ok(Cow::Owned(inflated));
        }
        let data = self.data(entry)?;
        self.spend(entry)?;
        if data.len() as u64 != entry.uncompressed_size || crc32(data) != entry.crc32 {
            return Err(ZipError::BadData {
                name: entry.name.clone(),
            });
        }
        Ok(Cow::Borrowed(data))
    }

    /// Decompresses `entry` into `out` and verifies its checksum.
    pub fn read(&self, entry: &Entry, out: &mut Vec<u8>) -> Result<(), ZipError> {
        let data = self.data(entry)?;
        self.spend(entry)?;
        let start = out.len();
        match entry.method {
            METHOD_STORED => out.extend_from_slice(data),
            METHOD_DEFLATE => {
                inflate(data, out, entry.uncompressed_size as usize).map_err(|error| {
                    ZipError::Inflate {
                        name: entry.name.clone(),
                        error,
                    }
                })?;
            }
            method => {
                return Err(ZipError::UnsupportedMethod {
                    name: entry.name.clone(),
                    method,
                });
            }
        }
        let produced = &out[start..];
        if produced.len() as u64 != entry.uncompressed_size || crc32(produced) != entry.crc32 {
            return Err(ZipError::BadData {
                name: entry.name.clone(),
            });
        }
        Ok(())
    }
}

/// An entry decompressed a piece at a time.
pub struct EntryStream<'a> {
    name: String,
    data: &'a [u8],
    consumed: usize,
    inflater: Option<crate::io::deflate::Inflater>,
    crc: u32,
    produced: u64,
    expected_crc: u32,
    expected_size: u64,
    done: bool,
}

impl EntryStream<'_> {
    /// Appends the next piece of the entry, about `size` bytes, to `out`;
    /// false once the entry has ended (its checksum verified).
    pub fn next_piece(&mut self, out: &mut Vec<u8>, size: usize) -> Result<bool, ZipError> {
        if self.done {
            return Ok(false);
        }
        let start = out.len();
        match &mut self.inflater {
            None => {
                let end = (self.consumed + size).min(self.data.len());
                out.extend_from_slice(&self.data[self.consumed..end]);
                self.consumed = end;
                if self.consumed == self.data.len() {
                    self.done = true;
                }
            }
            Some(inflater) => {
                let name = &self.name;
                let failed = |error| ZipError::Inflate {
                    name: name.clone(),
                    error,
                };
                // Asked for in pieces of the inflater's own, whatever the
                // caller's: its slab stays small and in the cache.
                loop {
                    let wanted = size.saturating_sub(out.len() - start);
                    let (used, progress) = inflater
                        .push(&self.data[self.consumed..], wanted.min(PIECE))
                        .map_err(failed)?;
                    self.consumed += used;
                    let output = inflater.output();
                    out.extend_from_slice(output);
                    let taken = output.len();
                    inflater.drain(taken);
                    match progress {
                        crate::io::deflate::Progress::Done => {
                            self.done = true;
                            break;
                        }
                        crate::io::deflate::Progress::OutputFull => {
                            if out.len() - start >= size {
                                break;
                            }
                        }
                        crate::io::deflate::Progress::NeedInput => {
                            if self.consumed >= self.data.len() {
                                return Err(failed(InflateError::Truncated));
                            }
                        }
                    }
                }
            }
        }
        let piece = &out[start..];
        self.crc = super::crc32::crc32_update(self.crc, piece);
        self.produced += piece.len() as u64;
        if self.done && (self.produced != self.expected_size || self.crc != self.expected_crc) {
            return Err(ZipError::BadData {
                name: self.name.clone(),
            });
        }
        Ok(!piece.is_empty() || !self.done)
    }
}

/// Where the central directory starts and how many entries it has, from
/// the archive's last bytes (`tail`, which holds the end record and what
/// precedes it) and `record`, which reads the 56 bytes of a ZIP64 end
/// record at an offset in the archive; and where in `tail` the end record
/// is.
pub(super) fn locate_directory(
    tail: &[u8],
    record: &mut dyn FnMut(u64) -> Result<Vec<u8>, ZipError>,
) -> Result<(usize, u64, u64), ZipError> {
    let eocd = find_eocd(tail)?;
    let mut entry_count = u64::from(read_u16(tail, eocd + 10)?);
    let mut directory_offset = u64::from(read_u32(tail, eocd + 16)?);
    let needs_zip64 = entry_count == 0xFFFF || directory_offset == 0xFFFF_FFFF;
    if needs_zip64 && eocd >= 20 && read_u32(tail, eocd - 20)? == EOCD64_LOCATOR_SIGNATURE {
        let eocd64 = read_u64(tail, eocd - 20 + 8)?;
        let record = record(eocd64)?;
        if read_u32(&record, 0)? != EOCD64_SIGNATURE {
            return Err(ZipError::BadSignature {
                what: "ZIP64 end of central directory",
                offset: eocd64 as usize,
            });
        }
        entry_count = read_u64(&record, 32)?;
        directory_offset = read_u64(&record, 48)?;
    }
    Ok((eocd, directory_offset, entry_count))
}

/// The `entry_count` entries of a central directory that starts at
/// `offset` in `bytes`.
pub(super) fn parse_directory(
    bytes: &[u8],
    offset: usize,
    entry_count: u64,
) -> Result<Vec<Entry>, ZipError> {
    let mut entries = Vec::with_capacity(entry_count.min(1 << 16) as usize);
    let mut offset = offset;
    for _ in 0..entry_count {
        if read_u32(bytes, offset)? != CENTRAL_SIGNATURE {
            return Err(ZipError::BadSignature {
                what: "central directory entry",
                offset,
            });
        }
        let flags = read_u16(bytes, offset + 8)?;
        let method = read_u16(bytes, offset + 10)?;
        let crc = read_u32(bytes, offset + 16)?;
        let mut compressed_size = u64::from(read_u32(bytes, offset + 20)?);
        let mut uncompressed_size = u64::from(read_u32(bytes, offset + 24)?);
        let name_length = usize::from(read_u16(bytes, offset + 28)?);
        let extra_length = usize::from(read_u16(bytes, offset + 30)?);
        let comment_length = usize::from(read_u16(bytes, offset + 32)?);
        let mut local_header_offset = u64::from(read_u32(bytes, offset + 42)?);
        let name_start = offset + 46;
        let name_bytes = slice(bytes, name_start, name_length, "entry name")?;
        let extra = slice(
            bytes,
            name_start + name_length,
            extra_length,
            "entry extra field",
        )?;
        zip64_extra(
            extra,
            &mut uncompressed_size,
            &mut compressed_size,
            &mut local_header_offset,
        )?;
        entries.push(Entry {
            name: String::from_utf8_lossy(name_bytes).into_owned(),
            method,
            compressed_size,
            uncompressed_size,
            crc32: crc,
            flags,
            local_header_offset,
        });
        offset = name_start + name_length + extra_length + comment_length;
    }
    Ok(entries)
}

/// The end-of-central-directory record sits in the last 64 KiB plus its
/// own size; this scans backwards for it.
fn find_eocd(bytes: &[u8]) -> Result<usize, ZipError> {
    if bytes.len() < 22 {
        return Err(ZipError::NotZip);
    }
    let lowest = bytes.len().saturating_sub(22 + 0xFFFF);
    let mut offset = bytes.len() - 22;
    loop {
        if read_u32(bytes, offset)? == EOCD_SIGNATURE {
            let comment_length = usize::from(read_u16(bytes, offset + 20)?);
            if offset + 22 + comment_length == bytes.len() {
                return Ok(offset);
            }
        }
        if offset == lowest {
            return Err(ZipError::NotZip);
        }
        offset -= 1;
    }
}

/// Applies the ZIP64 extra field (id 1) to whichever of the three values
/// the 32-bit record left saturated.
fn zip64_extra(
    extra: &[u8],
    uncompressed: &mut u64,
    compressed: &mut u64,
    offset: &mut u64,
) -> Result<(), ZipError> {
    let mut position = 0usize;
    while position + 4 <= extra.len() {
        let id = read_u16(extra, position)?;
        let length = usize::from(read_u16(extra, position + 2)?);
        let body = slice(extra, position + 4, length, "extra field")?;
        if id == 1 {
            let mut cursor = 0usize;
            for value in [&mut *uncompressed, &mut *compressed, &mut *offset] {
                if *value == 0xFFFF_FFFF && cursor + 8 <= body.len() {
                    *value = read_u64(body, cursor)?;
                    cursor += 8;
                }
            }
        }
        position += 4 + length;
    }
    Ok(())
}

fn slice<'a>(
    bytes: &'a [u8],
    start: usize,
    length: usize,
    what: &'static str,
) -> Result<&'a [u8], ZipError> {
    // The error is made only when there is one: numbers are read in loops.
    let end = start.checked_add(length);
    match end.and_then(|end| bytes.get(start..end)) {
        Some(slice) => Ok(slice),
        None => Err(ZipError::Truncated { what }),
    }
}

pub(super) fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, ZipError> {
    let slice = slice(bytes, offset, 2, "record")?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

pub(super) fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, ZipError> {
    let slice = slice(bytes, offset, 4, "record")?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, ZipError> {
    let slice = slice(bytes, offset, 8, "record")?;
    let mut array = [0u8; 8];
    array.copy_from_slice(slice);
    Ok(u64::from_le_bytes(array))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-entry archive built by hand: stored "hello" as "a.txt".
    fn stored_archive() -> Vec<u8> {
        let data = b"hello";
        let crc = crc32(data).to_le_bytes();
        let mut bytes = Vec::new();
        // local header
        bytes.extend_from_slice(&LOCAL_SIGNATURE.to_le_bytes());
        bytes.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // version, flags, method, time, date
        bytes.extend_from_slice(&crc);
        bytes.extend_from_slice(&5u32.to_le_bytes());
        bytes.extend_from_slice(&5u32.to_le_bytes());
        bytes.extend_from_slice(&5u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(b"a.txt");
        bytes.extend_from_slice(data);
        let directory = bytes.len();
        bytes.extend_from_slice(&CENTRAL_SIGNATURE.to_le_bytes());
        bytes.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // made by, needed, flags, method, time, date
        bytes.extend_from_slice(&crc);
        bytes.extend_from_slice(&5u32.to_le_bytes());
        bytes.extend_from_slice(&5u32.to_le_bytes());
        bytes.extend_from_slice(&5u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]); // disk, internal attrs, external attrs
        bytes.extend_from_slice(&0u32.to_le_bytes()); // local header offset
        bytes.extend_from_slice(b"a.txt");
        let directory_size = bytes.len() - directory;
        bytes.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0]);
        bytes.extend_from_slice(&(directory_size as u32).to_le_bytes());
        bytes.extend_from_slice(&(directory as u32).to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes
    }

    #[test]
    fn reads_a_stored_entry() {
        let bytes = stored_archive();
        let archive = ZipArchive::parse(&bytes).unwrap();
        let entry = archive.find("a.txt").unwrap();
        assert_eq!(entry.uncompressed_size, 5);
        let mut out = Vec::new();
        archive.read(entry, &mut out).unwrap();
        assert_eq!(out, b"hello");
    }

    #[test]
    fn corrupt_data_fails_the_checksum() {
        let mut bytes = stored_archive();
        let position = bytes
            .windows(5)
            .position(|window| window == b"hello")
            .unwrap();
        bytes[position] = b'j';
        let archive = ZipArchive::parse(&bytes).unwrap();
        let entry = archive.find("a.txt").unwrap();
        let mut out = Vec::new();
        assert!(matches!(
            archive.read(entry, &mut out),
            Err(ZipError::BadData { .. })
        ));
    }

    #[test]
    fn contents_of_a_stored_entry_are_the_archive_bytes() {
        let bytes = stored_archive();
        let archive = ZipArchive::parse(&bytes).unwrap();
        let entry = archive.find("a.txt").unwrap();
        let contents = archive.contents(entry).unwrap();
        assert!(matches!(contents, Cow::Borrowed(b"hello")));
    }

    #[test]
    fn contents_spend_the_budget_and_fail_the_checksum() {
        let mut bytes = stored_archive();
        let archive = ZipArchive::parse(&bytes).unwrap();
        let archive = archive.with_budget(Budget::new(9));
        let entry = archive.find("a.txt").unwrap();
        archive.contents(entry).unwrap();
        assert!(matches!(
            archive.contents(entry),
            Err(ZipError::TooLarge { .. })
        ));
        let position = bytes
            .windows(5)
            .position(|window| window == b"hello")
            .unwrap();
        bytes[position] = b'j';
        let archive = ZipArchive::parse(&bytes).unwrap();
        let entry = archive.find("a.txt").unwrap();
        assert!(matches!(
            archive.contents(entry),
            Err(ZipError::BadData { .. })
        ));
    }

    #[test]
    fn not_a_zip() {
        assert_eq!(ZipArchive::parse(b"hello").err(), Some(ZipError::NotZip));
        assert_eq!(ZipArchive::parse(&[0u8; 40]).err(), Some(ZipError::NotZip));
    }
}
