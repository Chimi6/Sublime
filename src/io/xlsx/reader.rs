//! Reads a workbook: the sheet list from `xl/workbook.xml` and its
//! relationships, the shared string table, the cell styles that mark a
//! number as a date, and then one worksheet's rows, each handed to the
//! caller as text cells. Cells are text as Excel would export them:
//! numbers as written in the file, dates as ISO 8601, booleans as `TRUE`
//! and `FALSE`, errors as their code. Rows are padded to the sheet's
//! dimension so the output is rectangular, and gaps in row numbers are
//! empty rows.
//!
//! A worksheet's rows and the shared strings are read a piece at a time
//! as they inflate (`read_events`), so neither part is held whole for
//! them, and the strings are kept as one text with each one's end.
//! `merges` still inflates the sheet whole to find its ranges.

use crate::io::digits::Digits;
use std::borrow::Cow;
use std::cell::RefCell;

use crate::document::left_out::{Item, LeftOut};
use crate::io::sheets::{Beyond, EXCEL_COLUMNS, FURTHEST_ROW, Merge};
use crate::io::xml::{XmlEvent, XmlReader};
use crate::io::zip::{ZipArchive, ZipError};

#[derive(Debug)]
pub enum XlsxError {
    Zip(ZipError),
    /// A required part is missing or unreadable.
    Part(&'static str),
    NoSuchSheet {
        wanted: String,
        available: Vec<String>,
    },
}

impl std::fmt::Display for XlsxError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            XlsxError::Zip(error) => write!(formatter, "not a workbook package: {error:?}"),
            XlsxError::Part(part) => write!(formatter, "the workbook has no readable {part}"),
            XlsxError::NoSuchSheet { wanted, available } => write!(
                formatter,
                "no sheet '{wanted}' (the sheets are: {})",
                available.join(", ")
            ),
        }
    }
}

impl std::error::Error for XlsxError {}

pub struct Workbook<'a> {
    archive: ZipArchive<'a>,
    /// In workbook order.
    sheets: Vec<Sheet>,
    shared: SharedStrings,
    /// Per cell style index: whether its number format is a date.
    date_styles: Vec<bool>,
    /// Per cell style index: its number format code, `None` for General.
    style_formats: Vec<Option<String>>,
    date1904: bool,
    /// What the sheets read so far hold that rows of cells do not.
    left_out: RefCell<LeftOut>,
}

struct Sheet {
    name: String,
    part: String,
    hidden: bool,
}

