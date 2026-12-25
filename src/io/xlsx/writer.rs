//! Writes a workbook of one or more sheets, streaming the rows into each
//! worksheet part as they come; the workbook part, which lists the sheets,
//! is written at the end. A cell is typed only when reading it back gives
//! the same text: a plain decimal of at most fifteen significant digits is
//! a number, an ISO 8601 date, date and time, or time (the forms the reader
//! writes) is a date shown in that same form, and `TRUE` and `FALSE` are
//! booleans. Everything else is an inline string, so no shared string
//! table is held.
//!
//! A table of more rows than a sheet holds continues on further sheets
//! (`io::sheets`); a text longer than a cell holds is cut.

use crate::map::HashSet;
use std::io::{self, Write};

use crate::io::deflate::Level;
use crate::io::sheets::{
    EXCEL_CELL_UNITS, Extent, FirstRow, Merge, Overflows, SheetSize, clip_columns, split_merges,
};
use crate::io::xml::escape_text;
use crate::io::zip::ZipWriter;

const MAIN_NAMESPACE: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const OFFICE_REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PART_SIZE: usize = 256 * 1024;

pub struct XlsxWriter<W: Write> {
    zip: ZipWriter<W>,
    part: String,
    row: u64,
    reference: String,
    /// Every sheet's title, in order; the last is the one being written.
    sheets: Vec<String>,
    /// The sheet titles taken (`unique_title`).
    titles: HashSet<String>,
    /// Number formats typed cells named, in order: style `FIRST_CUSTOM_STYLE + i`.
    formats: Vec<String>,
    /// The merged ranges of the table, by the open sheet's rows.
    merges: Vec<Merge>,
    /// The table being written, whatever sheets it takes.
    extent: Extent,
    /// Where in `part` the table's first row starts, while it is open.
    first_row_at: Option<usize>,
}

/// A typed cell for `write_cells`: its value, which the writer stores as
/// that type, not by reading its text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cell<'a> {
    Empty,
    Text(&'a str),
    Number(f64),
    Boolean(bool),
}

/// A cell as written: a number keeps the text it is written with.
#[derive(Clone, Copy)]
enum Value<'a> {
    Empty,
    Text(&'a str),
    Number(&'a str),
    Boolean(bool),
}

/// A serial or number as the shortest text that reads back to it, a whole
/// one without a fraction.
fn push_serial(out: &mut String, value: f64) {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        if value < 0.0 {
            out.push('-');
        }
        push_number(out, value.abs() as u64);
    } else {
        use std::fmt::Write as _;
        let _ = write!(out, "{value}");
    }
}

/// The style of the first number format a typed cell names (after the
/// default and the three date styles).
const FIRST_CUSTOM_STYLE: usize = 4;
/// Its number format id (164 to 166 are the date styles').
const FIRST_CUSTOM_FORMAT: usize = 167;

impl<W: Write> XlsxWriter<W> {
    /// Writes the fixed parts and opens the first worksheet for rows.
    pub fn new(
        sink: W,
        sheet_name: &str,
        effort: crate::format::Effort,
    ) -> io::Result<XlsxWriter<W>> {
        let mut zip = ZipWriter::new(sink).with_effort(effort);
        zip.add_deflated("_rels/.rels", PACKAGE_RELS.as_bytes())?;
        let mut writer = XlsxWriter {
            zip,
            part: String::with_capacity(PART_SIZE + 4096),
            row: 0,
            reference: String::new(),
            sheets: Vec::new(),
            titles: HashSet::new(),
            formats: Vec::new(),
            merges: Vec::new(),
            extent: Extent::new(SheetSize::excel()),
            first_row_at: None,
        };
        writer.open_sheet(sheet_name)?;
        Ok(writer)
    }

    /// Says what the first row of every table is.
    pub fn set_first_row(&mut self, first_row: FirstRow) {
        self.extent.first_row = first_row;
    }

    /// Names every sheet to be written, the first one too, so that the
    /// further sheets of a long table take no name of theirs.
    #[inline(never)]
    pub fn expect_sheets(&mut self, names: &mut dyn Iterator<Item = &str>) {
        let mut titles = HashSet::new();
        for name in names {
            unique_title(&sheet_title(name), &mut titles);
        }
        self.extent.reserve(titles);
    }

