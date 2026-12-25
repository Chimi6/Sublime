//! The bridge between rows and documents: CSV and TSV into the document
//! hub as a Markdown table (so a spreadsheet reaches HTML, Word, and every
//! document format), and a document's tables out as rows: each its own CSV,
//! or each a sheet of one workbook.

use std::io::Write;

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Parts, Tier};
use crate::converters::input::read_text_document;
use crate::event::Context;
use crate::format::Format;
use crate::format::formats;
use crate::io::csv::{
    CsvReader, CsvWriter, DocumentTables, StreamedTables, TableRows, TableSink, emit_table,
};
use crate::io::markdown::{MarkdownWriter, Options, parse_into};

/// Rows -> Markdown: one table, the first row as its header.
pub struct RowsToMarkdown {
    pub name: &'static str,
    pub from: &'static Format,
    pub delimiter: u8,
}

const ROWS_TO_MARKDOWN_NOTE: &str = "one table with the first row as the header; rows are padded or cut to the header's width and line breaks inside cells become spaces";

pub static CSV_TO_MARKDOWN: RowsToMarkdown = RowsToMarkdown {
    name: "csv-to-markdown",
    from: &formats::CSV,
    delimiter: b',',
};

pub static TSV_TO_MARKDOWN: RowsToMarkdown = RowsToMarkdown {
    name: "tsv-to-markdown",
    from: &formats::TSV,
    delimiter: b'\t',
};

impl Converter for RowsToMarkdown {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut rest = None;
        let (delimiter, input) =
            crate::converters::input::delimited_input(input, self.delimiter, context, &mut rest)?;
        // Through `dyn Read`: one CSV reader in the binary for every source.
        let mut input = input;
        let mut reader = CsvReader::with_delimiter(&mut input as &mut dyn std::io::Read, delimiter);
        let mut writer = MarkdownWriter::streaming(output);
        let notes = emit_table(&mut reader, &mut writer)?;
        writer.finish()?;
        output.flush()?;
        if notes.trimmed_rows > 0 {
            context.loss(
                self.name,
                Location::default(),
                format!(
                    "{} row(s) had more cells than the header; the extra cells were dropped",
                    notes.trimmed_rows
                ),
            );
        }
        if notes.folded_cells > 0 {
            context.loss(
                self.name,
                Location::default(),
                format!(
                    "{} cell(s) held line breaks, folded to spaces",
                    notes.folded_cells
                ),
            );
        }
        Ok(())
    }
}

impl RowsToMarkdown {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: &formats::MARKDOWN,
            fidelity: Fidelity::Conditional(ROWS_TO_MARKDOWN_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }
}

/// The failure of a document without a table going to a format that holds
/// only tables: everything in it would be dropped, and an empty file,
/// sheet or array would pass for a conversion.
pub(crate) fn no_table() -> ConvertError {
    ConvertError::Unsupported("the document has no table to convert".to_string())
}

/// What a document (`text`, as Markdown) without a table comes to: a
/// failure when it holds anything, since none of it is carried; when it
/// is empty, the empty output `emptied` describes, which is all of it.
pub(crate) fn without_table(
    text: &str,
    emptied: &str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    if text.trim().is_empty() {
        context.warning(format!("the document has no table; {emptied}"));
        return Ok(());
    }
    Err(no_table())
}

/// Reports the text of a document that is in none of its tables.
pub(crate) fn report_text_outside(
    is_there: bool,
    converter: &'static str,
    context: &mut Context<'_>,
) {
    if is_there {
        let message = "the document's text outside its tables is dropped";
        context.loss(converter, Location::default(), message);
    }
}

/// Markdown -> rows: the document's first table.
pub struct MarkdownToRows {
    pub name: &'static str,
    pub to: &'static Format,
    pub delimiter: u8,
}

const MARKDOWN_TO_ROWS_NOTE: &str = "each of the document's tables its own file, named after the heading before it, inline formatting flattened to text; everything else in the document is dropped";

pub static MARKDOWN_TO_CSV: MarkdownToRows = MarkdownToRows {
    name: "markdown-to-csv",
    to: &formats::CSV,
    delimiter: b',',
};

pub static MARKDOWN_TO_TSV: MarkdownToRows = MarkdownToRows {
    name: "markdown-to-tsv",
    to: &formats::TSV,
    delimiter: b'\t',
};