impl<'a> Workbook<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Workbook<'a>, XlsxError> {
        let archive = ZipArchive::parse(bytes).map_err(XlsxError::Zip)?;
        let workbook_xml =
            read_text(&archive, "xl/workbook.xml").ok_or(XlsxError::Part("workbook part"))?;
        let rels = read_text(&archive, "xl/_rels/workbook.xml.rels").unwrap_or_default();
        let sheets = sheet_list(&workbook_xml, &rels);
        if sheets.is_empty() {
            return Err(XlsxError::Part("sheet"));
        }
        let date1904 =
            workbook_xml.contains("date1904=\"1\"") || workbook_xml.contains("date1904=\"true\"");
        let shared = shared_strings(&archive);
        let (date_styles, style_formats) = match read_text(&archive, "xl/styles.xml") {
            Some(text) => cell_styles(&text),
            None => (Vec::new(), Vec::new()),
        };
        Ok(Workbook {
            archive,
            sheets,
            shared,
            date_styles,
            style_formats,
            date1904,
            left_out: RefCell::default(),
        })
    }

    pub fn sheet_names(&self) -> Vec<&str> {
        self.sheets
            .iter()
            .map(|sheet| sheet.name.as_str())
            .collect()
    }

    /// The sheet index for a selector: none for the first sheet, a name,
    /// or a 1-based number.
    pub fn select(&self, selector: Option<&str>) -> Result<usize, XlsxError> {
        let Some(selector) = selector else {
            return Ok(0);
        };
        if let Some(index) = self.sheets.iter().position(|sheet| sheet.name == selector) {
            return Ok(index);
        }
        if let Some(number) = selector.unsigned::<usize>() {
            if number >= 1 && number <= self.sheets.len() {
                return Ok(number - 1);
            }
        }
        Err(XlsxError::NoSuchSheet {
            wanted: selector.to_string(),
            available: self.sheets.iter().map(|sheet| sheet.name.clone()).collect(),
        })
    }

    /// Hands every row of the sheet to `on_row`, as text cells, and
    /// returns what of the sheet was not read.
    pub fn read_rows<E>(
        &self,
        sheet: usize,
        mut on_row: impl FnMut(&[String]) -> Result<(), E>,
    ) -> Result<Beyond, E>
    where
        E: From<XlsxError>,
    {
        self.read_sheet(sheet, &mut |cells, _| on_row(cells))
            .map(|read| read.beyond)
    }

    /// The number format code of a cell style (`#,##0.00`, `d mmm yyyy`),
    /// `None` for General.
    pub fn style_format(&self, style: usize) -> Option<&str> {
        self.style_formats.get(style)?.as_deref()
    }

    /// Hands every row of the sheet to `on_row`, as text cells with each
    /// cell's style (its `cellXfs` index), and returns the sheet's merged
    /// ranges and what of it was not read.
    pub fn read_sheet<E>(&self, sheet: usize, on_row: &mut StyledRow<'_, E>) -> Result<SheetRead, E>
    where
        E: From<XlsxError>,
    {
        self.read_sheet_kinds(sheet, &mut |cells, styles, _| on_row(cells, styles))
    }

    /// As `read_sheet`, and says which cells are stored as text.
    pub fn read_sheet_kinds<E>(
        &self,
        sheet: usize,
        on_row: &mut KindedRow<'_, E>,
    ) -> Result<SheetRead, E>
    where
        E: From<XlsxError>,
    {
        let mut failed: Option<E> = None;
        let read = self.read_sheet_part(sheet, &mut |cells, styles, texts| match on_row(
            cells, styles, texts,
        ) {
            Ok(()) => true,
            Err(error) => {
                failed = Some(error);
                false
            }
        });
        if let Some(error) = failed {
            return Err(error);
        }
        Ok(read.ok_or(XlsxError::Part("worksheet part"))?)
    }

    /// Reads the sheet's part, handing each row to `on_row` until it
    /// returns false; `None` when the part cannot be read.
    fn read_sheet_part(&self, sheet: usize, on_row: &mut RowTaker<'_>) -> Option<SheetRead> {
        let mut pass = SheetPass::new();
        let sheet = &self.sheets[sheet];
        let readable = read_events(&self.archive, &sheet.part, &mut |event| {
            pass.event(self, event, on_row)
        });
        pass.count_hidden_columns();
        if sheet.hidden {
            pass.left_out.add(Item::HiddenSheet);
        }
        self.count_beside(&sheet.part, &mut pass.left_out);
        self.left_out.borrow_mut().add_all(&pass.left_out);
        readable.then_some(pass.read)
    }

    /// What the sheets read so far hold beside the values of their cells.
    pub fn left_out(&self) -> LeftOut {
        self.left_out.borrow().clone()
    }

    /// Counts what a sheet's relationships lead to: comments, and the
    /// pictures, charts and shapes of its drawing.
    fn count_beside(&self, part: &str, left_out: &mut LeftOut) {
        let (directory, file) = part.rsplit_once('/').unwrap_or(("", part));
        let Some(rels) = read_text(&self.archive, &format!("{directory}/_rels/{file}.rels")) else {
            return;
        };
        // A sheet has one of each; a file that names one again is not
        // read again.
        let (mut has_comments, mut has_drawing) = (false, false);
        for event in XmlReader::new(&rels) {
            let XmlEvent::Start {
                name, attributes, ..
            } = &event
            else {
                continue;
            };
            let (Some(kind), Some(target)) = (
                attribute(attributes, "Type"),
                attribute(attributes, "Target"),
            ) else {
                continue;
            };
            if local(name) != "Relationship" {
                continue;
            }
            let path = match (target.strip_prefix('/'), target.strip_prefix("../")) {
                (Some(absolute), _) => absolute.to_string(),
                (None, Some(beside)) => format!("xl/{beside}"),
                (None, None) => format!("{directory}/{target}"),
            };
            if kind.ends_with("/comments") && !has_comments {
                has_comments = true;
                read_events(&self.archive, &path, &mut |event| {
                    if let XmlEvent::Start { name, .. } = &event
                        && local(name) == "comment"
                    {
                        left_out.add(Item::Comment);
                    }
                    true
                });
            } else if kind.ends_with("/drawing") && !has_drawing {
                has_drawing = true;
                self.count_drawing(&path, left_out);
            }
        }
    }

    fn count_drawing(&self, part: &str, left_out: &mut LeftOut) {
        let mut in_fallback = false;
        let mut has_text = false;
        read_events(&self.archive, part, &mut |event| {
            match event {
                XmlEvent::Start {
                    name, self_closing, ..
                } if !in_fallback => match local(name) {
                    // What an older Excel is shown instead.
                    "Fallback" => in_fallback = !self_closing,
                    "pic" => left_out.add(Item::Picture),
                    "chart" => left_out.add(Item::Chart),
                    "sp" => has_text = false,
                    _ => {}
                },
                XmlEvent::Text(text) if !text.trim().is_empty() => has_text = true,
                XmlEvent::End { name } => match local(name) {
                    "Fallback" => in_fallback = false,
                    "sp" if !in_fallback => left_out.add(match has_text {
                        true => Item::Drawing,
                        false => Item::Shape,
                    }),
                    _ => {}
                },
                _ => {}
            }
            true
        });
    }

    /// The sheet's merged ranges as (row, column, rows, columns) from 0,
    /// without reading its rows (they follow the rows in the part).
    pub fn merges(&self, sheet: usize) -> Vec<(usize, usize, usize, usize)> {
        let Some(xml) = read_text(&self.archive, &self.sheets[sheet].part) else {
            return Vec::new();
        };
        let Some(start) = xml.find("mergeCells").and_then(|at| xml[..at].rfind('<')) else {
            return Vec::new();
        };
        XmlReader::new(&xml[start..])
            .filter_map(|event| match &event {
                XmlEvent::Start {
                    name, attributes, ..
                } if local(name) == "mergeCell" => {
                    attribute(attributes, "ref").and_then(merge_range)
                }
                _ => None,
            })
            .collect()
    }

    /// Writes the cell's text as the sheet shows it.
    fn cell_text(&self, cell: &Cell, out: &mut String) {
        match cell.kind {
            Kind::Shared => {
                let index: usize = cell.value.trim().parse().unwrap_or(usize::MAX);
                out.push_str(self.shared.get(index).unwrap_or_default());
            }
            Kind::Boolean => {
                if cell.value.trim() == "1" {
                    out.push_str("TRUE");
                } else {
                    out.push_str("FALSE");
                }
            }
            Kind::Number => {
                let is_date = cell
                    .style
                    .and_then(|style| self.date_styles.get(style).copied())
                    .unwrap_or(false);
                if is_date {
                    if let Ok(serial) = cell.value.trim().parse::<f64>() {
                        let elapsed = cell
                            .style
                            .and_then(|style| self.style_formats.get(style)?.as_deref())
                            .is_some_and(format_code_is_elapsed);
                        if elapsed && serial >= 0.0 {
                            out.push_str(&elapsed_text(serial));
                        } else {
                            write_serial_iso(serial, self.date1904, out);
                        }
                        return;
                    }
                }
                out.push_str(cell.value.trim());
            }
            Kind::Text => decode_escapes(&cell.value, out),
            Kind::Other => out.push_str(&cell.value),
        }
    }
}

