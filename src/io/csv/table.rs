//! Rows as a Markdown table and back: the bridge between the row formats
//! and the document formats. `emit_table` turns records into the event
//! stream's table (first record as the header, every row padded or
//! trimmed to the header's width, line breaks inside cells folded to
//! spaces); `TableRows` is a sink that writes the first table it sees out
//! as records and ignores everything else; `StreamedTables` hands every
//! table's rows on as they arrive, and `DocumentTables` gathers them.

use std::borrow::Cow;
use std::io::{self, Read, Write};

use crate::io::csv::{CsvError, CsvReader, CsvWriter, Record};
use crate::io::markdown::{Alignment, Event, EventSink, Tag, TagEnd};

/// What `emit_table` had to change, reported per document.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct TableNotes {
    /// Rows with more cells than the header, whose extra cells were dropped.
    pub trimmed_rows: u64,
    /// Cells whose line breaks were folded to spaces.
    pub folded_cells: u64,
}

/// Reads every record and pushes one table.
pub fn emit_table<R: Read>(
    reader: &mut CsvReader<R>,
    sink: &mut dyn EventSink<'_>,
) -> Result<TableNotes, CsvError> {
    let mut notes = TableNotes::default();
    let mut record = Record::new();
    if !reader.read_record(&mut record)? {
        return Ok(notes);
    }
    let mut table = RowsAsTable::open(record.len(), sink);
    table.row(record.fields(), &mut notes);
    while reader.read_record(&mut record)? {
        table.row(record.fields(), &mut notes);
    }
    table.close();
    Ok(notes)
}

/// Rows pushed as one table as they come: the first the header, every
/// other padded or trimmed to the table's width.
pub struct RowsAsTable<'s, 'e> {
    sink: &'s mut dyn EventSink<'e>,
    width: usize,
    in_body: bool,
}

impl<'s, 'e> RowsAsTable<'s, 'e> {
    pub fn open(width: usize, sink: &'s mut dyn EventSink<'e>) -> RowsAsTable<'s, 'e> {
        sink.event(Event::Start(Tag::Table(vec![Alignment::None; width])));
        RowsAsTable {
            sink,
            width,
            in_body: false,
        }
    }

    pub fn row<'c>(&mut self, cells: impl Iterator<Item = &'c str>, notes: &mut TableNotes) {
        let (start, end) = if self.in_body {
            (Tag::TableRow, TagEnd::TableRow)
        } else {
            (Tag::TableHead, TagEnd::TableHead)
        };
        self.in_body = true;
        self.sink.event(Event::Start(start));
        let mut cells = cells.fuse();
        for _ in 0..self.width {
            self.cell(cells.next().unwrap_or(""), notes);
        }
        if cells.next().is_some() {
            notes.trimmed_rows += 1;
        }
        self.sink.event(Event::End(end));
    }

    fn cell(&mut self, cell: &str, notes: &mut TableNotes) {
        let sink = &mut *self.sink;
        sink.event(Event::Start(Tag::TableCell));
        if !cell.is_empty() {
            let has_break = cell.bytes().any(|byte| byte == b'\n' || byte == b'\r');
            if has_break {
                notes.folded_cells += 1;
                let folded = fold_breaks(cell);
                sink.transient(Event::Text(Cow::Owned(folded)));
            } else {
                sink.transient(Event::Text(Cow::Borrowed(cell)));
            }
        }
        sink.event(Event::End(TagEnd::TableCell));
    }

    pub fn close(self) {
        self.sink.event(Event::End(TagEnd::Table));
    }
}

/// Line breaks become single spaces, as a table cell cannot hold them.
fn fold_breaks(cell: &str) -> String {
    let mut out = String::with_capacity(cell.len());
    let mut pending_space = false;
    for character in cell.chars() {
        if character == '\n' || character == '\r' {
            pending_space = true;
            continue;
        }
        if pending_space {
            if !out.is_empty() && !out.ends_with(' ') && character != ' ' {
                out.push(' ');
            }
            pending_space = false;
        }
        out.push(character);
    }
    out
}

/// Writes the first table of a document as records; everything else in
/// the document is skipped. Inline formatting is flattened to its text.
pub struct TableRows<W: Write> {
    writer: CsvWriter<W>,
    /// Cell buffers reused row after row; `count` says how many are live.
    cells: Vec<String>,
    count: usize,
    current: String,
    depth: u32,
    in_table: bool,
    done: bool,
    /// Whether the document holds text outside its first table.
    text_outside: bool,
    failure: Option<io::Error>,
}