impl Converter for MarkdownToRows {
    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let text = read_text_document(&mut input)?;
        let mut rows = TableRows::new(output, self.delimiter);
        parse_into(&text, Options::default(), &mut rows);
        let found = rows.found_table();
        let is_partial = rows.text_outside();
        rows.finish()?;
        if !found {
            without_table(&text, "the output is empty", context)?;
        }
        if is_partial {
            let message = "the first table is kept; the rest of the document is dropped";
            context.loss(self.name, Location::default(), message);
        }
        Ok(())
    }

    fn splits(&self) -> bool {
        true
    }

    fn convert_parts(
        &self,
        mut input: Input<'_>,
        parts: &mut dyn Parts,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let text = read_text_document(&mut input)?;
        let delimiter = crate::converters::input::written_delimiter(self.delimiter, context);
        let mut rows = PartRows {
            parts: &mut *parts,
            delimiter,
            line: Vec::new(),
        };
        let mut tables = StreamedTables::new(&mut rows as &mut dyn TableSink);
        parse_into(&text, Options::default(), &mut tables);
        report_text_outside(tables.text_outside, self.name, context);
        let found = tables.finish()?;
        if found == 0 {
            without_table(&text, "the output is empty", context)?;
            parts.part("")?;
        }
        Ok(())
    }
}

/// Each table a part, its rows written as they arrive: the tables of a
/// document are never held, however long one is.
struct PartRows<'p> {
    parts: &'p mut dyn Parts,
    delimiter: u8,
    /// One row as delimited text, reused: a row is one write to the part.
    line: Vec<u8>,
}

impl TableSink for PartRows<'_> {
    fn open(&mut self, name: &str) -> std::io::Result<()> {
        self.parts.part(name)?;
        Ok(())
    }

    fn row(&mut self, cells: &[String]) -> std::io::Result<()> {
        self.line.clear();
        let mut writer = CsvWriter::with_delimiter(&mut self.line, self.delimiter);
        writer.write_record(cells.iter().map(String::as_str))?;
        let output = self.parts.current()?;
        output.write_all(&self.line)
    }
}

impl MarkdownToRows {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: &formats::MARKDOWN,
            to: self.to,
            fidelity: Fidelity::Lossy(MARKDOWN_TO_ROWS_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }
}

/// Markdown -> workbook: every table a sheet, named after the heading
/// before it.
pub struct MarkdownToXlsx;

pub static MARKDOWN_TO_XLSX: MarkdownToXlsx = MarkdownToXlsx;

const MARKDOWN_TO_XLSX_NOTE: &str = crate::converters::sheets::workbook_note!(
    "each of the document's tables a sheet, named after the heading before it, inline formatting flattened to text, decimals as numbers, ISO dates as dates, and TRUE and FALSE as booleans; everything else in the document is dropped"
);

impl Converter for MarkdownToXlsx {
    /// Sheets are named after the headings, not `--sheet`.
    fn options(&self, _from: &'static Format, _to: &'static Format) -> Vec<crate::format::Setting> {
        vec![crate::format::Setting::Effort]
    }

    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let text = read_text_document(&mut input)?;
        let mut tables = DocumentTables::new();
        parse_into(&text, Options::default(), &mut tables);
        if tables.tables.is_empty() {
            without_table(&text, "the workbook has one empty sheet", context)?;
        }
        report_text_outside(tables.text_outside, "markdown-to-xlsx", context);
        let first = tables
            .tables
            .first()
            .map_or("Sheet1", |(name, _)| name.as_str());
        let mut writer = crate::io::xlsx::XlsxWriter::new(
            &mut *output,
            first,
            context.options.effort.unwrap_or_default(),
        )?;
        writer.set_first_row(crate::io::sheets::FirstRow::Header);
        writer.expect_sheets(
            &mut std::iter::once(first)
                .chain(tables.tables.iter().skip(1).map(|(name, _)| name.as_str())),
        );
        for (index, (name, rows)) in tables.tables.iter().enumerate() {
            if index > 0 {
                writer.next_sheet(name)?;
            }
            for row in rows {
                writer.write_row(row.iter().map(String::as_str))?;
            }
        }
        let (_, overflows) = writer.finish()?;
        output.flush()?;
        crate::converters::sheets::report("markdown-to-xlsx", overflows, context);
        Ok(())
    }
}

impl MarkdownToXlsx {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: "markdown-to-xlsx",
            from: &formats::MARKDOWN,
            to: &formats::XLSX,
            fidelity: Fidelity::Lossy(MARKDOWN_TO_XLSX_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }
}

