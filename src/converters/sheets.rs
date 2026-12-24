//! Reports what a table larger than a sheet became (`io::sheets`).

use crate::converter::Location;
use crate::event::Context;
use crate::io::sheets::{Beyond, EXCEL_CELL_UNITS, EXCEL_COLUMNS, Overflow, Overflows};

/// A converter's fidelity note, with what becomes of a table larger than
/// a sheet of Excel's or LibreOffice's.
#[allow(unused_macros)] // not every set of families has a pair that says it
macro_rules! sheet_note {
    ($note:literal) => {
        concat!(
            $note,
            "; past 1,048,576 rows a table continues on further sheets under its header row again, and cells past column 16,384 are left out"
        )
    };
}

/// `sheet_note` for a workbook, whose cells have a longest text too.
#[allow(unused_macros)] // not every set of families has a pair that says it
macro_rules! workbook_note {
    ($note:literal) => {
        concat!(
            crate::converters::sheets::sheet_note!($note),
            "; text of more than 32,767 characters in a cell is cut there"
        )
    };
}

/// The same for Numbers.
#[allow(unused_macros)] // not every set of families has a pair that says it
macro_rules! numbers_note {
    ($note:literal) => {
        concat!(
            $note,
            "; past 1,000,000 rows a table continues on further sheets under its header row again, and cells past column 1,000 are left out"
        )
    };
}

#[allow(unused_imports)]
pub(crate) use {numbers_note, sheet_note, workbook_note};

/// Reports each table that took further sheets, each that lost cells and
/// each whose text was cut. All are losses. No row is lost in the first, but the file no longer
/// says that the sheets are one table, and reading it back gives several.
#[inline(never)]
pub fn report(converter: &'static str, overflows: Overflows, context: &mut Context<'_>) {
    for overflow in overflows.0 {
        if overflow.further > 0 {
            context.loss(converter, Location::default(), continued(&overflow));
        }
        if overflow.left_out > 0 {
            let message = format!(
                "'{}': {} cell(s) past column {}, the last a sheet holds, left out (its widest row has {})",
                overflow.sheet,
                grouped(overflow.left_out),
                grouped(overflow.most_columns as u64),
                grouped(overflow.widest as u64)
            );
            context.loss(converter, Location::default(), message);
        }
        if overflow.cut_cells > 0 {
            let message = format!(
                "'{}': the text of {} cell(s) was cut to {} characters, the most Excel opens in a cell",
                overflow.sheet,
                grouped(overflow.cut_cells),
                grouped(EXCEL_CELL_UNITS as u64)
            );
            context.loss(converter, Location::default(), message);
        }
    }
}

/// Reports what a reader left out of a sheet that goes on past the last
/// row and column of Excel and LibreOffice.
#[inline(never)]
pub fn report_beyond(
    converter: &'static str,
    sheet: &str,
    beyond: Beyond,
    context: &mut Context<'_>,
) {
    let columns = grouped(EXCEL_COLUMNS as u64);
    let messages = [
        (
            beyond.rows,
            "row(s) past what is read of a sheet".to_string(),
        ),
        (beyond.cells, format!("cell(s) past column {columns}")),
        (
            beyond.blank_rows,
            "blank row(s) before its last rows".to_string(),
        ),
    ];
    for (count, what) in messages {
        if count > 0 {
            let message = format!("'{sheet}': {} {what} left out", grouped(count));
            context.loss(converter, Location::default(), message);
        }
    }
}

fn continued(overflow: &Overflow) -> String {
    let mut message = format!(
        "'{}' has {} rows and a sheet holds {}: the rest is on ",
        overflow.sheet,
        grouped(overflow.rows),
        grouped(overflow.most_rows as u64)
    );
    if overflow.further == 1 {
        message.push_str(&format!("a further sheet, '{}', ", overflow.last));
    } else {
        message.push_str(&format!(
            "{} further sheets, the last '{}', ",
            overflow.further, overflow.last
        ));
    }
    message.push_str(if overflow.header {
        "starting with the first row again as its header"
    } else {
        "without the first row again, which does not read as a header"
    });
    if overflow.cut_merges > 0 {
        message.push_str(&format!(
            "; {} merged range(s) across the end of a sheet cut in two",
            overflow.cut_merges
        ));
    }
    message
}

