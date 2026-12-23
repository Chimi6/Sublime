//! Walks a b-tree of pages in order: a table's, keyed by rowid with its
//! rows in the leaves, or an index's, whose inner pages hold rows too (how
//! a WITHOUT ROWID table is stored). Holds one page a level and one row.

use super::SqliteError;
use super::pager::Pager;
use super::record::varint;

/// SQLite's own bound on a tree's levels: at two keys a page, more than any
/// file holds.
const LEVELS: usize = 20;

const INDEX_INNER: u8 = 2;
const TABLE_INNER: u8 = 5;
const INDEX_LEAF: u8 = 10;
const TABLE_LEAF: u8 = 13;

/// One page on the way from the root to the row being read.
struct Level {
    page: Vec<u8>,
    number: u32,
    /// Where the page's own header starts: past the file's on page 1.
    base: usize,
    leaf: bool,
    cells: usize,
    /// The next cell, and whether the page left of it has been walked.
    next: usize,
    descended: bool,
}

/// A row as the tree holds it: its rowid (0 in an index), its record, and
/// the page it is on, for messages.
pub struct Cell<'a> {
    pub rowid: i64,
    pub payload: &'a [u8],
    pub page: u32,
}

pub struct Walk {
    levels: Vec<Level>,
    depth: usize,
    index: bool,
    /// A record put together from its overflow pages, and one such page.
    record: Vec<u8>,
    overflow: Vec<u8>,
}

impl Walk {
    /// A walk of the tree rooted at page `root`: an index b-tree (a table
    /// WITHOUT ROWID) or a table's.
    pub fn new(pager: &mut Pager<'_>, root: u32, index: bool) -> Result<Walk, SqliteError> {
        let mut walk = Walk {
            levels: Vec::new(),
            depth: 0,
            index,
            record: Vec::new(),
            overflow: Vec::new(),
        };
        walk.descend(pager, root)?;
        Ok(walk)
    }

