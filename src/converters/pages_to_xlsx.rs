//! Pages -> Excel: each table of the document a worksheet, named after
//! the heading before it. The workbook is the one `pages -> markdown ->
//! xlsx` writes, byte for byte, without the document in between: the
//! document is read with a stand-in for each table and taken through
//! Markdown, so headings and the tables' order are that path's own, and
//! each table's rows are then read from the package a tile at a time and
//! written as they come (`io::pages::Tables`). A table whose cells
//! Markdown might change (markup characters, several paragraphs, merged
//! cells) goes through Markdown by itself; a package the table reader
//! cannot read apart goes the whole way round as before. It is not a
//! path of its own: the planner runs it in place of the two converters
//! when a plan is exactly `pages-to-markdown` then `markdown-to-xlsx`
//! (`Converter::joined_with`).

use std::cell::RefCell;
use std::io::{Cursor, Read, Write};

use crate::converter::{ConvertError, Converter, Input, Location, RewindableRead};
use crate::converters::input::read_text_document;
use crate::converters::pages_to_json::package_error;
use crate::document::Document;
use crate::document::left_out;
use crate::document::markdown::emit_events;
use crate::event::Context;
use crate::format::Effort;
use crate::io::csv::{DocumentTables, StreamedTables, TableSink};
use crate::io::markdown::{Event, EventSink, MarkdownWriter, Options, TagEnd, parse_into};
use crate::io::pages::{Lazy, Tables, outline};
use crate::io::xlsx::XlsxWriter;
use crate::io::zip::SeekArchive;

pub struct PagesToXlsx;

pub static PAGES_TO_XLSX: PagesToXlsx = PagesToXlsx;

impl Converter for PagesToXlsx {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut bytes = Vec::new();
        match input {
            // A file: its entries are read as they are needed.
            Input::Rewindable(source) if source.length().is_some() => {
                let length = source.length().unwrap_or(0);
                if tables_to_workbook(source, length, output, context)? {
                    return Ok(());
                }
                source.rewind()?;
                source.read_to_end(&mut bytes)?;
            }
            mut other => {
                other.read_to_end(&mut bytes)?;
                let length = bytes.len() as u64;
                let mut source = Cursor::new(bytes);
                if tables_to_workbook(&mut source, length, output, context)? {
                    return Ok(());
                }
                bytes = source.into_inner();
            }
        }
        // The whole way round, which also says what is wrong with a
        // package that cannot be read.
        let mut markdown = Vec::new();
        let mut source = bytes.as_slice();
        crate::converters::pages_to_markdown::PagesToMarkdown.convert(
            Input::Stream(&mut source),
            &mut markdown,
            context,
        )?;
        drop(bytes);
        let mut source = markdown.as_slice();
        crate::converters::rows_document::MARKDOWN_TO_XLSX.convert(
            Input::Stream(&mut source),
            output,
            context,
        )
    }
}

/// The workbook being written: opened by its first sheet.
struct Book<'o> {
    output: Option<&'o mut dyn Write>,
    writer: Option<XlsxWriter<&'o mut dyn Write>>,
    effort: Effort,
}

impl Book<'_> {
    #[inline(never)]
    fn sheet(&mut self, name: &str) -> std::io::Result<()> {
        match (&mut self.writer, self.output.take()) {
            (Some(writer), _) => writer.next_sheet(name),
            (None, Some(output)) => {
                let mut writer = XlsxWriter::new(output, name, self.effort)?;
                writer.set_first_row(crate::io::sheets::FirstRow::Header);
                self.writer = Some(writer);
                Ok(())
            }
            (None, None) => Ok(()),
        }
    }

    fn row<'c>(&mut self, cells: impl IntoIterator<Item = &'c str>) -> std::io::Result<()> {
        match &mut self.writer {
            Some(writer) => writer.write_row(cells),
            None => Ok(()),
        }
    }
}

/// What the tables of the Markdown being read are: the document's, where
/// each is a stand-in whose name and place are kept for the table read
/// from the package, or one table's own, whose rows are written.
struct Sheets<'o> {
    book: Book<'o>,
    stands_in: bool,
    /// The document's table being read: its name and its rows so far.
    name: Option<String>,
    rows: Vec<Vec<String>>,
}

/// `Sheets` as the sink of the Markdown's tables, while the reading
/// that feeds it also looks at it between tables.
struct Shared<'s, 'o>(&'s RefCell<Sheets<'o>>);