impl<W: Write> TableRows<W> {
    pub fn new(sink: W, delimiter: u8) -> TableRows<W> {
        TableRows {
            writer: CsvWriter::with_delimiter(sink, delimiter),
            cells: Vec::new(),
            count: 0,
            current: String::new(),
            depth: 0,
            in_table: false,
            done: false,
            text_outside: false,
            failure: None,
        }
    }

    /// True when the document has text outside the table written.
    pub fn text_outside(&self) -> bool {
        self.text_outside
    }

    /// True when a table was written.
    pub fn found_table(&self) -> bool {
        self.done
    }

    pub fn finish(mut self) -> io::Result<()> {
        if let Some(failure) = self.failure.take() {
            return Err(failure);
        }
        self.writer.flush()
    }

    fn write_row(&mut self) {
        if self.failure.is_some() {
            return;
        }
        let row = self.cells[..self.count].iter().map(String::as_str);
        if let Err(error) = self.writer.write_record(row) {
            self.failure = Some(error);
        }
        self.count = 0;
    }

    fn end_cell(&mut self) {
        if self.count == self.cells.len() {
            self.cells.push(String::new());
        }
        let cell = &mut self.cells[self.count];
        cell.clear();
        std::mem::swap(cell, &mut self.current);
        self.current.clear();
        self.count += 1;
    }
}

impl<W: Write> EventSink<'_> for TableRows<W> {
    /// Cell text is copied into the row as it arrives, so a transient
    /// event needs no owned copy first.
    fn transient(&mut self, event: Event<'_>) {
        self.event(event);
    }

    fn event(&mut self, event: Event<'_>) {
        if !self.in_table && matches!(event, Event::Text(_) | Event::Code(_)) {
            self.text_outside = true;
        }
        if self.done {
            return;
        }
        match event {
            Event::Start(Tag::Table(_)) => {
                if self.depth == 0 {
                    self.in_table = true;
                }
                self.depth += 1;
            }
            Event::End(TagEnd::Table) => {
                self.depth = self.depth.saturating_sub(1);
                if self.depth == 0 && self.in_table {
                    self.in_table = false;
                    self.done = true;
                }
            }
            _ if !self.in_table => {}
            Event::Start(Tag::TableCell) => self.current.clear(),
            Event::End(TagEnd::TableCell) => self.end_cell(),
            Event::End(TagEnd::TableHead) | Event::End(TagEnd::TableRow) => self.write_row(),
            Event::Text(text) | Event::Code(text) => self.current.push_str(&text),
            Event::SoftBreak | Event::HardBreak => self.current.push(' '),
            _ => {}
        }
    }
}

/// Where `StreamedTables` hands each table of a document.
pub trait TableSink {
    /// A table begins: the rows that follow are its rows, until the next.
    fn open(&mut self, name: &str) -> io::Result<()>;

    /// One row of the table opened last, the header row first.
    fn row(&mut self, cells: &[String]) -> io::Result<()>;
}

/// A sink behind a reference is a sink: converters hand `StreamedTables`
/// theirs this way, so the binary carries it once for them all.
impl TableSink for &mut dyn TableSink {
    fn open(&mut self, name: &str) -> io::Result<()> {
        (**self).open(name)
    }

    fn row(&mut self, cells: &[String]) -> io::Result<()> {
        (**self).row(cells)
    }
}

/// Hands a document's tables, every one, to a `TableSink` row by row as
/// the events arrive, so no table is held: only the row being read. The
/// tables are named as `DocumentTables` names them.
pub struct StreamedTables<S: TableSink> {
    sink: S,
    tables: usize,
    heading: Option<String>,
    in_heading: bool,
    /// Whether the document holds text outside its tables, but for the
    /// headings that name them.
    pub text_outside: bool,
    depth: u32,
    /// Cell buffers reused row after row; `count` says how many are live.
    cells: Vec<String>,
    count: usize,
    current: String,
    failure: Option<io::Error>,
}

impl<S: TableSink> StreamedTables<S> {
    pub fn new(sink: S) -> StreamedTables<S> {
        StreamedTables {
            sink,
            tables: 0,
            heading: None,
            in_heading: false,
            text_outside: false,
            depth: 0,
            cells: Vec::new(),
            count: 0,
            current: String::new(),
            failure: None,
        }
    }

    /// Takes back the table opened last as `name`, when what stood for
    /// it is to be read again in full: the next table opened is given
    /// that name and that number, and one after it the next.
    pub fn reopen(&mut self, name: &str) {
        self.tables = self.tables.saturating_sub(1);
        self.heading = Some(name.to_string());
    }

    /// How many tables were handed on, or the first failure of the sink.
    pub fn finish(self) -> io::Result<usize> {
        match self.failure {
            Some(failure) => Err(failure),
            None => Ok(self.tables),
        }
    }

