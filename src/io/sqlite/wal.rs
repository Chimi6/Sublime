//! The write-ahead log (`<database>-wal`): pages newer than the database's
//! own, appended as frames, a transaction's last one marked as its commit.
//! A frame counts when its salts are the header's and its checksum, which
//! runs on from the frame before, is right, and when a commit follows it:
//! what is left of an earlier round of the log, or of a transaction cut
//! short, is passed over, as SQLite's recovery does. The shared-memory
//! index beside the log is not needed, and nothing is locked.

use std::collections::HashMap;
use std::io::{BufReader, Read};

use super::SqliteError;
use crate::converter::RewindableRead;

const HEADER: usize = 32;
const FRAME_HEADER: usize = 24;
const MAGIC_LITTLE: u32 = 0x377F_0682;
const MAGIC_BIG: u32 = 0x377F_0683;
const VERSION: u32 = 3_007_000;

/// A log's committed pages, read from it as they are asked for.
pub struct Wal {
    source: Box<dyn RewindableRead>,
    header: [u8; HEADER],
    page_size: usize,
    /// The newest committed frame of each page, counted from 0.
    frames: HashMap<u32, u32>,
    /// The database's size in pages after the last commit.
    pages: u32,
}

/// What was found beside a database.
pub enum LogState {
    /// No log, or one with nothing committed in it.
    Absent,
    /// A file whose header is not a log's (or whose pages are of another
    /// size than the database's): SQLite reads nothing from it either.
    Invalid,
    Read(Wal),
}

/// The running checksum: 32-bit words taken in pairs, in the byte order
/// the header names.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Checksum(u32, u32);

impl Checksum {
    fn add(&mut self, bytes: &[u8], big: bool) {
        let word = |bytes: &[u8]| {
            let mut four = [0u8; 4];
            four.copy_from_slice(bytes);
            if big {
                u32::from_be_bytes(four)
            } else {
                u32::from_le_bytes(four)
            }
        };
        for pair in bytes.chunks_exact(8) {
            self.0 = self.0.wrapping_add(word(&pair[..4])).wrapping_add(self.1);
            self.1 = self.1.wrapping_add(word(&pair[4..])).wrapping_add(self.0);
        }
    }

    fn stored(bytes: &[u8]) -> Checksum {
        Checksum(big_endian(bytes, 0), big_endian(bytes, 4))
    }
}

fn big_endian(bytes: &[u8], at: usize) -> u32 {
    bytes
        .iter()
        .skip(at)
        .take(4)
        .fold(0, |value, byte| (value << 8) | u32::from(*byte))
}

/// Fills `into`, or says the source ended first.
fn filled(source: &mut dyn Read, into: &mut [u8]) -> std::io::Result<bool> {
    match source.read_exact(into) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

impl Wal {
    /// Reads a log through once, checking it, and keeps where each page's
    /// newest committed frame is. `page_size` is the database's.
    pub fn open(
        mut source: Box<dyn RewindableRead>,
        page_size: usize,
    ) -> Result<LogState, SqliteError> {
        source.rewind()?;
        let mut header = [0u8; HEADER];
        let mut reader = BufReader::with_capacity(256 * 1024, &mut source);
        if !filled(&mut reader, &mut header[..1])? {
            return Ok(LogState::Absent);
        }
        if !filled(&mut reader, &mut header[1..])? {
            return Ok(LogState::Invalid);
        }
        let magic = big_endian(&header, 0);
        let big = magic == MAGIC_BIG;
        let mut checksum = Checksum::default();
        checksum.add(&header[..24], big);
        let valid = (big || magic == MAGIC_LITTLE)
            && big_endian(&header, 4) == VERSION
            && big_endian(&header, 8) as usize == page_size
            && checksum == Checksum::stored(&header[24..]);
        if !valid {
            return Ok(LogState::Invalid);
        }
        let mut frames: HashMap<u32, u32> = HashMap::new();
        // The frames since the last commit, which may never come.
        let mut pending: Vec<u32> = Vec::new();
        let mut pages = 0;
        let mut frame = 0u32;
        let mut head = [0u8; FRAME_HEADER];
        let mut page = vec![0u8; page_size];
        while filled(&mut reader, &mut head)? && filled(&mut reader, &mut page)? {
            let number = big_endian(&head, 0);
            if number == 0 || head[8..16] != header[16..24] {
                break;
            }
            checksum.add(&head[..8], big);
            checksum.add(&page, big);
            if checksum != Checksum::stored(&head[16..]) {
                break;
            }
            pending.push(number);
            let Some(next) = frame.checked_add(1) else {
                break;
            };
            frame = next;
            let committed = big_endian(&head, 4);
            if committed > 0 {
                pages = committed;
                let first = frame - pending.len() as u32;
                for (index, number) in pending.drain(..).enumerate() {
                    frames.insert(number, first + index as u32);
                }
            }
        }
        drop(reader);
        if frames.is_empty() {
            return Ok(LogState::Absent);
        }
        Ok(LogState::Read(Wal {
            source,
            header,
            page_size,
            frames,
            pages,
        }))
    }

    /// The database's size in pages, as the last commit left it.
    pub fn pages(&self) -> u32 {
        self.pages
    }

    /// The page from the log, or false when it does not hold it. The frame
    /// is checked to be the one found at the start: a program using the
    /// database may have begun the log again since.
    pub fn read_page(&mut self, number: u32, into: &mut [u8]) -> Result<bool, SqliteError> {
        let Some(frame) = self.frames.get(&number) else {
            return Ok(false);
        };
        let size = (FRAME_HEADER + self.page_size) as u64;
        self.source
            .seek_to(HEADER as u64 + u64::from(*frame) * size)?;
        let mut head = [0u8; FRAME_HEADER];
        let whole = filled(&mut self.source, &mut head)? && filled(&mut self.source, into)?;
        if !whole || big_endian(&head, 0) != number || head[8..16] != self.header[16..24] {
            return Err(SqliteError::Unsupported(
                "the database was written to while it was read; try again".to_string(),
            ));
        }
        Ok(true)
    }

    /// Whether the log is still the one that was opened.
    pub fn unchanged(&mut self) -> bool {
        let mut header = [0u8; HEADER];
        self.source.rewind().is_ok()
            && matches!(filled(&mut self.source, &mut header), Ok(true))
            && header == self.header
    }
}