    /// Closes the sheet being written and opens the next, named `name`.
    pub fn next_sheet(&mut self, name: &str) -> io::Result<()> {
        self.close_sheet()?;
        self.open_sheet(name)
    }

    /// The name the sheet being written has: the one asked for, made one
    /// a workbook allows.
    pub fn sheet_name(&self) -> &str {
        self.sheets.last().map_or("", String::as_str)
    }

    fn open_sheet(&mut self, name: &str) -> io::Result<()> {
        let title = unique_title(&sheet_title(name), &mut self.titles);
        self.extent.begin(&title);
        self.open_titled(title)
    }

    /// The open sheet is full: the table goes on on a further one.
    #[cold]
    #[inline(never)]
    fn continue_sheet(&mut self) -> io::Result<()> {
        let header = self.extent.repeats();
        let merges = std::mem::take(&mut self.merges);
        let (here, next, cut) = split_merges(merges, self.extent.size.rows, header);
        self.merges = here;
        self.close_sheet()?;
        let title = self.extent.further(cut, &mut self.titles, numbered_title);
        self.open_titled(title)?;
        self.merges = next;
        if header {
            self.part.push_str(&self.extent.header);
            self.row = 1;
        }
        Ok(())
    }

    fn open_titled(&mut self, title: String) -> io::Result<()> {
        self.sheets.push(title);
        let path = format!("xl/worksheets/sheet{}.xml", self.sheets.len());
        self.zip.begin_deflated(&path)?;
        self.part.clear();
        self.part.push_str(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"",
        );
        self.part.push_str(MAIN_NAMESPACE);
        self.part.push_str("\"><sheetData>");
        self.row = 0;
        Ok(())
    }

    /// Merges a range of the sheet being written: `rows` by `columns`
    /// cells from (`row`, `column`), from 0. Call before the table's rows.
    pub fn merge(&mut self, row: usize, column: usize, rows: usize, columns: usize) {
        let columns_held = self.extent.size.columns;
        self.merges
            .extend(clip_columns((row, column, rows, columns), columns_held));
    }

    fn close_sheet(&mut self) -> io::Result<()> {
        self.part.push_str("</sheetData>");
        // A range past the last row is none Excel opens.
        let merges = std::mem::take(&mut self.merges);
        let (merges, _, _) = split_merges(merges, self.extent.size.rows, false);
        if !merges.is_empty() {
            self.part.push_str("<mergeCells count=\"");
            push_number(&mut self.part, merges.len() as u64);
            self.part.push_str("\">");
            for (row, column, rows, columns) in merges {
                self.part.push_str("<mergeCell ref=\"");
                push_column(&mut self.part, column);
                push_number(&mut self.part, row as u64 + 1);
                self.part.push(':');
                push_column(&mut self.part, column + columns - 1);
                push_number(&mut self.part, (row + rows) as u64);
                self.part.push_str("\"/>");
            }
            self.part.push_str("</mergeCells>");
        }
        self.part.push_str("</worksheet>");
        self.zip.write_part(self.part.as_bytes(), Level::Fast)?;
        self.part.clear();
        self.zip.end_deflated()
    }

