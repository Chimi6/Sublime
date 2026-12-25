//! How large a sheet may be, and what becomes of a table that is larger.
//!
//! Spreadsheet programs open sheets of a fixed most rows and columns, and
//! drop, or refuse the file for, what lies past them. A table of more rows
//! continues on further sheets, each starting with the header row again; a
//! cell past the last column has nowhere to go and is left out. The
//! writers do the first as the rows come, without knowing how many there
//! will be, and hand back what they did (`Overflows`), which the converter
//! reports.

use crate::map::HashSet;

/// A merged range as (row, column, rows, columns), from 0.
pub type Merge = (usize, usize, usize, usize);

/// The most rows and columns of a sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SheetSize {
    pub rows: usize,
    pub columns: usize,
}

impl SheetSize {
    /// Excel's and LibreOffice's: a last cell of `XFD1048576`.
    pub fn excel() -> SheetSize {
        SheetSize {
            rows: EXCEL_ROWS,
            columns: EXCEL_COLUMNS,
        }
        .or_small()
    }

    /// Numbers' largest table.
    pub fn numbers() -> SheetSize {
        SheetSize {
            rows: 1_000_000,
            columns: 1_000,
        }
        .or_small()
    }

    #[cfg(not(test))]
    fn or_small(self) -> SheetSize {
        self
    }

    #[cfg(test)]
    fn or_small(self) -> SheetSize {
        small::SIZE.with(std::cell::Cell::get).unwrap_or(self)
    }
}

/// A smaller sheet for the tests of one thread, so that a table past its
/// end is a few rows.
#[cfg(test)]
pub mod small {
    use super::SheetSize;
    use std::cell::Cell;

    thread_local! {
        pub(super) static SIZE: Cell<Option<SheetSize>> = const { Cell::new(None) };
    }

    /// Runs `body` with sheets of `rows` by `columns`.
    pub fn with<T>(rows: usize, columns: usize, body: impl FnOnce() -> T) -> T {
        SIZE.with(|size| size.set(Some(SheetSize { rows, columns })));
        let result = body();
        SIZE.with(|size| size.set(None));
        result
    }
}

/// What is known of a table's first row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FirstRow {
    /// It names the columns.
    Header,
    /// It is data like the rest, and no further sheet repeats it.
    Data,
    /// It may be a header or the first of the data: taken for a header
    /// when it holds text and nothing typed (no number, date or boolean).
    /// A row of data repeated would be a row the source does not have; a
    /// header not repeated is only missed.
    #[default]
    Unknown,
}

/// Excel's and LibreOffice's last row and column as a file of another
/// program may pass them (`XFD1048576`).
pub const EXCEL_ROWS: usize = 1_048_576;
pub const EXCEL_COLUMNS: usize = 16_384;

/// The most characters a cell of Excel's holds, counted as Excel does, in
/// UTF-16 units: it repairs, or refuses, a file with more. Neither
/// OpenDocument nor Numbers states such a limit.
pub const EXCEL_CELL_UNITS: usize = 32_767;

/// The furthest row a reader makes blank or repeated rows up to: past
/// `EXCEL_ROWS`, so that a longer sheet reads as it is, and few enough
/// that one row number or repeat in a damaged file does not make billions.
pub const FURTHEST_ROW: usize = 1 << 21;

/// What a reader left out of a sheet that goes on past the last row and
/// column of Excel and LibreOffice.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Beyond {
    /// Rows with content.
    pub rows: u64,
    /// Cells with content past the last column, in the rows read.
    pub cells: u64,
    /// Blank rows between rows that were read.
    pub blank_rows: u64,
}

/// What did not fit one sheet of a table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overflow {
    /// The sheet the table starts on, and the last it continues on (empty
    /// when it does not).
    pub sheet: String,
    pub last: String,
    /// How many further sheets it takes.
    pub further: usize,
    /// The table's rows.
    pub rows: u64,
    /// Whether the further sheets start with the first row again.
    pub header: bool,
    /// Merged ranges that ran across the end of a sheet, cut there.
    pub cut_merges: usize,
    /// Cells with content past the last column, left out, and the most
    /// columns a row has.
    pub left_out: u64,
    pub widest: usize,
    /// Cells whose text was cut to what a cell holds.
    pub cut_cells: u64,
    /// The sheet's most rows and columns.
    pub most_rows: usize,
    pub most_columns: usize,
}

/// Every table that did not fit its sheet, for the converter to report.
#[must_use = "a table that did not fit its sheet is a loss to report"]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overflows(pub Vec<Overflow>);

/// A streaming writer's account of the table it is writing.
pub struct Extent {
    pub size: SheetSize,
    pub first_row: FirstRow,
    /// The table's first row as written, for the further sheets.
    pub header: String,
    /// Whether that row holds text, and anything typed.
    has_text: bool,
    has_typed: bool,
    /// The number of the last further sheet's name.
    number: usize,
    /// The names sheets still to come will have, in lower case.
    reserved: HashSet<String>,
    table: Overflow,
    done: Overflows,
}

impl Extent {
    pub fn new(size: SheetSize) -> Extent {
        Extent {
            size,
            first_row: FirstRow::default(),
            header: String::new(),
            has_text: false,
            has_typed: false,
            number: 1,
            reserved: HashSet::new(),
            table: Overflow::default(),
            done: Overflows::default(),
        }
    }

    /// Keeps the names of the source's own sheets from further ones.
    pub fn reserve(&mut self, names: HashSet<String>) {
        self.reserved = names;
    }