/// Tables (each as CSV) as Markdown: one table alone, several each under a
/// heading of its name.
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub fn tables_to_markdown(
    tables: &[(String, Vec<u8>)],
    output: &mut dyn Write,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let headed = tables.len() > 1;
    for (position, (name, csv)) in tables.iter().enumerate() {
        if position > 0 {
            output.write_all(b"\n")?;
        }
        if headed {
            write_heading(name, output)?;
        }
        let mut source: &[u8] = csv;
        CSV_TO_MARKDOWN.convert(Input::Stream(&mut source), output, context)?;
    }
    output.flush()?;
    Ok(())
}

/// The heading a table's name makes, the name kept from being markup.
#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub(crate) fn write_heading(name: &str, output: &mut dyn Write) -> std::io::Result<()> {
    let mut heading = String::from("# ");
    for character in name.chars() {
        // Characters Markdown would read as markup.
        if "\\`*_[]#<>|".contains(character) {
            heading.push('\\');
        }
        heading.push(character);
    }
    heading.push_str("\n\n");
    output.write_all(heading.as_bytes())
}

/// JSON -> Markdown: an array of objects as one table, an object of such
/// arrays (a workbook's sheets) as a table under a heading per member.
pub struct JsonToMarkdown;

pub static JSON_TO_MARKDOWN: JsonToMarkdown = JsonToMarkdown;

const JSON_TO_MARKDOWN_NOTE: &str = "an array of objects as one table, an object of such arrays as a table under a heading per member; keys become the header row, nested values JSON text, and line breaks inside cells spaces";

impl Converter for JsonToMarkdown {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut tables = crate::converter::MemoryParts::default();
        crate::converters::json_to_csv::JSON_TO_CSV.convert_parts(input, &mut tables, context)?;
        tables_to_markdown(&tables.parts, output, context)
    }
}

impl JsonToMarkdown {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: "json-to-markdown",
            from: &formats::JSON,
            to: &formats::MARKDOWN,
            fidelity: Fidelity::Conditional(JSON_TO_MARKDOWN_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }
}

/// Markdown -> JSON of its tables: one table as an array of objects keyed
/// by its header, several as an object of such arrays keyed by the heading
/// before each.
pub struct MarkdownTablesToJson;

pub static MARKDOWN_TABLES_TO_JSON: MarkdownTablesToJson = MarkdownTablesToJson;

const TABLES_TO_JSON_NOTE: &str = "the document's tables only: one as an array of objects keyed by its header, several as an object of such arrays keyed by the heading before each; inline formatting is flattened to text and everything else in the document is dropped";

impl Converter for MarkdownTablesToJson {
    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let text = read_text_document(&mut input)?;
        let mut collected = DocumentTables::new();
        parse_into(&text, Options::default(), &mut collected);
        if collected.tables.is_empty() {
            without_table(&text, "the output is an empty array", context)?;
            output.write_all(b"[]")?;
            return Ok(());
        }
        report_text_outside(collected.text_outside, "markdown-tables-to-json", context);
        let mut tables: Vec<(String, Vec<u8>)> = Vec::new();
        for (name, rows) in &collected.tables {
            let mut csv = Vec::new();
            {
                let mut writer = CsvWriter::new(&mut csv);
                for row in rows {
                    writer.write_record(row.iter().map(String::as_str))?;
                }
                writer.flush()?;
            }
            tables.push((name.clone(), csv));
        }
        crate::converters::csv_to_json::tables_to_json(&tables, output, context)
    }
}

impl MarkdownTablesToJson {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: "markdown-tables-to-json",
            from: &formats::MARKDOWN,
            to: &formats::JSON,
            fidelity: Fidelity::Lossy(TABLES_TO_JSON_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }
}

/// Tables as Markdown, in a build without the documents family.
#[cfg(not(any(feature = "documents", not(feature = "trimmed"))))]
pub fn tables_to_markdown(
    _tables: &[(String, Vec<u8>)],
    _output: &mut dyn Write,
    _context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    Err(ConvertError::Unsupported(
        "Markdown is not in this build".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declares_contracts() {
        assert_eq!(CSV_TO_MARKDOWN.entry().name, "csv-to-markdown");
        assert_eq!(TSV_TO_MARKDOWN.entry().from.id, "tsv");
        assert_eq!(CSV_TO_MARKDOWN.entry().to.id, "markdown");
        assert_eq!(MARKDOWN_TO_CSV.entry().from.id, "markdown");
        assert_eq!(MARKDOWN_TO_TSV.entry().to.id, "tsv");
        assert!(matches!(
            MARKDOWN_TO_CSV.entry().fidelity,
            Fidelity::Lossy(_)
        ));
    }
}