    pub fn write_row<'a>(&mut self, cells: impl IntoIterator<Item = &'a str>) -> io::Result<()> {
        self.open_row()?;
        let mut serial = String::new();
        for (index, cell) in cells.into_iter().enumerate() {
            let (value, style) = if cell.is_empty() {
                // Kept as a cell without a value, so a row read back has
                // its width (trailing empty cells, an empty row).
                (Value::Empty, None)
            } else if is_number_literal(cell) {
                (Value::Number(cell), None)
            } else if cell == "TRUE" || cell == "FALSE" {
                (Value::Boolean(cell == "TRUE"), None)
            } else if let Some((days, style)) = iso_serial(cell) {
                serial.clear();
                push_serial(&mut serial, days);
                (Value::Number(&serial), Some(usize::from(style)))
            } else {
                (Value::Text(cell), None)
            };
            self.push_cell(index, value, style);
        }
        self.close_row()
    }

    /// Writes one row of typed cells, each with the Excel number format
    /// (`#,##0.00`, `yyyy-mm-dd`) it is shown in, if any. Numbers are
    /// stored as numbers whatever their text; text is never read for a
    /// type.
    pub fn write_cells(&mut self, cells: &[(Cell<'_>, Option<&str>)]) -> io::Result<()> {
        self.open_row()?;
        let mut number = String::new();
        for (index, (cell, format)) in cells.iter().enumerate() {
            let style = format
                .filter(|code| !matches!(cell, Cell::Text(_) | Cell::Empty) && !code.is_empty())
                .map(|code| FIRST_CUSTOM_STYLE + self.format_index(code));
            let value = match cell {
                Cell::Empty => Value::Empty,
                Cell::Text(text) => Value::Text(text),
                Cell::Number(value) if value.is_finite() => {
                    number.clear();
                    push_serial(&mut number, *value);
                    Value::Number(&number)
                }
                Cell::Number(_) => Value::Empty,
                Cell::Boolean(value) => Value::Boolean(*value),
            };
            self.push_cell(index, value, style);
        }
        self.close_row()
    }

    fn format_index(&mut self, code: &str) -> usize {
        match self.formats.iter().position(|known| known == code) {
            Some(position) => position,
            None => {
                self.formats.push(code.to_string());
                self.formats.len() - 1
            }
        }
    }

    #[inline(never)]
    fn open_row(&mut self) -> io::Result<()> {
        if self.row >= self.extent.size.rows as u64 {
            self.continue_sheet()?;
        }
        self.row += 1;
        if self.extent.row() {
            self.first_row_at = Some(self.part.len());
        }
        self.part.push_str("<row r=\"");
        push_number(&mut self.part, self.row);
        self.part.push_str("\">");
        Ok(())
    }

    #[inline(never)]
    fn close_row(&mut self) -> io::Result<()> {
        self.part.push_str("</row>");
        if let Some(start) = self.first_row_at.take() {
            self.extent.header.push_str(&self.part[start..]);
        }
        if self.part.len() >= PART_SIZE {
            self.zip.write_part(self.part.as_bytes(), Level::Fast)?;
            self.part.clear();
        }
        Ok(())
    }

    /// One cell of the open row: its reference, style, type, and value.
    fn push_cell(&mut self, index: usize, value: Value<'_>, style: Option<usize>) {
        let fits = match value {
            Value::Empty => index < self.extent.size.columns,
            Value::Text(_) => self.extent.cell(index, true),
            Value::Number(_) | Value::Boolean(_) => self.extent.cell(index, false),
        };
        if !fits {
            return;
        }
        self.reference.clear();
        push_column(&mut self.reference, index);
        push_number(&mut self.reference, self.row);
        self.part.push_str("<c r=\"");
        self.part.push_str(&self.reference);
        self.part.push('"');
        if let Some(style) = style {
            self.part.push_str(" s=\"");
            push_number(&mut self.part, style as u64);
            self.part.push('"');
        }
        match value {
            Value::Empty => self.part.push_str("/>"),
            Value::Number(text) => {
                self.part.push_str("><v>");
                self.part.push_str(text);
                self.part.push_str("</v></c>");
            }
            Value::Boolean(value) => {
                self.part.push_str(" t=\"b\"><v>");
                self.part.push(if value { '1' } else { '0' });
                self.part.push_str("</v></c>");
            }
            Value::Text(text) => {
                // A character is at least as many bytes as UTF-16 units.
                let text = if text.len() > EXCEL_CELL_UNITS {
                    self.cut_text(text)
                } else {
                    text
                };
                self.part
                    .push_str(" t=\"inlineStr\"><is><t xml:space=\"preserve\">");
                escape_text(&mut self.part, &excel_escapes(text));
                self.part.push_str("</t></is></c>");
            }
        }
    }

    /// As much of a long text as a cell holds.
    #[cold]
    #[inline(never)]
    fn cut_text<'t>(&mut self, text: &'t str) -> &'t str {
        let held = clip(text, EXCEL_CELL_UNITS);
        if held.len() < text.len() {
            self.extent.cut_cell();
        }
        held
    }

    /// Closes the last worksheet, writes the parts that list the sheets,
    /// and closes the package; returns the sink, and what did not fit.
    pub fn finish(mut self) -> io::Result<(W, Overflows)> {
        self.close_sheet()?;
        let styles = styles_part(&self.formats);
        self.zip.add_deflated("xl/styles.xml", styles.as_bytes())?;
        let count = self.sheets.len();
        let mut types = String::from(CONTENT_TYPES_HEAD);
        for index in 1..=count {
            types.push_str("<Override PartName=\"/xl/worksheets/sheet");
            push_number(&mut types, index as u64);
            types.push_str(".xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>");
        }
        types.push_str("</Types>");
        self.zip
            .add_deflated("[Content_Types].xml", types.as_bytes())?;
        let mut workbook = String::new();
        workbook.push_str(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"",
        );
        workbook.push_str(MAIN_NAMESPACE);
        workbook.push_str("\" xmlns:r=\"");
        workbook.push_str(OFFICE_REL);
        workbook.push_str("\"><sheets>");
        let mut rels = String::from(WORKBOOK_RELS_HEAD);
        for (index, title) in self.sheets.iter().enumerate() {
            let number = index as u64 + 1;
            workbook.push_str("<sheet name=\"");
            crate::io::xml::escape_attribute(&mut workbook, title);
            workbook.push_str("\" sheetId=\"");
            push_number(&mut workbook, number);
            workbook.push_str("\" r:id=\"rId");
            push_number(&mut workbook, number);
            workbook.push_str("\"/>");
            rels.push_str("<Relationship Id=\"rId");
            push_number(&mut rels, number);
            rels.push_str("\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet");
            push_number(&mut rels, number);
            rels.push_str(".xml\"/>");
        }
        workbook.push_str("</sheets></workbook>");
        rels.push_str("<Relationship Id=\"rIdStyles\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>");
        self.zip
            .add_deflated("xl/workbook.xml", workbook.as_bytes())?;
        self.zip
            .add_deflated("xl/_rels/workbook.xml.rels", rels.as_bytes())?;
        let sink = self.zip.finish()?;
        Ok((sink, self.extent.finish()))
    }
}