    /// A table starts, on the sheet `name`.
    #[inline(never)]
    pub fn begin(&mut self, name: &str) {
        self.end();
        self.header.clear();
        self.has_text = false;
        self.has_typed = false;
        self.number = 1;
        self.table.sheet = name.to_string();
        self.table.most_rows = self.size.rows;
        self.table.most_columns = self.size.columns;
    }

    #[inline(never)]
    fn end(&mut self) {
        let table = std::mem::take(&mut self.table);
        if table.further > 0 || table.left_out > 0 || table.cut_cells > 0 {
            self.done.0.push(table);
        }
    }

    pub fn finish(mut self) -> Overflows {
        self.end();
        self.done
    }

    /// A row comes; whether it is the table's first.
    pub fn row(&mut self) -> bool {
        self.table.rows += 1;
        self.table.rows == 1
    }

    /// A cell with content at `column`, which may be past the last;
    /// whether it fits.
    pub fn cell(&mut self, column: usize, is_text: bool) -> bool {
        if column >= self.size.columns {
            self.table.left_out += 1;
            self.table.widest = self.table.widest.max(column + 1);
            return false;
        }
        if self.table.rows == 1 {
            self.has_text |= is_text;
            self.has_typed |= !is_text;
        }
        true
    }

    /// The text of a cell was cut.
    pub fn cut_cell(&mut self) {
        self.table.cut_cells += 1;
    }

    /// Whether a further sheet starts with the first row again.
    pub fn repeats(&self) -> bool {
        // A sheet of one row would hold nothing else.
        self.size.rows > 1
            && match self.first_row {
                FirstRow::Header => true,
                FirstRow::Data => false,
                FirstRow::Unknown => self.has_text && !self.has_typed,
            }
    }

    /// The table goes on: names the further sheet, `numbered` giving the
    /// first sheet's name with a number, and `taken` holding the names
    /// used, in lower case.
    #[inline(never)]
    pub fn further(
        &mut self,
        cut_merges: usize,
        taken: &mut HashSet<String>,
        numbered: fn(&str, usize) -> String,
    ) -> String {
        let name = loop {
            self.number += 1;
            let name = numbered(&self.table.sheet, self.number);
            let key = name.to_lowercase();
            if !self.reserved.contains(&key) && taken.insert(key) {
                break name;
            }
        };
        self.table.header = self.repeats();
        self.table.further += 1;
        self.table.cut_merges += cut_merges;
        self.table.last.clone_from(&name);
        name
    }
}

/// `merge` within the sheet's columns; `None` when nothing is left of it.
pub fn clip_columns(merge: Merge, columns: usize) -> Option<Merge> {
    let (row, column, height, width) = merge;
    let width = width.min(columns.saturating_sub(column));
    (height > 0 && width > 0 && (height > 1 || width > 1)).then_some((row, column, height, width))
}

/// The merged ranges of a table that goes on past the `rows` rows of a
/// sheet: those of the sheet, those of the next (in its own rows, after
/// the first row again when `header`), and how many ran across the end.
/// What is on both sides is merged on both; its content stays with its
/// top left cell. The first row's ranges come with it, one row tall.
#[inline(never)]
pub fn split_merges(
    merges: Vec<Merge>,
    rows: usize,
    header: bool,
) -> (Vec<Merge>, Vec<Merge>, usize) {
    let mut here = Vec::new();
    let mut next = Vec::new();
    let mut cut = 0;
    let offset = usize::from(header);
    let keep = |list: &mut Vec<Merge>, merge: Merge| {
        if merge.2 > 1 || merge.3 > 1 {
            list.push(merge);
        }
    };
    for (top, left, height, width) in merges {
        let end = top.saturating_add(height);
        if header && top == 0 {
            keep(&mut next, (0, left, 1, width));
        }
        if top < rows {
            keep(&mut here, (top, left, end.min(rows) - top, width));
        }
        if end > rows {
            let start = top.max(rows);
            keep(&mut next, (start - rows + offset, left, end - start, width));
            cut += usize::from(top < rows);
        }
    }
    (here, next, cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_are_cut_at_the_end_of_a_sheet() {
        let merges = vec![
            (0, 0, 1, 2),
            (0, 3, 2, 1),
            (8, 0, 4, 2),
            (9, 3, 2, 1),
            (12, 1, 2, 2),
            (9, 5, 1, 2),
        ];
        let (here, next, cut) = split_merges(merges.clone(), 10, true);
        assert_eq!(
            here,
            [(0, 0, 1, 2), (0, 3, 2, 1), (8, 0, 2, 2), (9, 5, 1, 2)]
        );
        assert_eq!(next, [(0, 0, 1, 2), (1, 0, 2, 2), (3, 1, 2, 2)]);
        assert_eq!(cut, 2);
        let (_, next, cut) = split_merges(merges, 10, false);
        assert_eq!(next, [(0, 0, 2, 2), (2, 1, 2, 2)]);
        assert_eq!(cut, 2);
    }

    #[test]
    fn a_first_row_of_text_alone_is_a_header() {
        let repeats = |first_row, cells: &[bool]| {
            let mut extent = Extent::new(SheetSize {
                rows: 10,
                columns: 10,
            });
            extent.first_row = first_row;
            extent.begin("Sheet1");
            assert!(extent.row());
            for (column, is_text) in cells.iter().enumerate() {
                assert!(extent.cell(column, *is_text));
            }
            extent.repeats()
        };
        assert!(repeats(FirstRow::Unknown, &[true, true]));
        assert!(!repeats(FirstRow::Unknown, &[true, false]));
        assert!(!repeats(FirstRow::Unknown, &[]));
        assert!(repeats(FirstRow::Header, &[false]));
        assert!(repeats(FirstRow::Header, &[]));
    }
}