/// What a worksheet read whole gives besides its rows.
#[derive(Debug, Default)]
pub struct SheetRead {
    /// The merged ranges as (row, column, rows, columns) from 0.
    pub merges: Vec<Merge>,
    pub beyond: Beyond,
}

/// What is known while a worksheet is read, from one piece of it to the
/// next.
struct SheetPass {
    read: SheetRead,
    /// The row's cells are the first `live` of these: the texts are kept
    /// from row to row and written over.
    cells: Vec<String>,
    live: usize,
    /// How many cells the file has for the row.
    placed: usize,
    styles: Vec<Option<usize>>,
    texts: Vec<bool>,
    /// A row the file skips is an empty row of the sheet's width.
    gap: Vec<String>,
    no_styles: Vec<Option<usize>>,
    no_texts: Vec<bool>,
    width: usize,
    /// The most cells a row had: `dimension` may be absent, or wrong.
    widest: usize,
    /// The first and last of each run of hidden columns, from 1.
    hidden_columns: Vec<(usize, usize)>,
    next_row: u64,
    in_sheet_data: bool,
    in_value: bool,
    current: Cell,
    /// The open cell has a formula, and a value is stored for it.
    has_formula: bool,
    has_value: bool,
    left_out: LeftOut,
}

impl SheetPass {
    fn new() -> SheetPass {
        SheetPass {
            read: SheetRead::default(),
            cells: Vec::new(),
            live: 0,
            placed: 0,
            styles: Vec::new(),
            texts: Vec::new(),
            gap: Vec::new(),
            no_styles: Vec::new(),
            no_texts: Vec::new(),
            width: 0,
            widest: 0,
            hidden_columns: Vec::new(),
            next_row: 1,
            in_sheet_data: false,
            in_value: false,
            current: Cell::default(),
            has_formula: false,
            has_value: false,
            left_out: LeftOut::default(),
        }
    }