/// The most UTF-16 units of a sheet's title.
const TITLE_UNITS: usize = 31;

/// The start of `text` that is at most `units` UTF-16 units.
fn clip(text: &str, units: usize) -> &str {
    let mut used = 0;
    for (at, character) in text.char_indices() {
        used += character.len_utf16();
        if used > units {
            return &text[..at];
        }
    }
    text
}

/// `title (number)`, within what a title may be.
fn numbered_title(title: &str, number: usize) -> String {
    let suffix = format!(" ({number})");
    let room = TITLE_UNITS.saturating_sub(suffix.len());
    format!("{}{suffix}", clip(title, room))
}

/// A sheet title Excel accepts: at most 31 characters (as Excel counts
/// them, one past U+FFFF as two), none of `\ / ? * [ ] :`.
fn sheet_title(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|character| {
            if "\\/?*[]:".contains(character) {
                '_'
            } else {
                character
            }
        })
        .take(TITLE_UNITS)
        .collect();
    if cleaned.trim().is_empty() {
        "Sheet1".to_string()
    } else {
        clip(&cleaned, TITLE_UNITS).to_string()
    }
}

/// `title`, or `title (2)` and on when an earlier sheet has it (Excel
/// compares sheet names without case), kept within 31 characters. `taken`
/// holds each title in lower case.
fn unique_title(title: &str, taken: &mut HashSet<String>) -> String {
    let mut candidate = title.to_string();
    let mut number = 2;
    while !taken.insert(candidate.to_lowercase()) {
        candidate = numbered_title(title, number);
        number += 1;
    }
    candidate
}

fn push_number(out: &mut String, number: u64) {
    use std::fmt::Write;
    let _ = write!(out, "{number}");
}

/// 0 -> `A`, 26 -> `AA`.
fn push_column(out: &mut String, index: usize) {
    let mut letters = [0u8; 8];
    let mut count = 0;
    let mut remaining = index + 1;
    while remaining > 0 && count < letters.len() {
        remaining -= 1;
        letters[count] = b'A' + (remaining % 26) as u8;
        remaining /= 26;
        count += 1;
    }
    for letter in letters[..count].iter().rev() {
        out.push(*letter as char);
    }
}