impl TableSink for Shared<'_, '_> {
    fn open(&mut self, name: &str) -> std::io::Result<()> {
        self.0.borrow_mut().open(name)
    }

    fn row(&mut self, cells: &[String]) -> std::io::Result<()> {
        self.0.borrow_mut().row(cells)
    }
}

impl Sheets<'_> {
    fn open(&mut self, name: &str) -> std::io::Result<()> {
        if self.stands_in {
            self.name = Some(name.to_string());
            self.rows.clear();
            return Ok(());
        }
        self.book.sheet(name)
    }

    fn row(&mut self, cells: &[String]) -> std::io::Result<()> {
        if self.stands_in {
            // Held until the table ends: a stand-in is one cell, and a
            // table of the document's own (a chart's data) is small.
            self.rows.push(cells.to_vec());
            return Ok(());
        }
        self.book.row(cells.iter().map(String::as_str))
    }

    /// The table of the document that just ended: the place of the table
    /// it stands for, or, written as the sheet it is, `None`.
    fn close(&mut self, tables: usize) -> std::io::Result<Option<(String, usize)>> {
        let Some(name) = self.name.take() else {
            return Ok(None);
        };
        let rows = std::mem::take(&mut self.rows);
        // A chart's table has two columns or more, and a table without
        // cells is no number.
        if let [row] = rows.as_slice()
            && let [cell] = row.as_slice()
            && let Ok(place) = cell.parse::<usize>()
            && place < tables
        {
            return Ok(Some((name, place)));
        }
        self.book.sheet(&name)?;
        for row in &rows {
            self.book.row(row.iter().map(String::as_str))?;
        }
        Ok(None)
    }
}

fn malformed(message: &str) -> ConvertError {
    ConvertError::Malformed {
        location: Location::default(),
        message: message.to_string(),
    }
}

/// `document` as the Markdown the next converter of the long way reads.
#[inline(never)]
fn markdown_of(document: &Document) -> Result<String, ConvertError> {
    let mut bytes = Vec::new();
    let mut writer = MarkdownWriter::streaming(&mut bytes);
    emit_events(document, &mut writer);
    writer.finish()?;
    // Read as a whole document, an escape would set how everything
    // after it is read; a part cannot tell.
    if crate::io::cjk::has_iso_2022_jp_escape(&bytes) {
        return Err(malformed(
            "the document holds an ISO-2022-JP escape; convert it to Markdown first",
        ));
    }
    let mut source = bytes.as_slice();
    read_text_document(&mut Input::Stream(&mut source))
}

/// The rows of the one table `document` reads back as through Markdown.
fn shown(document: &Document) -> Option<Vec<Vec<String>>> {
    let markdown = markdown_of(document).ok()?;
    let mut tables = DocumentTables::new();
    parse_into(&markdown, Options::default(), &mut tables);
    match tables.tables.as_mut_slice() {
        [(_, rows)] => Some(std::mem::take(rows)),
        _ => None,
    }
}

/// The document's Markdown being read: each table that ends is a
/// stand-in, whose table is read from the package then and there, or a
/// table of the document's own.
struct Reading<'t, 'p, 'r, 's, 'o> {
    named: StreamedTables<&'s mut dyn TableSink>,
    sheets: &'s RefCell<Sheets<'o>>,
    tables: &'t mut Tables<'p, 'r>,
    count: usize,
    failure: Option<ConvertError>,
}

impl EventSink<'_> for Reading<'_, '_, '_, '_, '_> {
    fn transient(&mut self, event: Event<'_>) {
        self.event(event);
    }

    fn event(&mut self, event: Event<'_>) {
        if self.failure.is_some() {
            return;
        }
        let closes_table = matches!(event, Event::End(TagEnd::Table));
        self.named.event(event);
        // A table's own Markdown comes back through here, as itself.
        if closes_table
            && self.sheets.borrow().stands_in
            && let Err(failure) = self.table()
        {
            self.failure = Some(failure);
        }
    }
}

impl Reading<'_, '_, '_, '_, '_> {
    /// The table of the document that just ended.
    fn table(&mut self) -> Result<(), ConvertError> {
        let mut sink = self.sheets.borrow_mut();
        let Some((name, place)) = sink.close(self.count)? else {
            return Ok(());
        };
        let mut opened = false;
        let unfit = self
            .tables
            .read(place, &mut shown, &mut |cells| {
                if !opened {
                    opened = true;
                    sink.book.sheet(&name)?;
                }
                sink.book.row(cells.iter())
            })
            .map_err(package_error)?;
        drop(sink);
        #[cfg(test)]
        tests::count(unfit.is_none());
        if let Some(document) = unfit {
            // The table by itself, the long way: named and numbered as
            // the stand-in was.
            let table = markdown_of(&document)?;
            drop(document);
            self.named.reopen(&name);
            self.sheets.borrow_mut().stands_in = false;
            parse_into(&table, Options::default(), self);
            self.sheets.borrow_mut().stands_in = true;
        }
        Ok(())
    }
}

