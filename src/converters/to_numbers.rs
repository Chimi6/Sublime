//! Rows -> Numbers (`io::pages::write_numbers_to`): delimited rows as one
//! sheet of one table, a workbook as a sheet per worksheet, JSON as a sheet
//! per table (an object of arrays a sheet per member), and a document's
//! tables as tables of one sheet, each named after the heading before it.
//! Cells are typed by their text: plain decimals are numbers, ISO 8601
//! dates and dates with times are dates, `TRUE` and `FALSE` are booleans.
//! A workbook's cells keep their number formats (`format::from_excel`) and
//! its merged ranges.

use std::io::{Read, Write};

use crate::converter::MemoryParts;
use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Tier};
use crate::converters::pages_to_json::package_error;
use crate::event::Context;
use crate::format::Format;
use crate::format::formats;
use crate::io::csv::{CsvReader, DocumentTables, Record};
use crate::io::markdown::{Options, parse_into};
use crate::io::pages::{NumbersRows, NumbersSheet, NumbersTable, write_numbers_to};
use crate::io::sheets::{Beyond, FirstRow};
use crate::io::xlsx::Workbook;

const NOTE: &str = crate::converters::sheets::numbers_note!(
    "a sheet per worksheet (delimited rows one sheet, JSON a sheet per table), each one table with its first row the header; plain decimals become numbers, ISO 8601 dates and dates with times dates, TRUE and FALSE booleans, everything else text; a workbook's number and date formats where Numbers has the same (decimals, currency, percent, scientific, fraction, date patterns) and its merged cells; Numbers' default table style otherwise"
);
const DOCUMENT_NOTE: &str = crate::converters::sheets::numbers_note!(
    "the document's tables as tables of one sheet, each named after the heading before it, its first row the header; plain decimals become numbers, ISO 8601 dates and dates with times dates, TRUE and FALSE booleans, everything else text; everything but the tables is dropped"
);

#[derive(Clone, Copy)]
enum Source {
    /// Delimited rows, by their column delimiter.
    Delimited(u8),
    Workbook,
    Json,
    Document,
}

pub struct ToNumbers {
    name: &'static str,
    from: &'static Format,
    source: Source,
}

pub static CSV_TO_NUMBERS: ToNumbers = ToNumbers {
    name: "csv-to-numbers",
    from: &formats::CSV,
    source: Source::Delimited(b','),
};

pub static TSV_TO_NUMBERS: ToNumbers = ToNumbers {
    name: "tsv-to-numbers",
    from: &formats::TSV,
    source: Source::Delimited(b'\t'),
};

pub static XLSX_TO_NUMBERS: ToNumbers = ToNumbers {
    name: "xlsx-to-numbers",
    from: &formats::XLSX,
    source: Source::Workbook,
};

pub static JSON_TO_NUMBERS: ToNumbers = ToNumbers {
    name: "json-to-numbers",
    from: &formats::JSON,
    source: Source::Json,
};

pub static MARKDOWN_TO_NUMBERS: ToNumbers = ToNumbers {
    name: "markdown-to-numbers",
    from: &formats::MARKDOWN,
    source: Source::Document,
};