/// A plain decimal Excel would store exactly: an optional sign, digits
/// without a leading zero, an optional fraction, an optional exponent,
/// at most fifteen significant digits.
pub fn is_number_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut at = 0;
    if bytes.first() == Some(&b'-') {
        at += 1;
    }
    let integer_start = at;
    while at < bytes.len() && bytes[at].is_ascii_digit() {
        at += 1;
    }
    let integer_digits = at - integer_start;
    if integer_digits == 0 || (integer_digits > 1 && bytes[integer_start] == b'0') {
        return false;
    }
    let mut significant = integer_digits;
    if at < bytes.len() && bytes[at] == b'.' {
        at += 1;
        let fraction_start = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        let fraction_digits = at - fraction_start;
        if fraction_digits == 0 || bytes[at - 1] == b'0' {
            return false;
        }
        significant += fraction_digits;
    }
    if at < bytes.len() && (bytes[at] == b'e' || bytes[at] == b'E') {
        at += 1;
        if at < bytes.len() && (bytes[at] == b'+' || bytes[at] == b'-') {
            at += 1;
        }
        let exponent_start = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() {
            at += 1;
        }
        if at == exponent_start {
            return false;
        }
    }
    // Excel has no minus zero, and none of the numbers so small that a
    // double holds them with fewer bits, or as zero.
    let is_held = |number: f64| number.is_normal() || text == "0";
    at == bytes.len() && significant <= 15 && text.parse::<f64>().is_ok_and(is_held)
}

/// Cell styles (`cellXfs` entries) for the dates `iso_serial` reads, each
/// shown in the form it was written in: `yyyy-mm-dd`, the same with a
/// quoted `T` and `hh:mm:ss`, and `[hh]:mm:ss` (LibreOffice shows a plain
/// `hh:mm:ss` with AM and PM).
pub const STYLE_DATE: u8 = 1;
pub const STYLE_DATE_TIME: u8 = 2;
pub const STYLE_TIME: u8 = 3;

/// The Excel serial (days since 1899-12-30, the 1900 system) and cell style
/// of an ISO 8601 date (`2024-08-08`), date and time (`2024-08-08T14:35:00`),
/// or time (`14:35:00`), in the forms the reader writes and only when the
/// reader would write this text back: a real calendar date from 1900-03-01
/// (before it, Excel's serials count a day that did not exist) to 9999-12-31,
/// a date and time whose time is not midnight (that reads back as a date).
pub fn iso_serial(text: &str) -> Option<(f64, u8)> {
    let bytes = text.as_bytes();
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let slice = bytes.get(range)?;
        if !slice.iter().all(u8::is_ascii_digit) {
            return None;
        }
        Some(
            slice
                .iter()
                .fold(0, |value, digit| value * 10 + u32::from(digit - b'0')),
        )
    };
    let time = |at: usize| -> Option<u32> {
        if bytes.get(at + 2) != Some(&b':') || bytes.get(at + 5) != Some(&b':') {
            return None;
        }
        let (hour, minute, second) = (
            digits(at..at + 2)?,
            digits(at + 3..at + 5)?,
            digits(at + 6..at + 8)?,
        );
        (hour < 24 && minute < 60 && second < 60).then_some(hour * 3600 + minute * 60 + second)
    };
    let date = || -> Option<f64> {
        if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
            return None;
        }
        let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let length = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        if year < 1900 || day == 0 || day > length || (year == 1900 && month < 3) {
            return None;
        }
        Some((days_from_civil(year, month, day) + 25_569) as f64)
    };
    match bytes.len() {
        10 => Some((date()?, STYLE_DATE)),
        19 if bytes[10] == b'T' => {
            let seconds = time(11)?;
            (seconds > 0).then_some(())?;
            Some((date()? + f64::from(seconds) / 86_400.0, STYLE_DATE_TIME))
        }
        8 => Some((f64::from(time(0)?) / 86_400.0, STYLE_TIME)),
        _ => None,
    }
}