    /// Takes one event of the part; false once `on_row` has had enough.
    fn event(
        &mut self,
        workbook: &Workbook<'_>,
        event: XmlEvent<'_>,
        on_row: &mut RowTaker<'_>,
    ) -> bool {
        match event {
            XmlEvent::Start {
                name,
                attributes,
                self_closing,
            } => match local(name) {
                "dimension" => {
                    if let Some(reference) = attribute(&attributes, "ref") {
                        self.width = dimension_width(reference);
                        pad(&mut self.gap, self.width);
                    }
                }
                "sheetData" => self.in_sheet_data = !self_closing,
                "row" if self.in_sheet_data => {
                    // Every row is read, past Excel's last too, but a gap
                    // is filled only so far: a row number may be damage.
                    let declared = attribute(&attributes, "r")
                        .and_then(|text| text.unsigned::<u64>())
                        .unwrap_or(self.next_row);
                    let number = declared.min(self.next_row.max(FURTHEST_ROW as u64));
                    let beyond = &mut self.read.beyond;
                    beyond.blank_rows = beyond.blank_rows.max(declared - number);
                    while self.next_row < number {
                        self.no_styles.resize(self.gap.len(), None);
                        self.no_texts.resize(self.gap.len(), false);
                        if !on_row(&self.gap, &self.no_styles, &self.no_texts) {
                            return false;
                        }
                        self.next_row += 1;
                    }
                    if is_set(&attributes, "hidden") {
                        self.left_out.add(Item::HiddenRow);
                    }
                    self.live = 0;
                    self.placed = 0;
                    self.styles.clear();
                    self.texts.clear();
                    if self_closing {
                        self.next_row += 1;
                        return self.row(on_row);
                    }
                }
                "c" if self.in_sheet_data => {
                    self.current.column = attribute(&attributes, "r")
                        .map(column_index)
                        .unwrap_or(self.live);
                    self.current.kind = match attribute(&attributes, "t") {
                        None | Some("n") => Kind::Number,
                        Some("s") => Kind::Shared,
                        Some("b") => Kind::Boolean,
                        Some("inlineStr" | "str") => Kind::Text,
                        Some(_) => Kind::Other,
                    };
                    self.current.style =
                        attribute(&attributes, "s").and_then(|text| text.unsigned());
                    self.current.value.clear();
                    self.has_formula = false;
                    self.has_value = false;
                    if self_closing {
                        self.place(workbook);
                    }
                }
                "mergeCell" => {
                    if let Some(range) = attribute(&attributes, "ref").and_then(merge_range) {
                        self.read.merges.push(range);
                    }
                }
                "v" | "t" if self.in_sheet_data => {
                    self.in_value = !self_closing;
                    self.has_value = true;
                }
                other => self.beside(other, &attributes),
            },
            XmlEvent::Text(text) => {
                if self.in_value {
                    self.current.value.push_str(&text);
                }
            }
            XmlEvent::End { name } => match local(name) {
                "v" | "t" => self.in_value = false,
                "c" if self.in_sheet_data => self.place(workbook),
                "row" if self.in_sheet_data => {
                    self.next_row += 1;
                    return self.row(on_row);
                }
                "sheetData" => self.in_sheet_data = false,
                _ => {}
            },
        }
        true
    }