impl Converter for ToNumbers {
    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut sheets = match self.source {
            Source::Delimited(delimiter) => {
                let mut rest = None;
                let (delimiter, mut input) = crate::converters::input::delimited_input(
                    input, delimiter, context, &mut rest,
                )?;
                vec![one_table(
                    "Sheet 1",
                    "Table 1",
                    read_rows(&mut input, delimiter)?,
                )]
            }
            Source::Workbook => {
                let mut bytes = Vec::new();
                input.read_to_end(&mut bytes)?;
                let workbook = Workbook::open(&bytes)?;
                let names: Vec<String> = workbook
                    .sheet_names()
                    .into_iter()
                    .map(str::to_string)
                    .collect();
                let picked: Vec<usize> = match context.options.sheet.as_deref() {
                    Some(selector) => vec![workbook.select(Some(selector))?],
                    None => (0..names.len()).collect(),
                };
                let mut sheets = Vec::with_capacity(picked.len());
                for sheet in picked {
                    let (table, beyond) = workbook_table(&workbook, sheet)?;
                    let name = &names[sheet];
                    crate::converters::sheets::report_beyond(self.name, name, beyond, context);
                    sheets.push(NumbersSheet {
                        name: name.clone(),
                        tables: vec![table],
                    });
                }
                workbook.left_out().report(self.name, context);
                sheets
            }
            Source::Json => {
                let mut parts = MemoryParts::default();
                crate::converters::json_to_csv::JSON_TO_CSV
                    .convert_parts(input, &mut parts, context)?;
                let mut sheets = Vec::with_capacity(parts.parts.len());
                for (index, (name, csv)) in parts.parts.iter().enumerate() {
                    let name = if name.is_empty() {
                        format!("Sheet {}", index + 1)
                    } else {
                        name.clone()
                    };
                    sheets.push(one_table(
                        &name,
                        "Table 1",
                        // As `JSON_TO_CSV` wrote it, `--delimiter` and all.
                        read_rows(
                            &mut csv.as_slice(),
                            crate::converters::input::written_delimiter(b',', context),
                        )?,
                    ));
                }
                sheets
            }
            Source::Document => {
                let text = crate::converters::input::read_text_document(&mut input)?;
                let mut found = DocumentTables::new();
                parse_into(&text, Options::default(), &mut found);
                if found.tables.is_empty() {
                    crate::converters::rows_document::without_table(
                        &text,
                        "the sheet has one empty table",
                        context,
                    )?;
                }
                crate::converters::rows_document::report_text_outside(
                    found.text_outside,
                    self.name,
                    context,
                );
                vec![NumbersSheet {
                    name: "Sheet 1".to_string(),
                    tables: found
                        .tables
                        .into_iter()
                        .map(|(name, rows)| NumbersTable {
                            name,
                            rows: NumbersRows::from(rows),
                            ..NumbersTable::default()
                        })
                        .collect(),
                }]
            }
        };
        if matches!(self.source, Source::Json | Source::Document) {
            for table in sheets.iter_mut().flat_map(|sheet| &mut sheet.tables) {
                table.first_row = FirstRow::Header;
            }
        }
        let overflows = write_numbers_to(sheets, output).map_err(package_error)?;
        output.flush()?;
        crate::converters::sheets::report(self.name, overflows, context);
        Ok(())
    }
}

impl ToNumbers {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: &formats::NUMBERS,
            fidelity: match self.source {
                Source::Document => Fidelity::Lossy(DOCUMENT_NOTE),
                _ => Fidelity::Conditional(NOTE),
            },
            tier: Tier::Native,
            converter: self,
        }
    }
}

fn one_table(sheet: &str, table: &str, rows: NumbersRows) -> NumbersSheet {
    NumbersSheet {
        name: sheet.to_string(),
        tables: vec![NumbersTable {
            name: table.to_string(),
            rows,
            ..NumbersTable::default()
        }],
    }
}

/// A worksheet as a table: its cells' text, the Numbers format each
/// cell's Excel number format maps to (once per style), and its merges;
/// and what of the worksheet was not read.
fn workbook_table(
    workbook: &Workbook,
    sheet: usize,
) -> Result<(NumbersTable, Beyond), ConvertError> {
    let mut table = NumbersTable {
        name: "Table 1".to_string(),
        ..NumbersTable::default()
    };
    // Per style index, the format's key (0 for none), mapped when first seen.
    let mut keys: Vec<Option<u16>> = Vec::new();
    let mut formatted = false;
    let mut rows = NumbersRows::new();
    let mut cell_formats = Vec::new();
    let read = workbook.read_sheet(sheet, &mut |cells, styles| -> Result<(), ConvertError> {
        rows.push_row(cells.iter().map(String::as_str));
        let mut row_keys = Vec::with_capacity(styles.len());
        for style in styles {
            let key = match *style {
                None => 0,
                // A style the workbook does not define (or one with no
                // format) has nothing to keep; its index may be anything.
                Some(style) if workbook.style_format(style).is_none() => 0,
                Some(style) => {
                    if keys.len() <= style {
                        keys.resize(style + 1, None);
                    }
                    *keys[style].get_or_insert_with(|| {
                        match workbook
                            .style_format(style)
                            .and_then(crate::io::pages::format::from_excel)
                        {
                            Some(format) if table.formats.len() < usize::from(u16::MAX) => {
                                table.formats.push(format);
                                table.formats.len() as u16
                            }
                            _ => 0,
                        }
                    })
                }
            };
            formatted |= key > 0;
            row_keys.push(key);
        }
        cell_formats.push(row_keys);
        Ok(())
    })?;
    table.rows = rows;
    if formatted {
        table.cell_formats = cell_formats;
    }
    table.merges = read.merges;
    Ok((table, read.beyond))
}

fn read_rows(input: &mut dyn Read, delimiter: u8) -> Result<NumbersRows, ConvertError> {
    let mut reader = CsvReader::with_delimiter(input, delimiter);
    let mut record = Record::new();
    let mut rows = NumbersRows::new();
    while reader.read_record(&mut record)? {
        rows.push_row(record.fields());
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declares_contract() {
        assert_eq!(CSV_TO_NUMBERS.entry().name, "csv-to-numbers");
        assert_eq!(XLSX_TO_NUMBERS.entry().from.id, "xlsx");
        assert_eq!(TSV_TO_NUMBERS.entry().to.id, "numbers");
    }
}