/// Writes the workbook from the package `source` holds, reading its
/// tables apart from the document. False, with nothing written, when the
/// package is not one this can read so.
fn tables_to_workbook(
    source: &mut dyn RewindableRead,
    length: u64,
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<bool, ConvertError> {
    let Ok(archive) = SeekArchive::open(source, length) else {
        return Ok(false);
    };
    let Ok(Some(mut lazy)) = Lazy::open(archive) else {
        return Ok(false);
    };
    let Ok(Some(outlined)) = outline(&mut lazy) else {
        return Ok(false);
    };
    let Ok(markdown) = markdown_of(&outlined.document) else {
        return Ok(false);
    };
    let mut left_out = left_out::of(&outlined.document, left_out::Target::Markdown);
    drop(outlined.document);
    let count = outlined.models.len();
    let mut tables = Tables::new(lazy, &outlined.package, outlined.models);
    let book = Book {
        output: Some(output),
        writer: None,
        effort: context.options.effort.unwrap_or_default(),
    };
    let sheets = RefCell::new(Sheets {
        book,
        stands_in: true,
        name: None,
        rows: Vec::new(),
    });
    let mut shared = Shared(&sheets);
    let mut reading = Reading {
        named: StreamedTables::new(&mut shared as &mut dyn TableSink),
        sheets: &sheets,
        tables: &mut tables,
        count,
        failure: None,
    };
    parse_into(&markdown, Options::default(), &mut reading);
    if let Some(failure) = reading.failure {
        return Err(failure);
    }
    let has_text_outside = reading.named.text_outside;
    reading.named.finish()?;
    left_out.add_all(&tables.left_out);
    // As the two converters this stands for say it.
    left_out.report("pages-to-markdown", context);
    crate::converters::rows_document::report_text_outside(
        has_text_outside,
        "markdown-to-xlsx",
        context,
    );
    let book = sheets.into_inner().book;
    let writer = match (book.writer, book.output) {
        (Some(writer), _) => writer,
        (None, Some(output)) => {
            crate::converters::rows_document::without_table(
                &markdown,
                "the workbook has one empty sheet",
                context,
            )?;
            XlsxWriter::new(output, "Sheet1", book.effort)?
        }
        (None, None) => return Ok(true),
    };
    let (output, overflows) = writer.finish()?;
    output.flush()?;
    crate::converters::sheets::report("markdown-to-xlsx", overflows, context);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::ConvertOptions;
    use crate::converters::markdown_to_pages::MarkdownToPages;
    use crate::converters::pages_to_markdown::PagesToMarkdown;
    use crate::converters::rows_document::MARKDOWN_TO_XLSX;
    use crate::event::NullSink;
    use crate::io::markdown::{Alignment, Tag, push_markdown};
    use crate::io::pages::document::reads_back_as_itself;
    use std::borrow::Cow;
    use std::cell::Cell;

    thread_local! {
        /// Tables read from their tiles, and tables sent through Markdown.
        static READ: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }

    pub(super) fn count(direct: bool) {
        READ.with(|read| {
            let (tiles, markdown) = read.get();
            read.set(if direct {
                (tiles + 1, markdown)
            } else {
                (tiles, markdown + 1)
            });
        });
    }

    fn run(converter: &dyn Converter, input: &[u8]) -> Result<Vec<u8>, String> {
        let mut source = input;
        let mut output = Vec::new();
        let options = ConvertOptions::default();
        let mut sink = NullSink;
        let mut context = Context::new(&mut sink, &options);
        converter
            .convert(Input::Stream(&mut source), &mut output, &mut context)
            .map_err(|error| error.to_string())?;
        Ok(output)
    }

    /// The workbook by the two converters, one after the other.
    fn long_way(pages: &[u8]) -> Result<Vec<u8>, String> {
        let markdown = run(&PagesToMarkdown, pages)?;
        run(&MARKDOWN_TO_XLSX, &markdown)
    }

    /// The workbook by the tables' own reader, which must take the
    /// package, with how many tables it read from their tiles and how
    /// many it sent through Markdown.
    fn short_way(pages: &[u8]) -> (Vec<u8>, usize, usize) {
        READ.with(|read| read.set((0, 0)));
        let mut source = Cursor::new(pages);
        let mut output = Vec::new();
        let options = ConvertOptions::default();
        let mut sink = NullSink;
        let mut context = Context::new(&mut sink, &options);
        let length = pages.len() as u64;
        let taken = tables_to_workbook(&mut source, length, &mut output, &mut context);
        assert_eq!(taken.map_err(|error| error.to_string()), Ok(true));
        let (tiles, markdown) = READ.with(Cell::get);
        (output, tiles, markdown)
    }

    fn fixtures(folder: &str) -> Vec<std::path::PathBuf> {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("tests/fixtures");
        path.push(folder);
        let mut found: Vec<_> = std::fs::read_dir(&path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "pages")
            })
            .collect();
        found.sort();
        found
    }

    /// What `converter` says of `input`: its losses, then its warnings.
    fn said(converter: &dyn Converter, input: &[u8]) -> (Vec<String>, Vec<u8>) {
        let mut source = input;
        let mut output = Vec::new();
        let options = ConvertOptions::default();
        let mut sink = crate::event::CollectingSink::new();
        let mut context = Context::new(&mut sink, &options);
        converter
            .convert(Input::Stream(&mut source), &mut output, &mut context)
            .unwrap();
        let said = sink.events().iter().filter_map(|event| match event {
            crate::event::Event::LossDetected {
                converter,
                description,
                ..
            } => Some(format!("{converter}: {description}")),
            crate::event::Event::Warning { message } => Some(message.clone()),
            _ => None,
        });
        (said.collect(), output)
    }

    #[test]
    fn the_same_is_said_as_the_long_way_says() {
        let mut lines = 0;
        for name in ["native-scripted", "table", "native-objects", "everything"] {
            let path = format!("tests/fixtures/pages/{name}.pages");
            let pages = std::fs::read(path).unwrap();
            let (mut expected, markdown) = said(&PagesToMarkdown, &pages);
            expected.extend(said(&MARKDOWN_TO_XLSX, &markdown).0);
            assert_eq!(said(&PAGES_TO_XLSX, &pages).0, expected, "{name}");
            lines += expected.len();
        }
        assert!(lines > 4);
    }

    #[test]
    fn every_fixture_gives_the_workbook_of_the_long_way() {
        let fixtures = fixtures("pages");
        assert!(fixtures.len() > 20);
        let mut tables = 0;
        let mut without_tables = 0;
        for path in fixtures {
            let pages = std::fs::read(&path).unwrap();
            let expected = match long_way(&pages) {
                Ok(expected) => expected,
                // A document without a table fails both ways, the same.
                Err(failure) => {
                    assert_eq!(failure, "the document has no table to convert");
                    assert_eq!(run(&PAGES_TO_XLSX, &pages), Err(failure));
                    without_tables += 1;
                    continue;
                }
            };
            let (workbook, tiles, markdown) = short_way(&pages);
            assert!(workbook == expected, "{}", path.display());
            // And through the converter, from a stream and from a source
            // that seeks.
            assert!(run(&PAGES_TO_XLSX, &pages).unwrap() == expected);
            let mut source = Cursor::new(pages.as_slice());
            let mut output = Vec::new();
            let options = ConvertOptions::default();
            let mut sink = NullSink;
            let mut context = Context::new(&mut sink, &options);
            PAGES_TO_XLSX
                .convert(Input::Rewindable(&mut source), &mut output, &mut context)
                .unwrap();
            assert!(output == expected, "{}", path.display());
            tables += tiles + markdown;
        }
        assert!(tables >= 4, "the fixtures hold tables: {tables}");
        assert!(without_tables > 0, "some fixtures hold no table");
    }

    /// Markdown of tables of `width` columns, one for every `rows` rows of
    /// `cells`, each under a heading, the cells in `mark` (`*`, `**`, or
    /// nothing); the first row of a table is its header.
    fn tables_of(cells: &[&str], width: usize, rows: usize, mark: Option<Tag<'static>>) -> String {
        let mut events = Vec::new();
        for (number, table) in cells.chunks(width * rows).enumerate() {
            events.push(Event::Start(Tag::Heading(2)));
            events.push(Event::Text(Cow::Owned(format!("Table {number} of them"))));
            events.push(Event::End(TagEnd::Heading(2)));
            events.push(Event::Start(Tag::Table(vec![Alignment::None; width])));
            for (index, row) in table.chunks(width).enumerate() {
                let (start, end) = match index {
                    0 => (Tag::TableHead, TagEnd::TableHead),
                    _ => (Tag::TableRow, TagEnd::TableRow),
                };
                events.push(Event::Start(start));
                for column in 0..width {
                    events.push(Event::Start(Tag::TableCell));
                    let cell = row.get(column).copied().unwrap_or("");
                    if let Some(mark) = mark.clone().filter(|_| !cell.is_empty()) {
                        let end = match mark {
                            Tag::Strong => TagEnd::Strong,
                            _ => TagEnd::Emphasis,
                        };
                        events.push(Event::Start(mark));
                        events.push(Event::Text(Cow::Borrowed(cell)));
                        events.push(Event::End(end));
                    } else if !cell.is_empty() {
                        events.push(Event::Text(Cow::Borrowed(cell)));
                    }
                    events.push(Event::End(TagEnd::TableCell));
                }
                events.push(Event::End(end));
            }
            events.push(Event::End(TagEnd::Table));
        }
        let mut markdown = String::new();
        push_markdown(&mut markdown, events.into_iter());
        markdown
    }

    /// Checks the two ways give one workbook for tables of `cells`, plain
    /// and marked; returns the tables read from tiles and those sent
    /// through Markdown.
    fn same_both_ways(cells: &[&str], width: usize, rows: usize) -> (usize, usize) {
        let mut counts = (0, 0);
        for mark in [None, Some(Tag::Emphasis), Some(Tag::Strong)] {
            let markdown = tables_of(cells, width, rows, mark.clone());
            let pages = run(&MarkdownToPages, markdown.as_bytes()).unwrap();
            let expected = long_way(&pages).unwrap();
            let (workbook, tiles, through) = short_way(&pages);
            assert!(workbook == expected, "cells {cells:?} in {mark:?}");
            counts.0 += tiles;
            counts.1 += through;
        }
        counts
    }

    /// Strings of the characters a cell may hold, one by one and in
    /// pairs, with what a cell of data and a cell of trouble look like.
    fn candidates() -> Vec<String> {
        let mut characters: Vec<char> = (0x20u8..0x7F).map(char::from).collect();
        characters.extend("\t\u{a0}é“”—…€東ب\u{200b}\u{2028}\u{3000}\u{feff}".chars());
        let mut texts: Vec<String> = Vec::new();
        for first in &characters {
            texts.push(first.to_string());
            texts.push(format!("a{first}"));
            texts.push(format!("{first}b"));
            texts.push(format!("a{first}b"));
            texts.push(format!("{first}{first}"));
        }
        // Every pair of the marks: where one changes what the next means.
        let marks: Vec<char> = characters
            .iter()
            .copied()
            .filter(|character| !character.is_alphanumeric())
            .collect();
        for first in &marks {
            for second in &marks {
                texts.push(format!("{first}{second}"));
                texts.push(format!("x{first}{second}y"));
            }
        }
        let whole = [
            "",
            "TRUE",
            "FALSE",
            "true",
            "0",
            "007",
            "-1.5",
            "1e5",
            "1.",
            "1)",
            "12.50",
            "2024-08-08",
            "2024-08-08T14:35:00",
            "14:35:00",
            "http://example.com",
            "see https://example.com/a?b=1.",
            "www.example.com",
            "WWW.Example.org",
            "user@example.com",
            "mailto:user@example.com",
            "ftp://x",
            "xmpp:a@b",
            "a  b",
            "a   b",
            "Alpha Beta",
            "x: y",
            "a. b",
            "#1",
            "1. one",
            "- item",
            "+ item",
            "> quote",
            "= x",
            "---",
            "***",
            "___",
            "```",
            "~~~",
            "<b>",
            "&amp;",
            "&#32;",
            "[x](y)",
            "![x](y)",
            "[^1]",
            "\\|",
            "a|b|c",
            "`code`",
            "~~no~~",
            "$x$",
            "x^2^",
            "H~2~O",
            "==x==",
            ":smile:",
            "{.class}",
            "a\\",
            "\\a",
            "*",
            "**",
            "_",
            "__",
            "a_b_c",
            "snake_case_name",
            "2*3*4",
            "100%",
            "50 %",
            "(c)",
            "--",
            "...",
            "'q'",
            "\"q\"",
            "東京 都",
            "naïve café",
            "Ελληνικά",
            "العربية",
            "emoji 😀",
            "a\u{301}",
            "x\u{200d}y",
        ];
        texts.extend(whole.iter().map(|text| text.to_string()));
        texts
    }

    #[test]
    fn tables_of_every_kind_of_cell_give_the_workbook_of_the_long_way() {
        let texts = candidates();
        let (simple, marked): (Vec<&str>, Vec<&str>) = texts
            .iter()
            .map(String::as_str)
            .partition(|text| reads_back_as_itself(text));
        assert!(simple.len() > 1500 && marked.len() > 2000);
        // Cells that Markdown carries as they are: every table is read
        // from its tiles, plain and marked, and is the long way's.
        let tables = simple.len().div_ceil(6 * 60);
        assert_eq!(same_both_ways(&simple, 6, 60), (3 * tables, 0));
        // The rest, some to a table: whatever Markdown does to one of them
        // the short way does too, by sending the table that way.
        let (tiles, through) = same_both_ways(&marked, 5, 8);
        assert!(
            through > tiles,
            "{tiles} from tiles, {through} through Markdown"
        );
        // Tables of the two kinds in turn, each cut off mid-row where
        // it has a cell Markdown changes: nothing of one reaches the next.
        let mut mixed: Vec<&str> = Vec::new();
        for (index, text) in simple.iter().take(240).enumerate() {
            let troubled = (index / 12) % 2 == 1 && index % 12 == 7;
            mixed.push(if troubled { "a|b *c*" } else { text });
        }
        assert_eq!(same_both_ways(&mixed, 4, 3), (30, 30));
        // One column, and rows without cells.
        assert_eq!(same_both_ways(&["a", "", "", "b", ""], 1, 5), (3, 0));
        assert_eq!(same_both_ways(&["", "", "", ""], 2, 2), (3, 0));
    }

    #[test]
    fn a_table_longer_than_what_is_held_is_read_twice_or_sent_whole() {
        // Past four megabytes of text, the rest of a table is checked
        // without being held, then read again.
        let long = "word ".repeat(70) + "end";
        let mut cells: Vec<&str> = vec![long.as_str(); 6 * 2500];
        assert!(cells.len() * long.len() > 5 << 20);
        let markdown = tables_of(&cells, 6, 2500, None);
        let pages = run(&MarkdownToPages, markdown.as_bytes()).unwrap();
        let expected = long_way(&pages).unwrap();
        let (workbook, tiles, through) = short_way(&pages);
        assert!(workbook == expected);
        assert_eq!((tiles, through), (1, 0));
        // A last cell that Markdown changes sends the whole table round,
        // with nothing of it written before.
        cells.pop();
        cells.push("a|b *c*");
        let markdown = tables_of(&cells, 6, 2500, None);
        let pages = run(&MarkdownToPages, markdown.as_bytes()).unwrap();
        let expected = long_way(&pages).unwrap();
        let (workbook, tiles, through) = short_way(&pages);
        assert!(workbook == expected);
        assert_eq!((tiles, through), (0, 1));
    }

    #[test]
    fn a_document_without_tables_and_a_broken_package_end_as_the_long_way_does() {
        let pages = run(&MarkdownToPages, b"# Only text\n\nNo table here.\n").unwrap();
        let expected = long_way(&pages);
        assert_eq!(
            expected,
            Err("the document has no table to convert".to_string())
        );
        assert_eq!(run(&PAGES_TO_XLSX, &pages), expected);
        let mut source = Cursor::new(pages.as_slice());
        let mut output = Vec::new();
        let options = ConvertOptions::default();
        let mut sink = NullSink;
        let mut context = Context::new(&mut sink, &options);
        let seeking =
            PAGES_TO_XLSX.convert(Input::Rewindable(&mut source), &mut output, &mut context);
        assert_eq!(
            seeking.map_err(|error| error.to_string()),
            expected.map(|_| ())
        );
        // What cannot be read apart is left to the long way, error and all.
        for broken in [&pages[..pages.len() / 2], &b"not a package"[..], &[]] {
            let expected = long_way(broken);
            assert!(expected.is_err());
            assert_eq!(run(&PAGES_TO_XLSX, broken), expected);
        }
        // A stream that does not decompress: nothing is written first.
        let mut damaged = pages.clone();
        let at = damaged
            .windows(18)
            .position(|window| window == b"Index/Document.iwa")
            .unwrap();
        for byte in &mut damaged[at + 30..at + 60] {
            *byte ^= 0x5A;
        }
        assert_eq!(run(&PAGES_TO_XLSX, &damaged), long_way(&damaged));
    }
}
