//! The database as numbered pages: its header, the pages themselves (from
//! the write-ahead log where that holds a newer one), and which of them a
//! table has claimed. Nothing is sized by what the header says: a page is
//! there when the file, or the log, holds it.

use std::collections::HashMap;

use super::{MAGIC, SqliteError, Wal};
use crate::converter::RewindableRead;

/// How many bytes are read ahead while pages are asked for in order.
const READ_AHEAD: usize = 256 * 1024;
const HEADER: usize = 100;
/// Bit words of one block of `Claims`: 4,096 pages.
const CLAIM_WORDS: usize = 64;

/// How the database stores text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// The page size a database's first bytes give.
pub fn page_size(head: &[u8]) -> Result<usize, SqliteError> {
    if head.len() < HEADER || !head.starts_with(MAGIC) {
        return Err(SqliteError::NotADatabase);
    }
    match u16::from_be_bytes([head[16], head[17]]) {
        1 => Ok(65_536),
        size if size >= 512 && size.is_power_of_two() => Ok(usize::from(size)),
        _ => Err(SqliteError::malformed(1, "gives no valid page size")),
    }
}

pub struct Pager<'a> {
    source: &'a mut dyn RewindableRead,
    wal: Option<Wal>,
    page_size: usize,
    usable: usize,
    encoding: Encoding,
    log_mode: bool,
    /// The pages the file holds whole, and the database's last page.
    file_pages: u32,
    pages: u32,
    /// The file's own first bytes, to see whether it changed meanwhile.
    head: [u8; HEADER],
    /// Pages read from the file: `window_pages` of them from `window_first`.
    window: Vec<u8>,
    window_first: u32,
    window_pages: u32,
    claims: HashMap<u32, Box<[u64; CLAIM_WORDS]>>,
    pages_read: u64,
}

impl<'a> Pager<'a> {
    /// `source` holds `length` bytes, the first of them `head`.
    pub fn new(
        source: &'a mut dyn RewindableRead,
        length: u64,
        head: [u8; HEADER],
        wal: Option<Wal>,
    ) -> Result<Pager<'a>, SqliteError> {
        let page_size = page_size(&head)?;
        let file_pages = u32::try_from(length / page_size as u64).unwrap_or(u32::MAX - 1);
        let mut pager = Pager {
            source,
            pages: wal.as_ref().map_or(file_pages, Wal::pages),
            wal,
            page_size,
            usable: page_size,
            encoding: Encoding::Utf8,
            log_mode: head[18] == 2 || head[19] == 2,
            file_pages,
            head,
            window: Vec::new(),
            window_first: 0,
            window_pages: 0,
            claims: HashMap::new(),
            pages_read: 0,
        };
        // The header that counts is page 1's newest.
        let mut first = Vec::new();
        pager.read(1, &mut first)?;
        if !first.starts_with(MAGIC) {
            return Err(SqliteError::NotADatabase);
        }
        if first[19] > 2 {
            return Err(SqliteError::Unsupported(
                "the database is of a newer format than this reads".to_string(),
            ));
        }
        pager.usable = page_size - usize::from(first[20]);
        if pager.usable < 480 {
            return Err(SqliteError::malformed(1, "reserves too much of every page"));
        }
        if first[21..24] != [64, 32, 32] {
            return Err(SqliteError::malformed(1, "has a header of no known kind"));
        }
        pager.encoding = match u32::from_be_bytes([first[56], first[57], first[58], first[59]]) {
            // 0 before the first table is made.
            0 | 1 => Encoding::Utf8,
            2 => Encoding::Utf16Le,
            3 => Encoding::Utf16Be,
            _ => return Err(SqliteError::malformed(1, "names no known text encoding")),
        };
        Ok(pager)
    }

    /// The bytes of a page a table may use: all but the reserved ones.
    pub fn usable(&self) -> usize {
        self.usable
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Whether the header says a write-ahead log may hold newer rows.
    pub fn log_mode(&self) -> bool {
        self.log_mode
    }

    /// The bytes read so far, for progress.
    pub fn bytes_read(&self) -> u64 {
        self.pages_read * self.page_size as u64
    }

    /// The most bytes the pages could hold together.
    pub fn capacity(&self) -> u64 {
        u64::from(self.pages) * self.page_size as u64
    }

    /// Whether no program has written to the database since it was opened,
    /// as far as its header and its log's say.
    pub fn unchanged(&mut self) -> bool {
        let mut head = [0u8; HEADER];
        let same = self.source.rewind().is_ok()
            && self.source.read_exact(&mut head).is_ok()
            && head == self.head;
        same && self.wal.as_mut().is_none_or(Wal::unchanged)
    }

    /// Reads page `number` for a b-tree or an overflow chain. Every page
    /// belongs to one place in one of them, so one asked for twice is a
    /// loop, or two trees grown into each other: refused, which bounds the
    /// work by the file's size whatever its pointers say.
    pub fn claim(&mut self, number: u32, into: &mut Vec<u8>) -> Result<(), SqliteError> {
        let block = self
            .claims
            .entry(number / (CLAIM_WORDS as u32 * 64))
            .or_insert_with(|| Box::new([0; CLAIM_WORDS]));
        let word = &mut block[(number / 64) as usize % CLAIM_WORDS];
        let bit = 1u64 << (number % 64);
        if *word & bit != 0 {
            return Err(SqliteError::malformed(number, "is used twice"));
        }
        *word |= bit;
        self.read(number, into)
    }

    fn read(&mut self, number: u32, into: &mut Vec<u8>) -> Result<(), SqliteError> {
        if number == 0 {
            return Err(SqliteError::malformed(0, "a pointer leads to no page"));
        }
        if number > self.pages {
            return Err(SqliteError::malformed(
                number,
                "is pointed to but lies outside the file",
            ));
        }
        into.resize(self.page_size, 0);
        self.pages_read += 1;
        if let Some(wal) = &mut self.wal
            && wal.read_page(number, into)?
        {
            return Ok(());
        }
        if number > self.file_pages {
            return Err(SqliteError::malformed(
                number,
                "is missing: the file ends before it",
            ));
        }
        let held = self.window_first..self.window_first + self.window_pages;
        if !held.contains(&number) {
            // In order, more than the one asked for; out of it, no more.
            let ahead = if number == held.end {
                (READ_AHEAD / self.page_size) as u32
            } else {
                1
            };
            let count = ahead.min(self.file_pages - number + 1);
            self.window_pages = 0;
            self.window.resize(count as usize * self.page_size, 0);
            self.source
                .seek_to(u64::from(number - 1) * self.page_size as u64)?;
            self.source.read_exact(&mut self.window)?;
            self.window_first = number;
            self.window_pages = count;
        }
        let start = (number - self.window_first) as usize * self.page_size;
        into.copy_from_slice(&self.window[start..start + self.page_size]);
        Ok(())
    }
}