    /// The next row, in key order.
    pub fn next(&mut self, pager: &mut Pager<'_>) -> Result<Option<Cell<'_>>, SqliteError> {
        loop {
            let Some(top) = self.depth.checked_sub(1) else {
                return Ok(None);
            };
            let level = &mut self.levels[top];
            if level.next > level.cells || (level.leaf && level.next == level.cells) {
                self.depth -= 1;
                continue;
            }
            if level.leaf {
                level.next += 1;
                let cell = level.next - 1;
                return self.cell(pager, top, cell).map(Some);
            }
            if level.next == level.cells {
                level.next += 1;
                let right = level.u32(level.base + 8)?;
                self.descend(pager, right)?;
                continue;
            }
            if !level.descended {
                let left = level.u32(level.cell_start(level.next)?)?;
                if self.index {
                    level.descended = true;
                } else {
                    // Keys only, which the leaves repeat.
                    level.next += 1;
                }
                self.descend(pager, left)?;
                continue;
            }
            level.descended = false;
            level.next += 1;
            let cell = level.next - 1;
            return self.cell(pager, top, cell).map(Some);
        }
    }

    fn descend(&mut self, pager: &mut Pager<'_>, number: u32) -> Result<(), SqliteError> {
        if self.depth >= LEVELS {
            return Err(SqliteError::malformed(number, "is too deep in its tree"));
        }
        if self.levels.len() == self.depth {
            self.levels.push(Level {
                page: Vec::new(),
                number: 0,
                base: 0,
                leaf: true,
                cells: 0,
                next: 0,
                descended: false,
            });
        }
        let level = &mut self.levels[self.depth];
        pager.claim(number, &mut level.page)?;
        // What a page reserves is no part of a cell.
        level.page.truncate(pager.usable());
        level.number = number;
        level.base = if number == 1 { 100 } else { 0 };
        level.next = 0;
        level.descended = false;
        let (inner, leaf) = if self.index {
            (INDEX_INNER, INDEX_LEAF)
        } else {
            (TABLE_INNER, TABLE_LEAF)
        };
        let kind = level.page[level.base];
        if kind != inner && kind != leaf {
            return Err(SqliteError::malformed(number, "is not a page of its table"));
        }
        level.leaf = kind == leaf;
        level.cells = usize::from(level.u16(level.base + 3)?);
        if level.pointers() + 2 * level.cells > level.page.len() {
            return Err(SqliteError::malformed(
                number,
                "counts more rows than it can hold",
            ));
        }
        self.depth += 1;
        Ok(())
    }

    /// Reads cell `cell` of the page at `top`, following its overflow.
    fn cell(
        &mut self,
        pager: &mut Pager<'_>,
        top: usize,
        cell: usize,
    ) -> Result<Cell<'_>, SqliteError> {
        let level = &self.levels[top];
        let page = level.number;
        let cut = || SqliteError::malformed(page, "holds a row that runs past its end");
        let mut at = level.cell_start(cell)?;
        if !level.leaf {
            at += 4;
        }
        let rest = level.page.get(at..).ok_or_else(cut)?;
        let (length, width) = varint(rest).ok_or_else(cut)?;
        at += width;
        let mut rowid = 0;
        if !self.index {
            let (key, width) = varint(&rest[width..]).ok_or_else(cut)?;
            rowid = key as i64;
            at += width;
        }
        // No record is larger than every page together, nor than 2 GiB.
        let length = usize::try_from(length)
            .ok()
            .filter(|length| *length as u64 <= pager.capacity().min(i32::MAX as u64))
            .ok_or_else(|| SqliteError::malformed(page, "holds a row longer than the file"))?;
        let local = local_length(length, pager.usable(), self.index);
        let held = level
            .page
            .get(at..)
            .and_then(|rest| rest.get(..local))
            .ok_or_else(cut)?;
        if local == length {
            return Ok(Cell {
                rowid,
                payload: held,
                page,
            });
        }
        let mut next = level.u32(at + local)?;
        // Grown by what the chain holds, not by what the row claims.
        self.record.clear();
        self.record.extend_from_slice(held);
        while self.record.len() < length {
            pager.claim(next, &mut self.overflow)?;
            let (link, content) = self.overflow[..pager.usable()].split_at(4);
            next = u32::from_be_bytes([link[0], link[1], link[2], link[3]]);
            let wanted = (length - self.record.len()).min(content.len());
            self.record.extend_from_slice(&content[..wanted]);
        }
        Ok(Cell {
            rowid,
            payload: &self.record,
            page,
        })
    }
}

/// How much of a record of `length` bytes its cell holds itself, the rest
/// lying on overflow pages: the format's own rule.
fn local_length(length: usize, usable: usize, index: bool) -> usize {
    let most = if index {
        (usable - 12) * 64 / 255 - 23
    } else {
        usable - 35
    };
    if length <= most {
        return length;
    }
    let least = (usable - 12) * 32 / 255 - 23;
    let fitted = least + (length - least) % (usable - 4);
    if fitted <= most { fitted } else { least }
}

impl Level {
    fn pointers(&self) -> usize {
        self.base + if self.leaf { 8 } else { 12 }
    }

    fn cell_start(&self, cell: usize) -> Result<usize, SqliteError> {
        self.u16(self.pointers() + 2 * cell).map(usize::from)
    }

    fn u16(&self, at: usize) -> Result<u16, SqliteError> {
        match self.page.get(at..at + 2) {
            Some(&[high, low]) => Ok(u16::from_be_bytes([high, low])),
            _ => Err(self.cut()),
        }
    }

    fn u32(&self, at: usize) -> Result<u32, SqliteError> {
        match self.page.get(at..at + 4) {
            Some(&[a, b, c, d]) => Ok(u32::from_be_bytes([a, b, c, d])),
            _ => Err(self.cut()),
        }
    }

    fn cut(&self) -> SqliteError {
        SqliteError::malformed(self.number, "holds a row that runs past its end")
    }
}