/// `1048576` as `1,048,576`.
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(all(test, not(feature = "trimmed")))]
mod tests {
    use super::*;
    use crate::converter::{ConvertOptions, Converter, Input, MemoryParts};
    use crate::converters::csv_to_xlsx::CSV_TO_XLSX;
    use crate::converters::json_to_csv::JSON_TO_XLSX;
    use crate::converters::npy::{CSV_TO_NPY, NPY_TO_ODS, NPY_TO_XLSX};
    use crate::converters::numbers::{NUMBERS_TO_CSV, NUMBERS_TO_XLSX};
    use crate::converters::ods::{CSV_TO_ODS, JSON_TO_ODS, ODS_TO_CSV, ODS_TO_XLSX, XLSX_TO_ODS};
    use crate::converters::rows_document::MARKDOWN_TO_XLSX;
    use crate::converters::sqlite::{SQLITE_TO_NUMBERS, SQLITE_TO_ODS, SQLITE_TO_XLSX};
    use crate::converters::to_numbers::{
        CSV_TO_NUMBERS, JSON_TO_NUMBERS, MARKDOWN_TO_NUMBERS, XLSX_TO_NUMBERS,
    };
    use crate::converters::xlsx_to_csv::XLSX_TO_CSV;
    use crate::event::CollectingSink;
    use crate::format::Effort;
    use crate::io::sheets::{Merge, small};
    use crate::io::xlsx::{Workbook, XlsxCell, XlsxError, XlsxWriter};
    use crate::io::zip::ZipWriter;

    /// A conversion with sheets of `rows` by `columns`, and its losses.
    fn small_sheets(
        converter: &dyn Converter,
        input: &[u8],
        rows: usize,
        columns: usize,
    ) -> (Vec<u8>, Vec<String>) {
        let options = ConvertOptions::default();
        let mut sink = CollectingSink::new();
        let mut output = Vec::new();
        small::with(rows, columns, || {
            let mut context = Context::new(&mut sink, &options);
            let mut source = input;
            converter
                .convert(Input::Stream(&mut source), &mut output, &mut context)
                .unwrap();
        });
        let report = sink.report();
        let losses = report.losses.iter();
        let losses = losses.map(|loss| loss.description.clone()).collect();
        (output, losses)
    }

    /// Every sheet of a file as its name and its CSV.
    fn sheets(converter: &dyn Converter, file: &[u8]) -> Vec<(String, String)> {
        let options = ConvertOptions::default();
        let mut sink = CollectingSink::new();
        let mut context = Context::new(&mut sink, &options);
        let mut parts = MemoryParts::default();
        let mut source = file;
        converter
            .convert_parts(Input::Stream(&mut source), &mut parts, &mut context)
            .unwrap();
        let text = |(name, csv)| (name, String::from_utf8(csv).unwrap());
        parts.parts.into_iter().map(text).collect()
    }

    fn named(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        let owned = |(name, csv): &(&str, &str)| (name.to_string(), csv.to_string());
        expected.iter().map(owned).collect()
    }