    fn open_table(&mut self) {
        self.tables += 1;
        self.count = 0;
        let number = self.tables;
        let name = self
            .heading
            .take()
            .map(|heading| heading.trim().to_string())
            .filter(|heading| !heading.is_empty())
            .unwrap_or_else(|| format!("Table {number}"));
        if let Err(error) = self.sink.open(&name) {
            self.failure = Some(error);
        }
    }

    fn end_cell(&mut self) {
        if self.count == self.cells.len() {
            self.cells.push(String::new());
        }
        let cell = &mut self.cells[self.count];
        cell.clear();
        std::mem::swap(cell, &mut self.current);
        self.count += 1;
    }

    fn end_row(&mut self) {
        let row = &self.cells[..self.count];
        if let Err(error) = self.sink.row(row) {
            self.failure = Some(error);
        }
        self.count = 0;
    }
}

impl<S: TableSink> EventSink<'_> for StreamedTables<S> {
    /// Cell text is copied into the row as it arrives, so a transient
    /// event needs no owned copy first.
    fn transient(&mut self, event: Event<'_>) {
        self.event(event);
    }

    fn event(&mut self, event: Event<'_>) {
        if self.failure.is_some() {
            return;
        }
        match event {
            Event::Start(Tag::Heading(_)) if self.depth == 0 => {
                self.in_heading = true;
                self.heading = Some(String::new());
            }
            Event::End(TagEnd::Heading(_)) if self.depth == 0 => self.in_heading = false,
            Event::Start(Tag::Table(_)) => {
                if self.depth == 0 {
                    self.open_table();
                }
                self.depth += 1;
            }
            Event::End(TagEnd::Table) => self.depth = self.depth.saturating_sub(1),
            Event::Text(text) | Event::Code(text) if self.in_heading => {
                if let Some(heading) = &mut self.heading {
                    heading.push_str(&text);
                }
            }
            Event::Text(_) | Event::Code(_) if self.depth == 0 => self.text_outside = true,
            _ if self.depth != 1 => {}
            Event::Start(Tag::TableCell) => self.current.clear(),
            Event::End(TagEnd::TableCell) => self.end_cell(),
            Event::End(TagEnd::TableHead) | Event::End(TagEnd::TableRow) => self.end_row(),
            Event::Text(text) | Event::Code(text) => self.current.push_str(&text),
            Event::SoftBreak | Event::HardBreak => self.current.push(' '),
            _ => {}
        }
    }
}

/// A document's tables, every one, each named after the heading before
/// it (`Table N` when none is): what a workbook makes a sheet of each.
#[derive(Debug, Default)]
pub struct DocumentTables {
    pub tables: Vec<(String, Vec<Vec<String>>)>,
    heading: Option<String>,
    in_heading: bool,
    /// Whether the document holds text outside its tables, but for the
    /// headings that name them.
    pub text_outside: bool,
    depth: u32,
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
}

impl DocumentTables {
    pub fn new() -> DocumentTables {
        DocumentTables::default()
    }
}