    /// Takes an element that is no value: a formula, or what a sheet says
    /// of its cells. Apart from `event`, which every cell goes through.
    #[inline(never)]
    fn beside(&mut self, name: &str, attributes: &[(&str, Cow<'_, str>)]) {
        match name {
            "f" if self.in_sheet_data => self.has_formula = true,
            "col" if is_set(attributes, "hidden") => {
                let bound = |name| {
                    attribute(attributes, name)
                        .and_then(|text| text.unsigned::<usize>())
                        .unwrap_or(0)
                };
                self.hidden_columns
                    .push((bound("min").max(1), bound("max")));
            }
            "cfRule" => self.left_out.add(Item::Conditional),
            "dataValidation" => self.left_out.add(Item::Validation),
            _ => {}
        }
    }

    /// Counts the hidden columns, once the rows have said how far the
    /// sheet goes: columns past its content hide nothing.
    fn count_hidden_columns(&mut self) {
        let width = self.width.max(self.widest);
        for (first, last) in std::mem::take(&mut self.hidden_columns) {
            let hidden = (last.min(width) + 1).saturating_sub(first);
            self.left_out.add_many(Item::HiddenColumn, hidden);
        }
    }

    /// Hands over the open row, padded to the sheet's width.
    fn row(&mut self, on_row: &mut RowTaker<'_>) -> bool {
        while self.live < self.width {
            self.empty_cell();
        }
        self.widest = self.widest.max(self.live);
        self.styles.resize(self.live, None);
        self.texts.resize(self.live, false);
        on_row(&self.cells[..self.live], &self.styles, &self.texts)
    }

    /// Adds an empty cell to the row.
    fn empty_cell(&mut self) {
        match self.cells.get_mut(self.live) {
            Some(cell) => cell.clear(),
            None => self.cells.push(String::new()),
        }
        self.live += 1;
    }

    /// Puts the cell's text, its style, and whether it is text at its
    /// column, filling the gap before it with empties.
    fn place(&mut self, workbook: &Workbook<'_>) {
        if self.has_formula {
            self.left_out.add(match self.has_value {
                true => Item::Formula,
                false => Item::UnvaluedFormula,
            });
        }
        let column = self.current.column;
        // Past the last column a row goes on as far as it has cells: a
        // reference alone may be damage, and is not padded out to.
        if column >= EXCEL_COLUMNS.saturating_add(self.placed).max(self.live + 1) {
            if !self.current.value.is_empty() {
                self.read.beyond.cells += 1;
            }
            return;
        }
        self.placed += 1;
        while self.live <= column {
            self.empty_cell();
        }
        let text = &mut self.cells[column];
        text.clear();
        workbook.cell_text(&self.current, text);
        if self.styles.len() <= column {
            self.styles.resize(column + 1, None);
        }
        self.styles[column] = self.current.style;
        if self.texts.len() <= column {
            self.texts.resize(column + 1, false);
        }
        self.texts[column] = matches!(self.current.kind, Kind::Shared | Kind::Text);
    }
}

/// Excel's `_xHHHH_` escapes in a string: a control character it cannot
/// write raw, a surrogate pair as two escapes, or `_x005F_` for a literal
/// underscore that would otherwise start one.
fn decode_escapes(text: &str, out: &mut String) {
    if !text.contains("_x") {
        out.push_str(text);
        return;
    }
    let escape = |at: usize| -> Option<u32> {
        let bytes = text.as_bytes();
        let hex = text.get(at + 2..at + 6)?;
        (bytes[at] == b'_'
            && bytes[at + 1] == b'x'
            && bytes.get(at + 6) == Some(&b'_')
            && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(hex, 16).ok())?
    };
    let mut at = 0;
    while at < text.len() {
        if let Some(code) = escape(at) {
            let mut used = 7;
            let mut code = code;
            if (0xD800..0xDC00).contains(&code)
                && let Some(low) = escape(at + 7).filter(|low| (0xDC00..0xE000).contains(low))
            {
                code = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                used = 14;
            }
            if let Some(character) = char::from_u32(code) {
                out.push(character);
                at += used;
                continue;
            }
        }
        let character = text[at..].chars().next().unwrap_or('_');
        out.push(character);
        at += character.len_utf8();
    }
}

#[derive(Default)]
struct Cell {
    column: usize,
    kind: Kind,
    style: Option<usize>,
    value: String,
}

/// How a cell's value is stored (its `t` attribute).
#[derive(Default, Clone, Copy)]
enum Kind {
    /// `n`, or no attribute: a number, or a date by its style.
    #[default]
    Number,
    /// `s`: an index into the shared strings.
    Shared,
    /// `b`
    Boolean,
    /// `inlineStr` and `str`: text in the cell itself.
    Text,
    /// Anything else (`e`, `d`): shown as written.
    Other,
}

/// A handler of a row's cells and their styles (`Workbook::read_sheet`).
pub type StyledRow<'a, E> = dyn FnMut(&[String], &[Option<usize>]) -> Result<(), E> + 'a;

/// A handler of a row's cells, their styles, and which of them the file
/// stores as text (shared, inline, and formula strings) rather than as
/// numbers, dates, or booleans (`Workbook::read_sheet_kinds`).
pub type KindedRow<'a, E> = dyn FnMut(&[String], &[Option<usize>], &[bool]) -> Result<(), E> + 'a;

/// `KindedRow` inside the reader: false stops the read.
type RowTaker<'a> = dyn FnMut(&[String], &[Option<usize>], &[bool]) -> bool + 'a;

/// `B2:C4` as (row, column, rows, columns) from 0.
fn merge_range(reference: &str) -> Option<(usize, usize, usize, usize)> {
    let (start, end) = reference.split_once(':')?;
    let point = |cell: &str| -> Option<(usize, usize)> {
        let split = cell.find(|c: char| c.is_ascii_digit())?;
        let row: usize = cell[split..].unsigned()?;
        Some((row.checked_sub(1)?, column_index(&cell[..split])))
    };
    let (top, left) = point(start)?;
    let (bottom, right) = point(end)?;
    let right = right.min(EXCEL_COLUMNS - 1);
    (bottom >= top && right >= left).then(|| (top, left, bottom - top + 1, right - left + 1))
}

fn pad(cells: &mut Vec<String>, width: usize) {
    while cells.len() < width {
        cells.push(String::new());
    }
}

fn read_text(archive: &ZipArchive<'_>, name: &str) -> Option<String> {
    let entry = archive.find(name)?;
    let mut bytes = Vec::new();
    archive.read(entry, &mut bytes).ok()?;
    String::from_utf8(bytes).ok()
}

/// How much of a part is inflated at a time.
const PIECE: usize = 1 << 20;

/// Hands a part's XML events to `each`, which returns whether to go on,
/// reading the part a piece at a time: an event is handed over once all
/// of it has been read, so the events are those of the whole part while
/// only a piece and the event it cut short are held. False when the part
/// is missing, damaged, longer than it declares, or not UTF-8.
fn read_events(
    archive: &ZipArchive<'_>,
    name: &str,
    each: &mut dyn FnMut(XmlEvent<'_>) -> bool,
) -> bool {
    let Some(entry) = archive.find(name) else {
        return false;
    };
    let Ok(mut stream) = archive.stream(entry) else {
        return false;
    };
    let mut buffer: Vec<u8> = Vec::new();
    let mut produced = 0u64;
    let mut piece = PIECE;
    loop {
        let held = buffer.len();
        let Ok(more) = stream.next_piece(&mut buffer, piece) else {
            return false;
        };
        produced += (buffer.len() - held) as u64;
        if produced > entry.uncompressed_size {
            return false;
        }
        // A character cut by the end of the piece waits for the next.
        let text = match std::str::from_utf8(&buffer) {
            Ok(text) => text,
            Err(error) if more && error.error_len().is_none() => {
                match std::str::from_utf8(&buffer[..error.valid_up_to()]) {
                    Ok(text) => text,
                    Err(_) => return false,
                }
            }
            Err(_) => return false,
        };
        let mut reader = XmlReader::new(text);
        let mut consumed = 0;
        while let Some(event) = reader.next() {
            // An event that reaches the end of the piece may go on.
            if more && reader.position() == text.len() {
                break;
            }
            if !each(event) {
                return true;
            }
            consumed = reader.position();
        }
        if !more {
            return true;
        }
        // An event longer than the piece is read in doubling steps, not
        // looked at again after every piece.
        piece = if consumed == 0 {
            buffer.len().max(PIECE)
        } else {
            PIECE
        };
        buffer.drain(..consumed);
    }
}

/// An element's name without its namespace prefix (`x:row` is `row`).
fn local(name: &str) -> &str {
    let prefix = name.bytes().rposition(|byte| byte == b':');
    match prefix {
        Some(colon) => &name[colon + 1..],
        None => name,
    }
}

fn attribute<'e>(attributes: &'e [(&str, Cow<'_, str>)], name: &str) -> Option<&'e str> {
    attributes
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.as_ref())
}

/// Whether an attribute that is true or false is true.
fn is_set(attributes: &[(&str, Cow<'_, str>)], name: &str) -> bool {
    matches!(attribute(attributes, name), Some("1" | "true"))
}

/// `<sheet name= r:id=>` entries joined to the relationship targets.
fn sheet_list(workbook_xml: &str, rels: &str) -> Vec<Sheet> {
    let mut targets: Vec<(String, String)> = Vec::new();
    for event in XmlReader::new(rels) {
        if let XmlEvent::Start {
            name, attributes, ..
        } = &event
            && local(name) == "Relationship"
        {
            if let (Some(id), Some(target)) =
                (attribute(attributes, "Id"), attribute(attributes, "Target"))
            {
                let path = match target.strip_prefix('/') {
                    Some(absolute) => absolute.to_string(),
                    None => format!("xl/{target}"),
                };
                targets.push((id.to_string(), path));
            }
        }
    }
    let mut sheets = Vec::new();
    let mut fallback = 1;
    for event in XmlReader::new(workbook_xml) {
        if let XmlEvent::Start {
            name, attributes, ..
        } = &event
            && local(name) == "sheet"
        {
            let name = attribute(attributes, "name").unwrap_or("Sheet").to_string();
            let id = attribute(attributes, "r:id").or_else(|| attribute(attributes, "id"));
            let part = id
                .and_then(|id| targets.iter().find(|(known, _)| known == id))
                .map(|(_, path)| path.clone())
                .unwrap_or_else(|| format!("xl/worksheets/sheet{fallback}.xml"));
            fallback += 1;
            let hidden = matches!(
                attribute(attributes, "state"),
                Some("hidden" | "veryHidden")
            );
            sheets.push(Sheet { name, part, hidden });
        }
    }
    sheets
}

/// The shared strings as one text, each ending where the next begins.
#[derive(Default)]
struct SharedStrings {
    text: String,
    ends: Vec<u32>,
}

impl SharedStrings {
    fn get(&self, index: usize) -> Option<&str> {
        let end = *self.ends.get(index)? as usize;
        let start = match index.checked_sub(1) {
            Some(previous) => *self.ends.get(previous)? as usize,
            None => 0,
        };
        self.text.get(start..end)
    }

    /// Adds a string as the file writes it; false when the table is full.
    fn push(&mut self, written: &str) -> bool {
        decode_escapes(written, &mut self.text);
        match u32::try_from(self.text.len()) {
            Ok(end) => {
                self.ends.push(end);
                true
            }
            Err(_) => false,
        }
    }
}

/// The shared string table: each `si` is its `t` runs joined. A table
/// that cannot be read is no table.
fn shared_strings(archive: &ZipArchive<'_>) -> SharedStrings {
    let mut strings = SharedStrings::default();
    let mut current = String::new();
    let mut in_item = false;
    let mut in_text = false;
    let mut in_phonetic = false;
    let mut fits = true;
    let readable = read_events(archive, "xl/sharedStrings.xml", &mut |event| {
        match event {
            XmlEvent::Start {
                name, self_closing, ..
            } => match local(name) {
                "si" => {
                    in_item = true;
                    current.clear();
                    if self_closing {
                        fits = strings.push("");
                        in_item = false;
                    }
                }
                "rPh" => in_phonetic = !self_closing,
                "t" if in_item && !in_phonetic => in_text = !self_closing,
                _ => {}
            },
            XmlEvent::Text(text) => {
                if in_text {
                    current.push_str(&text);
                }
            }
            XmlEvent::End { name } => match local(name) {
                "t" => in_text = false,
                "rPh" => in_phonetic = false,
                "si" => {
                    fits = strings.push(&current);
                    current.clear();
                    in_item = false;
                }
                _ => {}
            },
        }
        fits
    });
    if readable && fits {
        strings
    } else {
        SharedStrings::default()
    }
}

/// Per `cellXfs` entry, whether its number format shows a date or time, and
/// its format code (`None` for General).
fn cell_styles(xml: &str) -> (Vec<bool>, Vec<Option<String>>) {
    let mut custom_dates: Vec<u32> = Vec::new();
    let mut custom_codes: Vec<(u32, String)> = Vec::new();
    let mut styles = Vec::new();
    let mut formats = Vec::new();
    let mut in_cell_xfs = false;
    for event in XmlReader::new(xml) {
        match event {
            XmlEvent::Start {
                name,
                attributes,
                self_closing,
            } => match local(name) {
                "numFmt" => {
                    let id =
                        attribute(&attributes, "numFmtId").and_then(|text| text.unsigned::<u32>());
                    let code = attribute(&attributes, "formatCode").unwrap_or("");
                    if let Some(id) = id {
                        if format_code_is_date(code) {
                            custom_dates.push(id);
                        }
                        custom_codes.push((id, code.to_string()));
                    }
                }
                "cellXfs" => in_cell_xfs = !self_closing,
                "xf" if in_cell_xfs => {
                    let id = attribute(&attributes, "numFmtId")
                        .and_then(|text| text.unsigned::<u32>())
                        .unwrap_or(0);
                    styles.push(builtin_is_date(id) || custom_dates.contains(&id));
                    formats.push(
                        custom_codes
                            .iter()
                            .find(|(known, _)| *known == id)
                            .map(|(_, code)| code.clone())
                            .or_else(|| builtin_code(id).map(str::to_string))
                            .filter(|code| !code.eq_ignore_ascii_case("general")),
                    );
                }
                _ => {}
            },
            XmlEvent::End { name } if local(name) == "cellXfs" => in_cell_xfs = false,
            _ => {}
        }
    }
    (styles, formats)
}

/// The code of a built-in number format (ECMA-376 18.8.30), as Excel shows
/// it in the en-US locale.
fn builtin_code(id: u32) -> Option<&'static str> {
    Some(match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "m/d/yyyy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yyyy h:mm",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mmss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

fn builtin_is_date(id: u32) -> bool {
    matches!(id, 14..=22 | 27..=36 | 45..=47 | 50..=58)
}

/// A format code shows a date or time when, outside quotes and brackets,
/// it uses day, month, year, hour, or second tokens.
fn format_code_is_date(code: &str) -> bool {
    let mut in_quotes = false;
    let mut in_brackets = false;
    let mut escaped = false;
    for character in code.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '"' => in_quotes = !in_quotes,
            '[' if !in_quotes => in_brackets = true,
            ']' if !in_quotes => in_brackets = false,
            'd' | 'D' | 'm' | 'M' | 'y' | 'Y' | 'h' | 'H' | 's' | 'S'
                if !in_quotes && !in_brackets =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

/// A format code that counts elapsed time (`[h]:mm:ss`, `[mm]:ss`): a
/// duration, not a point on the calendar.
fn format_code_is_elapsed(code: &str) -> bool {
    let mut in_quotes = false;
    let mut chars = code.chars();
    while let Some(character) = chars.next() {
        match character {
            '\\' => {
                chars.next();
            }
            '"' => in_quotes = !in_quotes,
            '[' if !in_quotes => {
                let name: String = chars.by_ref().take_while(|&c| c != ']').collect();
                let mut letters = name.chars();
                if let Some(first) = letters.next()
                    && matches!(first, 'h' | 'H' | 'm' | 'M' | 's' | 'S')
                    && letters.all(|c| c.eq_ignore_ascii_case(&first))
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// A duration in days as `H:MM:SS` with the hours uncapped (`30:05:00`).
fn elapsed_text(serial: f64) -> String {
    let total = (serial * 86_400.0).round() as u64;
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        (total / 60) % 60,
        total % 60
    )
}

/// Further than any column is read to, and small enough to count with.
const NO_COLUMN: usize = 1 << 30;

/// `A1` -> 0, `AB12` -> 27, stopping at `NO_COLUMN`.
fn column_index(reference: &str) -> usize {
    let mut index = 0usize;
    for byte in reference.bytes() {
        if !byte.is_ascii_alphabetic() {
            break;
        }
        let digit = (byte.to_ascii_uppercase() - b'A') as usize + 1;
        index = index
            .saturating_mul(26)
            .saturating_add(digit)
            .min(NO_COLUMN);
    }
    index.saturating_sub(1)
}

/// The column count of `A1:D10`: rows are padded to it, so no more than
/// Excel's.
fn dimension_width(reference: &str) -> usize {
    let last = reference.rsplit(':').next().unwrap_or(reference);
    (column_index(last) + 1).min(EXCEL_COLUMNS)
}

/// An Excel serial as ISO 8601: a date when it has no time part, a time
/// when it has no date part, otherwise both.
pub fn serial_to_iso(serial: f64, date1904: bool) -> String {
    let mut text = String::new();
    write_serial_iso(serial, date1904, &mut text);
    text
}

/// `serial_to_iso`, appended to `out`.
fn write_serial_iso(serial: f64, date1904: bool, out: &mut String) {
    use std::fmt::Write;
    // Rounded to whole seconds first, so a moment just before midnight
    // carries into the next day instead of showing the old one.
    let rounded = (serial * 86_400.0).round();
    let (days, seconds_total) = if serial < 1.0 && !date1904 {
        // A time of day never reaches 24:00:00.
        (0.0, (rounded as u64).min(86_399))
    } else {
        (
            (rounded / 86_400.0).floor(),
            rounded.rem_euclid(86_400.0) as u64,
        )
    };
    let (hour, minute, second) = (
        seconds_total / 3600,
        (seconds_total / 60) % 60,
        seconds_total % 60,
    );
    let has_time = seconds_total > 0;
    // Writing to a `String` does not fail.
    if days < 1.0 && !date1904 {
        let _ = write!(out, "{hour:02}:{minute:02}:{second:02}");
        return;
    }
    let unix_days = if date1904 {
        days as i64 - 24_107
    } else if days < 61.0 {
        days as i64 - 25_568
    } else {
        days as i64 - 25_569
    };
    let (year, month, day) = civil_from_days(unix_days);
    let _ = write!(out, "{year:04}-{month:02}-{day:02}");
    if has_time {
        let _ = write!(out, "T{hour:02}:{minute:02}:{second:02}");
    }
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::Effort;
    use crate::io::xlsx::XlsxWriter;

    #[test]
    fn serials_become_iso_dates_and_times() {
        assert_eq!(serial_to_iso(45_296.0, false), "2024-01-05");
        assert_eq!(serial_to_iso(1.0, false), "1900-01-01");
        assert_eq!(serial_to_iso(59.0, false), "1900-02-28");
        assert_eq!(serial_to_iso(61.0, false), "1900-03-01");
        assert_eq!(serial_to_iso(45_296.5, false), "2024-01-05T12:00:00");
        assert_eq!(serial_to_iso(0.75, false), "18:00:00");
        assert_eq!(serial_to_iso(43_834.0, true), "2024-01-05");
    }

    #[test]
    fn a_sheet_longer_than_a_piece_reads_back_whole() {
        // Rows whose characters and entities fall on the ends of the
        // pieces the reader inflates.
        let mut writer = XlsxWriter::new(Vec::new(), "Sheet1", Effort::default()).expect("opens");
        let mut written: Vec<Vec<String>> = Vec::new();
        for row in 0..30_000u32 {
            let cells = vec![
                format!("r{row}"),
                format!("caf\u{e9} & <{row}> \u{65e5}\u{672c}\u{8a9e} \u{1f600}"),
                String::new(),
                (row % 97).to_string(),
                "\u{3042}".repeat((row % 7) as usize),
            ];
            writer
                .write_row(cells.iter().map(String::as_str))
                .expect("writes");
            written.push(cells);
        }
        let (bytes, _) = writer.finish().expect("finishes");
        let workbook = Workbook::open(&bytes).expect("reads");
        let mut rows: Vec<Vec<String>> = Vec::new();
        workbook
            .read_rows(0, |cells| -> Result<(), XlsxError> {
                rows.push(cells.to_vec());
                Ok(())
            })
            .expect("rows");
        assert_eq!(rows.len(), written.len());
        assert!(rows == written);
        assert!(workbook.merges(0).is_empty());
    }

    #[test]
    fn column_references_and_dimensions() {
        assert_eq!(column_index("A1"), 0);
        assert_eq!(column_index("Z9"), 25);
        assert_eq!(column_index("AA1"), 26);
        assert_eq!(dimension_width("A1:D10"), 4);
    }

    #[test]
    fn format_codes_that_are_dates() {
        assert!(format_code_is_date("yyyy-mm-dd"));
        assert!(format_code_is_date("[$-409]d-mmm-yy;@"));
        assert!(format_code_is_date("h:mm AM/PM"));
        assert!(!format_code_is_date("0.00"));
        assert!(!format_code_is_date("#,##0 \"dollars\""));
        assert!(!format_code_is_date("[Red]0"));
        assert!(!format_code_is_date("General"));
    }

    #[test]
    fn merged_ranges_and_style_formats() {
        assert_eq!(merge_range("B2:C4"), Some((1, 1, 3, 2)));
        assert_eq!(merge_range("A1:A1"), Some((0, 0, 1, 1)));
        assert_eq!(merge_range("C1:A1"), None);
        let styles = r#"<styleSheet><numFmts count="1"><numFmt numFmtId="164" formatCode="&quot;£&quot;#,##0"/></numFmts><cellXfs count="4"><xf numFmtId="0"/><xf numFmtId="164"/><xf numFmtId="10"/><xf numFmtId="14"/></cellXfs></styleSheet>"#;
        let (dates, formats) = cell_styles(styles);
        assert_eq!(dates, [false, false, false, true]);
        assert_eq!(
            formats,
            [
                None,
                Some("\"£\"#,##0".to_string()),
                Some("0.00%".to_string()),
                Some("m/d/yyyy".to_string())
            ]
        );
    }
}