/// Excel's `_xHHHH_` escapes for what a worksheet cannot carry: a character
/// XML 1.0 forbids (a control other than tab, line feed, and carriage
/// return), and an underscore that would otherwise start an escape.
fn excel_escapes(text: &str) -> std::borrow::Cow<'_, str> {
    let bytes = text.as_bytes();
    let starts_escape = |at: usize| {
        bytes.get(at + 1) == Some(&b'x')
            && bytes
                .get(at + 2..at + 6)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
            && bytes.get(at + 6) == Some(&b'_')
    };
    let escaped =
        |at: usize, ch: char| !crate::io::xml::is_xml_char(ch) || (ch == '_' && starts_escape(at));
    if !text.char_indices().any(|(at, ch)| escaped(at, ch)) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for (at, ch) in text.char_indices() {
        if !escaped(at, ch) {
            out.push(ch);
        } else if ch == '_' {
            out.push_str("_x005F_");
        } else {
            out.push_str(&format!("_x{:04X}_", ch as u32));
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Days from 1970-01-01 to a calendar date (Howard Hinnant's algorithm,
/// the inverse of the reader's `civil_from_days`).
pub(crate) fn days_from_civil(year: u32, month: u32, day: u32) -> i64 {
    let year = i64::from(year) - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

const CONTENT_TYPES_HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>";

const PACKAGE_RELS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>";

const WORKBOOK_RELS_HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">";

/// `xl/styles.xml`: the default style, the three date styles
/// (`iso_serial`), and a style for each number format typed cells named.
fn styles_part(formats: &[String]) -> String {
    let mut out = String::from(STYLES_HEAD);
    out.push_str("<numFmts count=\"");
    push_number(&mut out, 3 + formats.len() as u64);
    out.push_str("\">");
    out.push_str(DATE_FORMATS);
    for (index, code) in formats.iter().enumerate() {
        out.push_str("<numFmt numFmtId=\"");
        push_number(&mut out, (FIRST_CUSTOM_FORMAT + index) as u64);
        out.push_str("\" formatCode=\"");
        crate::io::xml::escape_attribute(&mut out, code);
        out.push_str("\"/>");
    }
    out.push_str("</numFmts>");
    out.push_str(STYLES_MIDDLE);
    out.push_str("<cellXfs count=\"");
    push_number(&mut out, (FIRST_CUSTOM_STYLE + formats.len()) as u64);
    out.push_str("\">");
    out.push_str(BASE_XFS);
    for index in 0..formats.len() {
        out.push_str("<xf numFmtId=\"");
        push_number(&mut out, (FIRST_CUSTOM_FORMAT + index) as u64);
        out.push_str(
            "\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>",
        );
    }
    out.push_str("</cellXfs>");
    out.push_str(STYLES_TAIL);
    out
}

const STYLES_HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">";
const DATE_FORMATS: &str = "<numFmt numFmtId=\"164\" formatCode=\"yyyy\\-mm\\-dd\"/><numFmt numFmtId=\"165\" formatCode=\"yyyy\\-mm\\-dd&quot;T&quot;hh:mm:ss\"/><numFmt numFmtId=\"166\" formatCode=\"[hh]:mm:ss\"/>";
const STYLES_MIDDLE: &str = "<fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts><fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills><borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>";
const BASE_XFS: &str = "<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/><xf numFmtId=\"164\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/><xf numFmtId=\"165\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/><xf numFmtId=\"166\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>";
const STYLES_TAIL: &str = "<cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_dates_times_and_booleans_are_typed_only_when_they_read_back() {
        assert_eq!(iso_serial("1900-03-01"), Some((61.0, STYLE_DATE)));
        assert_eq!(iso_serial("2024-08-08"), Some((45_512.0, STYLE_DATE)));
        assert_eq!(
            iso_serial("2024-08-08T12:00:00"),
            Some((45_512.5, STYLE_DATE_TIME))
        );
        assert_eq!(iso_serial("06:00:00"), Some((0.25, STYLE_TIME)));
        for text in [
            "2024-02-30",
            "2023-02-29",
            "1900-02-28",
            "1899-12-31",
            "2024-8-8",
            "2024-08-08T00:00:00",
            "2024-08-08 14:35:00",
            "2024-08-08T14:35",
            "24:00:00",
            "12:60:00",
            "SEPT2",
            "1-2",
            "3/4",
        ] {
            assert_eq!(iso_serial(text), None, "{text}");
        }
        // Every text comes back as it went in, typed or not.
        let texts = [
            "2024-08-08",
            "2024-02-29",
            "1900-03-01",
            "9999-12-31",
            "2024-08-08T14:35:09",
            "2024-08-08T23:59:59",
            "2024-08-08T00:00:00",
            "00:00:00",
            "23:59:59",
            "TRUE",
            "FALSE",
            "true",
            "False",
            "2023-02-29",
            "1900-02-28",
            "2024-8-8",
            "SEPT2",
            "1-2",
            "3/4",
            "007",
            "1.50",
            "1.5",
            "42",
        ];
        let mut writer =
            XlsxWriter::new(Vec::new(), "Sheet1", crate::format::Effort::default()).expect("opens");
        writer.write_row(texts).expect("writes");
        let (bytes, overflows) = writer.finish().expect("finishes");
        assert!(overflows.0.is_empty());
        let workbook = crate::io::xlsx::Workbook::open(&bytes).expect("reads");
        let mut rows: Vec<Vec<String>> = Vec::new();
        workbook
            .read_rows(0, |cells| -> Result<(), crate::io::xlsx::XlsxError> {
                rows.push(cells.to_vec());
                Ok(())
            })
            .expect("rows");
        assert_eq!(rows, vec![texts.map(str::to_string).to_vec()]);
        // The typed ones are cells of their type, not strings.
        let archive = crate::io::zip::ZipArchive::parse(&bytes).expect("zip");
        let entry = archive
            .entries()
            .iter()
            .find(|entry| entry.name == "xl/worksheets/sheet1.xml")
            .expect("sheet");
        let mut sheet = Vec::new();
        archive.read(entry, &mut sheet).expect("inflates");
        let sheet = String::from_utf8(sheet).expect("utf-8");
        assert_eq!(sheet.matches(" t=\"b\"").count(), 2);
        assert_eq!(sheet.matches(" s=\"1\"").count(), 4);
        assert_eq!(sheet.matches(" s=\"2\"").count(), 2);
        assert_eq!(sheet.matches(" s=\"3\"").count(), 2);
    }

    #[test]
    fn number_literals_are_what_excel_stores_exactly() {
        for text in [
            "0",
            "7",
            "-12",
            "1.5",
            "0.25",
            "1e10",
            "-2.5E-3",
            "123456789012345",
        ] {
            assert!(is_number_literal(text), "{text}");
        }
        for text in [
            "",
            "007",
            "1.",
            ".5",
            "1.50",
            "+1",
            "1e",
            "1234567890123456",
            "1,000",
            " 1",
            "NaN",
            "0x10",
            "-0",
            "1e-400",
            "1e400",
        ] {
            assert!(!is_number_literal(text), "{text}");
        }
    }

    #[test]
    fn columns_count_in_letters() {
        let mut out = String::new();
        push_column(&mut out, 0);
        push_column(&mut out, 25);
        push_column(&mut out, 26);
        push_column(&mut out, 701);
        assert_eq!(out, "AZAAZZ");
    }

    /// The titles as comparing each with every earlier one gives them.
    fn compared_title(title: &str, taken: &[String]) -> String {
        let mut candidate = title.to_string();
        let mut number = 2;
        while taken
            .iter()
            .any(|taken| taken.to_lowercase() == candidate.to_lowercase())
        {
            let suffix = format!(" ({number})");
            let room = 31usize.saturating_sub(suffix.chars().count());
            let base: String = title.chars().take(room).collect();
            candidate = format!("{base}{suffix}");
            number += 1;
        }
        candidate
    }

    #[test]
    fn sheet_titles_looked_up_are_the_titles_compared() {
        let long = "x".repeat(31);
        let cut = format!("{} (2)", "x".repeat(27));
        let wanted = [
            "Data",
            "data",
            "DATA",
            "Data (2)",
            "data",
            &long,
            &long,
            &cut,
            &long,
            "\u{130}x",
            "i\u{307}x",
            "\u{130}x",
            "i\u{307}x",
            "\u{212a}",
            "k",
            "K",
            "\u{212a}",
            "Data",
        ];
        let mut looked_up = HashSet::new();
        let mut taken: Vec<String> = Vec::new();
        for title in wanted {
            let compared = compared_title(title, &taken);
            assert_eq!(unique_title(title, &mut looked_up), compared);
            taken.push(compared);
        }
        assert_eq!(taken[2], "DATA (3)");
        assert_eq!(taken[4], "data (4)");
    }

    #[test]
    fn sheet_titles_are_cleaned() {
        assert_eq!(sheet_title("a/b:c"), "a_b_c");
        assert_eq!(sheet_title("   "), "Sheet1");
        assert_eq!(sheet_title(&"x".repeat(40)).len(), 31);
    }
}