impl EventSink<'_> for DocumentTables {
    fn transient(&mut self, event: Event<'_>) {
        self.event(event);
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(Tag::Heading(_)) if self.depth == 0 => {
                self.in_heading = true;
                self.heading = Some(String::new());
            }
            Event::End(TagEnd::Heading(_)) if self.depth == 0 => self.in_heading = false,
            Event::Start(Tag::Table(_)) => {
                if self.depth == 0 {
                    self.rows.clear();
                }
                self.depth += 1;
            }
            Event::End(TagEnd::Table) => {
                self.depth = self.depth.saturating_sub(1);
                if self.depth == 0 {
                    let number = self.tables.len() + 1;
                    let name = self
                        .heading
                        .take()
                        .map(|heading| heading.trim().to_string())
                        .filter(|heading| !heading.is_empty())
                        .unwrap_or_else(|| format!("Table {number}"));
                    self.tables.push((name, std::mem::take(&mut self.rows)));
                }
            }
            Event::Text(text) | Event::Code(text) if self.in_heading => {
                if let Some(heading) = &mut self.heading {
                    heading.push_str(&text);
                }
            }
            Event::Text(_) | Event::Code(_) if self.depth == 0 => self.text_outside = true,
            _ if self.depth != 1 => {}
            Event::Start(Tag::TableCell) => self.cell.clear(),
            Event::End(TagEnd::TableCell) => self.row.push(std::mem::take(&mut self.cell)),
            Event::End(TagEnd::TableHead) | Event::End(TagEnd::TableRow) => {
                self.rows.push(std::mem::take(&mut self.row));
            }
            Event::Text(text) | Event::Code(text) => self.cell.push_str(&text),
            Event::SoftBreak | Event::HardBreak => self.cell.push(' '),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_become_a_table_with_the_header_width() {
        let mut reader = CsvReader::new("a,b\n1,\"x\ny\",extra\n2\n".as_bytes());
        let mut events: Vec<Event<'static>> = Vec::new();
        let notes = emit_table(&mut reader, &mut events).unwrap();
        assert_eq!(
            notes,
            TableNotes {
                trimmed_rows: 1,
                folded_cells: 1
            }
        );
        let texts: Vec<String> = events
            .iter()
            .filter_map(|event| match event {
                Event::Text(text) => Some(text.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["a", "b", "1", "x y", "2"]);
        let cells = events
            .iter()
            .filter(|event| **event == Event::Start(Tag::TableCell))
            .count();
        assert_eq!(cells, 6);
    }

    #[test]
    fn the_first_table_comes_out_as_records() {
        let text = "# Title\n\n| a | b |\n|---|---|\n| 1 | **x** y |\n\n| c |\n|---|\n| 2 |\n";
        let mut bytes = Vec::new();
        {
            let mut rows = TableRows::new(&mut bytes, b',');
            crate::io::markdown::parse_into(
                text,
                crate::io::markdown::Options::default(),
                &mut rows,
            );
            assert!(rows.found_table());
            rows.finish().unwrap();
        }
        assert_eq!(String::from_utf8(bytes).unwrap(), "a,b\n1,x y\n");
    }

    /// What a `TableSink` was told, in order.
    #[derive(Default)]
    struct Told {
        steps: Vec<String>,
        fail_on_row: Option<usize>,
        rows: usize,
    }

    impl TableSink for &mut Told {
        fn open(&mut self, name: &str) -> io::Result<()> {
            self.steps.push(format!("open {name}"));
            Ok(())
        }

        fn row(&mut self, cells: &[String]) -> io::Result<()> {
            self.rows += 1;
            if self.fail_on_row == Some(self.rows) {
                return Err(io::Error::other("full"));
            }
            self.steps.push(cells.join("|"));
            Ok(())
        }
    }

    const TWO_TABLES: &str = "# Sales *now*\n\n| a | b |\n|---|---|\n| 1 | **x** y |\n| 2 |\n\ntext\n\n| c |\n|---|\n| 3 |\n";

    #[test]
    fn every_table_is_handed_on_named_like_the_gathered_ones() {
        let mut told = Told::default();
        let mut streamed = StreamedTables::new(&mut told);
        let options = crate::io::markdown::Options::default();
        crate::io::markdown::parse_into(TWO_TABLES, options, &mut streamed);
        assert_eq!(streamed.finish().unwrap(), 2);
        assert_eq!(
            told.steps,
            vec![
                "open Sales now",
                "a|b",
                "1|x y",
                "2|",
                "open Table 2",
                "c",
                "3"
            ]
        );

        let mut gathered = DocumentTables::new();
        crate::io::markdown::parse_into(TWO_TABLES, options, &mut gathered);
        let mut steps = Vec::new();
        for (name, rows) in &gathered.tables {
            steps.push(format!("open {name}"));
            for row in rows {
                steps.push(row.join("|"));
            }
        }
        assert_eq!(told.steps, steps);
    }

    #[test]
    fn a_row_reaches_the_sink_before_the_next_is_read() {
        let mut told = Told::default();
        let mut streamed = StreamedTables::new(&mut told);
        streamed.event(Event::Start(Tag::Table(vec![Alignment::None])));
        assert_eq!(streamed.sink.steps, vec!["open Table 1"]);
        let ends = [TagEnd::TableHead, TagEnd::TableRow, TagEnd::TableRow];
        for (index, end) in ends.into_iter().enumerate() {
            streamed.event(Event::Start(Tag::TableCell));
            streamed.event(Event::Text(Cow::Owned(format!("cell {index}"))));
            streamed.event(Event::End(TagEnd::TableCell));
            streamed.event(Event::End(end));
            assert_eq!(streamed.sink.steps.len(), index + 2);
            assert_eq!(streamed.sink.steps[index + 1], format!("cell {index}"));
        }
    }

    #[test]
    fn the_first_failure_of_the_sink_is_kept() {
        let mut told = Told {
            fail_on_row: Some(2),
            ..Told::default()
        };
        let mut streamed = StreamedTables::new(&mut told);
        let options = crate::io::markdown::Options::default();
        crate::io::markdown::parse_into(TWO_TABLES, options, &mut streamed);
        assert_eq!(streamed.finish().unwrap_err().to_string(), "full");
        assert_eq!(told.steps, vec!["open Sales now", "a|b"]);
    }
}