    /// Each format's way in from CSV and back, with its first sheet's name.
    fn ways() -> [(&'static dyn Converter, &'static dyn Converter, &'static str); 3] {
        [
            (&CSV_TO_XLSX, &XLSX_TO_CSV, "Sheet1"),
            (&CSV_TO_ODS, &ODS_TO_CSV, "Sheet1"),
            (&CSV_TO_NUMBERS, &NUMBERS_TO_CSV, "Sheet 1"),
        ]
    }

    #[test]
    fn a_table_past_the_limit_continues_on_further_sheets() {
        for (to, from, name) in ways() {
            // At the limit: one sheet, and nothing said.
            let (file, losses) = small_sheets(to, b"id,n\na,1\nb,2\nc,3\n", 4, 9);
            assert_eq!(
                sheets(from, &file),
                named(&[(name, "id,n\na,1\nb,2\nc,3\n")])
            );
            assert_eq!(losses, [""; 0]);
            // One row over.
            let (file, losses) = small_sheets(to, b"id,n\na,1\nb,2\nc,3\nd,4\n", 4, 9);
            let second = format!("{name} (2)");
            assert_eq!(
                sheets(from, &file),
                named(&[(name, "id,n\na,1\nb,2\nc,3\n"), (&second, "id,n\nd,4\n")])
            );
            assert_eq!(
                losses,
                [format!(
                    "'{name}' has 5 rows and a sheet holds 4: the rest is on a further sheet, '{second}', starting with the first row again as its header"
                )]
            );
            // Several times over, the last sheet full.
            let mut csv = String::from("id,n\n");
            for row in 0..12 {
                csv.push_str(&format!("r{row},{row}\n"));
            }
            let (file, losses) = small_sheets(to, csv.as_bytes(), 4, 9);
            let read = sheets(from, &file);
            let names: Vec<&str> = read.iter().map(|(name, _)| name.as_str()).collect();
            let further = |number| format!("{name} ({number})");
            assert_eq!(names, [name, &further(2), &further(3), &further(4)]);
            let mut joined = String::from("id,n\n");
            for (_, sheet) in &read {
                joined.push_str(sheet.strip_prefix("id,n\n").unwrap());
            }
            assert_eq!(joined, csv);
            assert!(
                losses[0].contains("3 further sheets, the last"),
                "{losses:?}"
            );
        }
    }

    #[test]
    fn a_first_row_that_is_data_is_not_repeated() {
        for (to, from, name) in ways() {
            let (file, losses) = small_sheets(to, b"a,1\nb,2\nc,3\nd,4\ne,5\n", 2, 9);
            let (second, third) = (format!("{name} (2)"), format!("{name} (3)"));
            assert_eq!(
                sheets(from, &file),
                named(&[
                    (name, "a,1\nb,2\n"),
                    (&second, "c,3\nd,4\n"),
                    (&third, "e,5\n")
                ])
            );
            assert!(
                losses[0].contains("without the first row again"),
                "{losses:?}"
            );
        }
    }

    #[test]
    fn empty_rows_count_and_a_sheet_of_one_row_ends() {
        for (to, from, name) in ways() {
            let (file, _) = small_sheets(to, b"h,i\n,\n,\n,\nx,y\n", 3, 9);
            let read = sheets(from, &file);
            assert_eq!(read.len(), 2, "{name}");
            assert_eq!(read[1].1.lines().next(), Some("h,i"), "{name}");
            assert_eq!(read[1].1.lines().last(), Some("x,y"), "{name}");
            let (file, _) = small_sheets(to, b"a\nb\nc\n", 1, 9);
            assert_eq!(sheets(from, &file).len(), 3, "{name}");
        }
    }

    #[test]
    fn further_sheets_take_no_name_of_the_sources() {
        // `7` as a key is a header all the same: the source says so.
        let json = br#"{"Sales":[{"7":"a"},{"7":"b"},{"7":"c"}],"sales (2)":[{"x":"d"}]}"#;
        let ways: [(&dyn Converter, &dyn Converter); 3] = [
            (&JSON_TO_XLSX, &XLSX_TO_CSV),
            (&JSON_TO_ODS, &ODS_TO_CSV),
            (&JSON_TO_NUMBERS, &NUMBERS_TO_CSV),
        ];
        for (to, from) in ways {
            let (file, _) = small_sheets(to, json, 3, 9);
            assert_eq!(
                sheets(from, &file),
                named(&[
                    ("Sales", "7\na\nb\n"),
                    ("Sales (3)", "7\nc\n"),
                    ("sales (2)", "x\nd\n")
                ])
            );
        }
    }

    /// Every writer of a workbook is `XlsxWriter`, by one of its two ways
    /// in: text to type (`write_row`) and typed cells (`write_cells`).
    #[test]
    fn a_text_longer_than_a_cell_is_cut_in_a_workbook_alone() {
        let most = EXCEL_CELL_UNITS;
        let fits = "a".repeat(most);
        // Three bytes and one unit each, and four bytes and two units, the
        // last of them across the end.
        let wide = "\u{5b57}".repeat(most);
        let paired = "\u{1f600}".repeat(most / 2 + 1);
        let csv = format!("x,y\n{fits},{fits}b\n{wide},{paired}\n");
        let held = format!(
            "x,y\n{fits},{fits}\n{wide},{}\n",
            "\u{1f600}".repeat(most / 2)
        );
        let said = "'Sheet1': the text of 2 cell(s) was cut to 32,767 characters, the most Excel opens in a cell";
        let (file, losses) = small_sheets(&CSV_TO_XLSX, csv.as_bytes(), 9, 9);
        assert_eq!(sheets(&XLSX_TO_CSV, &file), named(&[("Sheet1", &held)]));
        assert_eq!(losses, [said]);
        // OpenDocument and Numbers state no such limit.
        let (ods, losses) = small_sheets(&CSV_TO_ODS, csv.as_bytes(), 9, 9);
        assert_eq!(sheets(&ODS_TO_CSV, &ods), named(&[("Sheet1", &csv)]));
        assert_eq!(losses, [""; 0]);
        let (numbers, losses) = small_sheets(&CSV_TO_NUMBERS, csv.as_bytes(), 9, 9);
        assert_eq!(
            sheets(&NUMBERS_TO_CSV, &numbers),
            named(&[("Sheet 1", &csv)])
        );
        assert_eq!(losses, [""; 0]);
        for (from, input, name) in [
            (&ODS_TO_XLSX as &dyn Converter, ods, "Sheet1"),
            (&NUMBERS_TO_XLSX, numbers, "Sheet 1"),
        ] {
            let (file, losses) = small_sheets(from, &input, 9, 9);
            assert_eq!(sheets(&XLSX_TO_CSV, &file), named(&[(name, &held)]));
            assert_eq!(losses, [said.replace("Sheet1", name)]);
        }
        // A header cut once is one cell, on however many sheets.
        let tall = format!("{fits}b\nc\nd\ne\n");
        let (_, losses) = small_sheets(&CSV_TO_XLSX, tall.as_bytes(), 2, 9);
        assert!(losses[1].contains("text of 1 cell(s)"), "{losses:?}");
        for (from, input) in [
            (
                &JSON_TO_XLSX as &dyn Converter,
                format!(r#"[{{"a":"{fits}b"}}]"#),
            ),
            (&MARKDOWN_TO_XLSX, format!("| a |\n|---|\n| {fits}b |\n")),
        ] {
            let (_, losses) = small_sheets(from, input.as_bytes(), 9, 9);
            assert!(losses[0].contains("text of 1 cell(s)"), "{losses:?}");
        }
    }

    #[test]
    fn a_further_name_is_one_excel_allows() {
        let key = "\u{1f600}".repeat(20);
        let json =
            format!(r#"{{"{key}":[{{"a":"1"}},{{"a":"2"}}],"a/b":[{{"a":"1"}},{{"a":"2"}}]}}"#);
        let (file, _) = small_sheets(&JSON_TO_XLSX, json.as_bytes(), 2, 9);
        let workbook = Workbook::open(&file).unwrap();
        let names = workbook.sheet_names();
        assert_eq!(names.len(), 4);
        assert!(names.iter().all(|name| name.encode_utf16().count() <= 31));
        assert_eq!(names[1], format!("{} (2)", "\u{1f600}".repeat(13)));
        assert_eq!(names[3], "a_b (2)");
    }

    /// A package of these parts, as other programs write one.
    fn package(parts: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = ZipWriter::new(Vec::new());
        for (name, text) in parts {
            zip.add_deflated(name, text.as_bytes()).unwrap();
        }
        zip.finish().unwrap()
    }

    fn workbook_of(rows: &str) -> Vec<u8> {
        package(&[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="Long" sheetId="1" r:id="r1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                &format!("<worksheet><sheetData>{rows}</sheetData></worksheet>"),
            ),
        ])
    }

    fn spreadsheet_of(rows: &str) -> Vec<u8> {
        package(&[(
            "content.xml",
            &format!(
                r#"<office:document-content><office:body><office:spreadsheet><table:table table:name="Long">{rows}</table:table></office:spreadsheet></office:body></office:document-content>"#
            ),
        )])
    }

    /// The rows of the CSV that hold anything, with their numbers, how
    /// many there are in all, and the losses.
    fn read_long(
        converter: &dyn Converter,
        file: &[u8],
    ) -> (Vec<(usize, String)>, usize, Vec<String>) {
        let (csv, losses) = small_sheets(converter, file, 9, 9);
        let text = String::from_utf8(csv).unwrap();
        let mut held = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim_end_matches(',');
            if !line.is_empty() && line != "\"\"" {
                held.push((index + 1, line.to_string()));
            }
        }
        (held, text.lines().count(), losses)
    }

    fn held(expected: &[(usize, &str)]) -> Vec<(usize, String)> {
        let owned = |(row, text): &(usize, &str)| (*row, text.to_string());
        expected.iter().map(owned).collect()
    }

    #[test]
    fn rows_past_the_last_of_a_sheet_are_read() {
        let file = workbook_of(
            r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="1048576"><c r="A1048576"><v>2</v></c></row><row r="1048577"><c r="A1048577"><v>3</v></c></row><row r="1048579"><c r="A1048579"><v>4</v></c></row>"#,
        );
        let expected = held(&[
            (1, "1"),
            (1_048_576, "2"),
            (1_048_577, "3"),
            (1_048_579, "4"),
        ]);
        let (rows, count, losses) = read_long(&XLSX_TO_CSV, &file);
        assert_eq!((rows, count), (expected.clone(), 1_048_579));
        assert_eq!(losses, [""; 0]);
        let file = spreadsheet_of(
            r#"<table:table-row><table:table-cell><text:p>1</text:p></table:table-cell></table:table-row><table:table-row table:number-rows-repeated="1048574"><table:table-cell/></table:table-row><table:table-row><table:table-cell><text:p>2</text:p></table:table-cell></table:table-row><table:table-row><table:table-cell><text:p>3</text:p></table:table-cell></table:table-row><table:table-row><table:table-cell/></table:table-row><table:table-row><table:table-cell><text:p>4</text:p></table:table-cell></table:table-row>"#,
        );
        let (rows, count, losses) = read_long(&ODS_TO_CSV, &file);
        assert_eq!((rows, count), (expected, 1_048_579));
        assert_eq!(losses, [""; 0]);
    }

    #[test]
    fn rows_too_far_to_read_are_a_loss() {
        // A row number that is damage: the rows are kept, the gap is not.
        let file = workbook_of(
            r#"<row r="1"><c r="A1"><v>1</v></c></row><row r="4000000000"><c r="A4000000000"><v>2</v></c></row><row r="4000000001"><c r="A4000000001"><v>3</v></c></row>"#,
        );
        let (rows, _, losses) = read_long(&XLSX_TO_CSV, &file);
        assert_eq!(rows, held(&[(1, "1"), (2_097_152, "2"), (2_097_153, "3")]));
        assert_eq!(
            losses,
            ["'Long': 3,997,902,848 blank row(s) before its last rows left out"]
        );
        // Repeats without end, and a row after them.
        let endless = usize::MAX;
        let file = spreadsheet_of(&format!(
            r#"<table:table-row><table:table-cell><text:p>1</text:p></table:table-cell></table:table-row><table:table-row table:number-rows-repeated="{endless}"><table:table-cell/></table:table-row><table:table-row table:number-rows-repeated="3"><table:table-cell><text:p>2</text:p></table:table-cell></table:table-row>"#,
        ));
        let (rows, _, losses) = read_long(&ODS_TO_CSV, &file);
        assert_eq!(rows, held(&[(1, "1")]));
        assert_eq!(
            losses,
            ["'Long': 3 row(s) past what is read of a sheet left out"]
        );
    }

    #[test]
    fn cells_past_the_last_column_read_or_are_a_loss() {
        // Cells that go on one after another are read; one far off is
        // damage, and took the place of the last column's.
        let mut cells = String::new();
        for column in 0..16_390 {
            cells.push_str(&format!("<c><v>{column}</v></c>"));
        }
        let (csv, losses) = small_sheets(
            &XLSX_TO_CSV,
            &workbook_of(&format!("<row>{cells}</row>")),
            9,
            9,
        );
        assert_eq!(csv.split(|&byte| byte == b',').count(), 16_390);
        assert_eq!(losses, [""; 0]);
        let file = workbook_of(
            r#"<row r="1"><c r="XFD1"><v>1</v></c><c r="XFF1"><v>2</v></c><c r="ZZZZZZZZZZZZZZZZZZ1"><v>3</v></c><c r="ZZZ1"/></row>"#,
        );
        let (csv, losses) = small_sheets(&XLSX_TO_CSV, &file, 9, 9);
        assert!(csv.ends_with(b",1\n"));
        assert_eq!(losses, ["'Long': 2 cell(s) past column 16,384 left out"]);
        let endless = usize::MAX;
        let file = spreadsheet_of(&format!(
            r#"<table:table-row table:number-rows-repeated="2"><table:table-cell><text:p>1</text:p></table:table-cell><table:table-cell table:number-columns-repeated="16382"/><table:table-cell table:number-columns-repeated="3"><text:p>2</text:p></table:table-cell><table:table-cell table:number-columns-repeated="{endless}"/><table:table-cell table:number-columns-repeated="{endless}"/></table:table-row>"#,
        ));
        let (csv, losses) = small_sheets(&ODS_TO_CSV, &file, 9, 9);
        assert!(csv.ends_with(b",2\n"));
        assert_eq!(losses, ["'Long': 4 cell(s) past column 16,384 left out"]);
    }

    #[test]
    fn cells_past_the_last_column_are_a_loss() {
        for (to, from, _) in ways() {
            let (file, losses) = small_sheets(to, b"a,b,c,d\n1,2,3,\n1,2,,4\n", 9, 2);
            assert_eq!(sheets(from, &file)[0].1, "a,b\n1,2\n1,2\n");
            assert_eq!(losses.len(), 1);
            assert!(
                losses[0].ends_with(
                    "4 cell(s) past column 2, the last a sheet holds, left out (its widest row has 4)"
                ),
                "{losses:?}"
            );
            // Empty cells there are nothing lost.
            let (_, losses) = small_sheets(to, b"a,b,,\n1,2,,\n", 9, 2);
            assert_eq!(losses, [""; 0]);
        }
    }

    /// A sheet's merged ranges, its rows, and its third column's format.
    type Read = (Vec<Merge>, Vec<Vec<String>>, Option<String>);

    fn merges_and_rows(file: &[u8]) -> Vec<Read> {
        let workbook = Workbook::open(file).unwrap();
        let sheets = 0..workbook.sheet_names().len();
        let read = |sheet| {
            let mut rows = Vec::new();
            let mut format = None;
            let read = workbook
                .read_sheet(sheet, &mut |cells, styles| -> Result<(), XlsxError> {
                    rows.push(cells.to_vec());
                    if let Some(Some(style)) = styles.get(2) {
                        format = workbook.style_format(*style).map(str::to_string);
                    }
                    Ok(())
                })
                .unwrap();
            let mut merges = read.merges;
            merges.sort_unstable();
            (merges, rows, format)
        };
        sheets.map(read).collect()
    }

    #[test]
    fn merges_and_formats_go_on_across_a_split() {
        // Six rows; a header merged across and one merged down, a range
        // across the end of the first sheet (rows 3 to 5), and one after.
        let mut writer = XlsxWriter::new(Vec::new(), "Data", Effort::default()).unwrap();
        for merge in [(0, 0, 1, 2), (0, 3, 2, 1), (3, 0, 2, 2), (5, 0, 1, 2)] {
            writer.merge(merge.0, merge.1, merge.2, merge.3);
        }
        for row in 0..6 {
            let name = format!("r{row}");
            let amount = match row {
                0 => (XlsxCell::Text("amount"), None),
                _ => (XlsxCell::Number(f64::from(row) + 0.5), Some("#,##0.00")),
            };
            let note = match row {
                0 | 5 => XlsxCell::Text("note"),
                _ => XlsxCell::Empty,
            };
            writer
                .write_cells(&[
                    (XlsxCell::Text(&name), None),
                    (XlsxCell::Empty, None),
                    amount,
                    (note, None),
                ])
                .unwrap();
        }
        let (source, _) = writer.finish().unwrap();
        let check = |file: &[u8], losses: &[String]| {
            let read = merges_and_rows(file);
            assert_eq!(read.len(), 2);
            assert_eq!(read[0].0, [(0, 0, 1, 2), (0, 3, 2, 1), (3, 0, 1, 2)]);
            assert_eq!(read[1].0, [(0, 0, 1, 2), (1, 0, 1, 2), (2, 0, 1, 2)]);
            let first = |rows: &[Vec<String>]| -> Vec<String> {
                rows.iter().map(|row| row[0].clone()).collect()
            };
            assert_eq!(first(&read[0].1), ["r0", "r1", "r2", "r3"]);
            assert_eq!(first(&read[1].1), ["r0", "r4", "r5"]);
            assert_eq!(read[1].1[2][2], "5.5");
            assert_eq!(read[1].2.as_deref(), Some("#,##0.00"));
            assert!(
                losses.iter().any(|loss| loss.contains("1 merged range(s)")),
                "{losses:?}"
            );
        };
        let (ods, losses) = small_sheets(&XLSX_TO_ODS, &source, 4, 9);
        let (back, _) = small_sheets(&ODS_TO_XLSX, &ods, 100, 100);
        check(&back, &losses);
        let (numbers, losses) = small_sheets(&XLSX_TO_NUMBERS, &source, 4, 9);
        let (back, _) = small_sheets(&NUMBERS_TO_XLSX, &numbers, 100, 100);
        check(&back, &losses);
        let (whole, _) = small_sheets(&XLSX_TO_ODS, &source, 100, 100);
        let (split, losses) = small_sheets(&ODS_TO_XLSX, &whole, 4, 9);
        check(&split, &losses);
    }

    #[test]
    fn databases_and_documents_split_too() {
        let database = include_bytes!("../../tests/fixtures/sqlite/one-table.db");
        let ways: [(&dyn Converter, &dyn Converter); 3] = [
            (&SQLITE_TO_XLSX, &XLSX_TO_CSV),
            (&SQLITE_TO_ODS, &ODS_TO_CSV),
            (&SQLITE_TO_NUMBERS, &NUMBERS_TO_CSV),
        ];
        for (to, from) in ways {
            let (whole, _) = small_sheets(to, database, 1000, 100);
            let whole = &sheets(from, &whole)[0].1;
            let (split, losses) = small_sheets(to, database, 2, 100);
            let split = sheets(from, &split);
            let rows = whole.lines().count() - 1;
            assert!(rows > 1);
            assert_eq!(split.len(), rows);
            let header = whole.lines().next().unwrap();
            assert!(split.iter().all(|(_, csv)| csv.starts_with(header)));
            assert!(losses.iter().any(|loss| loss.contains("further sheet")));
        }
        // A NumPy array of numbers has no header to repeat; a record array
        // has its fields' names.
        let array = |table: &[u8]| small_sheets(&CSV_TO_NPY, table, 100, 100).0;
        for to in [&NPY_TO_XLSX, &NPY_TO_ODS] {
            let from: &dyn Converter = match to.entry().to.id {
                "ods" => &ODS_TO_CSV,
                _ => &XLSX_TO_CSV,
            };
            let (plain, losses) = small_sheets(to, &array(b"1,2\n3,4\n5,6\n"), 2, 9);
            let expected = named(&[("Sheet1", "1,2\n3,4\n"), ("Sheet1 (2)", "5,6\n")]);
            assert_eq!(sheets(from, &plain), expected);
            assert_eq!(losses.len(), 1, "{losses:?}");
            let (record, _) = small_sheets(to, &array(b"a,b\n1,2.5\n3,4\n"), 2, 9);
            let expected = named(&[("Sheet1", "a,b\n1,2.5\n"), ("Sheet1 (2)", "a,b\n3,4\n")]);
            assert_eq!(sheets(from, &record), expected);
        }
        let markdown = b"# One\n\n|a|\n|-|\n|1|\n|2|\n\n# Two\n\n|b|\n|-|\n|3|\n";
        let expected = named(&[("One", "a\n1\n"), ("One (2)", "a\n2\n"), ("Two", "b\n3\n")]);
        let (file, _) = small_sheets(&MARKDOWN_TO_XLSX, markdown, 2, 9);
        assert_eq!(sheets(&XLSX_TO_CSV, &file), expected);
        // Numbers keeps a document's tables on one sheet; what goes on is
        // a sheet named after its table.
        let (file, _) = small_sheets(&MARKDOWN_TO_NUMBERS, markdown, 2, 9);
        let read = sheets(&NUMBERS_TO_CSV, &file);
        assert_eq!(read.len(), 3);
        assert_eq!(read[2], ("One (2)".to_string(), "a\n2\n".to_string()));
    }
}
