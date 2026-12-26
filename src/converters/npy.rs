//! NumPy arrays out (CSV, TSV, JSON, Excel, OpenDocument) and numeric
//! tables in. An `.npz` is a ZIP of `.npy` files, and its arrays are
//! treated as a workbook's sheets: each its own CSV, or a sheet or JSON
//! member of one file, or the one `--sheet` picks.

use std::borrow::Cow;
use std::io::Write;

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Parts, Tier};
use crate::converters::hub::read_binary_document;
use crate::converters::properties::write_row;
use crate::event::Context;
use crate::format::formats;
use crate::format::{Format, Setting};
use crate::io::csv::{CsvReader, CsvWriter, Record};
use crate::io::json::JsonWriter;
use crate::io::npy::{self, Array, Column, Dtype, NpyError, Scalar, Value, writer};
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
use crate::io::ods::OdsWriter;
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
use crate::io::sheets::FirstRow;
use crate::io::words::{add_after, digits, owned, trim};
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
use crate::io::xlsx::{XlsxCell as Cell, XlsxWriter};
use crate::io::zip::ZipArchive;
use crate::limits;
use crate::value::note_once;
use crate::value::number::{Double, as_double, canonical};

/// The longest `descr` for which `np.load` takes the header as it is, the
/// rest of the header counted.
const NUMPY_HEADER: usize = 9_900;
const PROGRESS_INTERVAL: usize = 4096;
/// The most columns a table has: a worksheet's.
const SHEET_COLUMNS: usize = npy::reader::COLUMNS as usize;

#[derive(Clone, Copy, PartialEq)]
pub enum Target {
    Rows(u8),
    Json,
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    Xlsx,
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    Ods,
}

pub struct NpyTo {
    name: &'static str,
    from: &'static Format,
    to: &'static Format,
    target: Target,
    note: &'static str,
}

const ROWS_NOTE: &str = "a 1-D array is one column, a 2-D array a table, a record array its fields as named columns; more dimensions are refused; the dtype is not kept";
const NPZ_ROWS_NOTE: &str = "each array its own file (or the one --sheet picks); a 1-D array is one column, a 2-D array a table, a record array its fields as named columns; an array of more dimensions, or of a type that is not read, is left out, and refused when there is no other; the dtype is not kept";
const JSON_NOTE: &str = "dimensions nest as arrays and records are objects; complex numbers, nan, and infinities become strings, untyped bytes base64; the dtype is not kept";
const NPZ_JSON_NOTE: &str = "one array as itself, several an object keyed by array name; dimensions nest as arrays and records are objects; complex numbers, nan, and infinities become strings; an array of a type that is not read is left out, and refused when there is no other; the dtype is not kept";
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
macro_rules! arrays_note {
    () => {
        "a sheet per array (or the one --sheet picks), named after it as far as a sheet can be; a 1-D array is one column, a 2-D array a table, a record array its fields under a header row; an array of more dimensions, or of a type that is not read, is left out, and refused when there is no other; the dtype is not kept; past 1,048,576 rows an array continues on further sheets (a record array's under its header row again)"
    };
}
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
const SHEET_NOTE: &str = arrays_note!();
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
const WORKBOOK_NOTE: &str = concat!(
    arrays_note!(),
    "; text of more than 32,767 characters in a cell is cut there"
);

macro_rules! npy_to {
    ($constant:ident, $name:literal, $from:ident, $to:ident, $target:expr, $note:expr) => {
        pub static $constant: NpyTo = NpyTo {
            name: $name,
            from: &formats::$from,
            to: &formats::$to,
            target: $target,
            note: $note,
        };
    };
}

npy_to!(
    NPY_TO_CSV,
    "npy-to-csv",
    NPY,
    CSV,
    Target::Rows(b','),
    ROWS_NOTE
);
npy_to!(
    NPY_TO_TSV,
    "npy-to-tsv",
    NPY,
    TSV,
    Target::Rows(b'\t'),
    ROWS_NOTE
);
npy_to!(
    NPY_TO_JSON,
    "npy-to-json",
    NPY,
    JSON,
    Target::Json,
    JSON_NOTE
);
npy_to!(
    NPZ_TO_CSV,
    "npz-to-csv",
    NPZ,
    CSV,
    Target::Rows(b','),
    NPZ_ROWS_NOTE
);
npy_to!(
    NPZ_TO_TSV,
    "npz-to-tsv",
    NPZ,
    TSV,
    Target::Rows(b'\t'),
    NPZ_ROWS_NOTE
);
npy_to!(
    NPZ_TO_JSON,
    "npz-to-json",
    NPZ,
    JSON,
    Target::Json,
    NPZ_JSON_NOTE
);
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
npy_to!(
    NPY_TO_XLSX,
    "npy-to-xlsx",
    NPY,
    XLSX,
    Target::Xlsx,
    WORKBOOK_NOTE
);
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
npy_to!(
    NPZ_TO_XLSX,
    "npz-to-xlsx",
    NPZ,
    XLSX,
    Target::Xlsx,
    WORKBOOK_NOTE
);
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
npy_to!(NPY_TO_ODS, "npy-to-ods", NPY, ODS, Target::Ods, SHEET_NOTE);
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
npy_to!(NPZ_TO_ODS, "npz-to-ods", NPZ, ODS, Target::Ods, SHEET_NOTE);

impl From<NpyError> for ConvertError {
    fn from(error: NpyError) -> Self {
        match error {
            NpyError::Malformed(message) => ConvertError::Malformed {
                location: Location::default(),
                message: message.into_owned(),
            },
            NpyError::Unsupported(message) => ConvertError::Unsupported(message.into_owned()),
        }
    }
}

/// The arrays of an input, by name, each read when asked for.
struct Arrays<'a> {
    bytes: &'a [u8],
    zip: Option<ZipArchive<'a>>,
    /// The name and, in an `.npz`, the entry of each array chosen.
    chosen: Vec<(String, usize)>,
}

impl<'a> Arrays<'a> {
    fn open(
        bytes: &'a [u8],
        npz: bool,
        name: &'static str,
        context: &mut Context<'_>,
    ) -> Result<Arrays<'a>, ConvertError> {
        if !npz {
            return Ok(Arrays {
                bytes,
                zip: None,
                chosen: vec![(String::new(), 0)],
            });
        }
        let zip = ZipArchive::parse(bytes).map_err(zip_error)?;
        let mut chosen = Vec::new();
        for (at, entry) in zip.entries().iter().enumerate() {
            if entry.is_directory() {
                continue;
            }
            let Some(stem) = entry.name.strip_suffix(".npy") else {
                let description = format!("'{}' is not an array, left out", entry.name);
                context.loss(name, Location::default(), description);
                continue;
            };
            chosen.push((owned(stem), at));
        }
        if chosen.is_empty() {
            return Err(ConvertError::Unsupported(
                "the archive holds no .npy arrays".to_string(),
            ));
        }
        if let Some(wanted) = context.options.sheet.as_deref() {
            let named = chosen.iter().position(|(array, _)| array == wanted);
            let numbered = digits(wanted).map(|number| number as usize);
            let at = named.or(numbered.and_then(|number| number.checked_sub(1)));
            if at.is_none_or(|at| at >= chosen.len()) {
                let mut available = String::new();
                for (name, _) in &chosen {
                    add_after(&mut available, ", ", name);
                }
                return Err(ConvertError::Unsupported(format!(
                    "no array '{wanted}'; the archive holds {available}"
                )));
            }
            chosen.truncate(at.unwrap_or(0) + 1);
            chosen.drain(..at.unwrap_or(0));
        }
        Ok(Arrays {
            bytes,
            zip: Some(zip),
            chosen,
        })
    }

    /// The name of a sheet for the array.
    fn title(&self, at: usize) -> &str {
        match self.chosen[at].0.as_str() {
            "" => "Sheet1",
            name => name,
        }
    }

    fn contents(&self, at: usize) -> Result<Cow<'a, [u8]>, ConvertError> {
        match &self.zip {
            None => Ok(Cow::Borrowed(self.bytes)),
            Some(zip) => {
                let entry = &zip.entries()[self.chosen[at].1];
                zip.contents(entry).map_err(zip_error)
            }
        }
    }
}

fn zip_error(error: crate::io::zip::ZipError) -> ConvertError {
    ConvertError::Malformed {
        location: Location::default(),
        message: error.to_string(),
    }
}

/// What reading values lost, each said once.
#[derive(Default)]
struct Notes(Vec<String>);

impl Notes {
    fn value(&mut self, value: Value, json: bool) {
        let note = match value {
            Value::DamagedText => "strings that are not valid text were read byte by byte",
            Value::Rounded => "extended-precision floats rounded to 64 bits",
            Value::Binary => "untyped bytes written as base64 text",
            Value::Complex if json => "complex numbers written as strings",
            Value::NonFinite if json => "nan and infinities have no JSON form, written as strings",
            _ => return,
        };
        note_once(&mut self.0, note);
    }

    fn report(self, name: &'static str, context: &mut Context<'_>) {
        for note in self.0 {
            context.loss(name, Location::default(), note);
        }
    }
}

/// An array laid out as a table.
struct Table<'a> {
    array: Array<'a>,
    columns: Vec<Column>,
    rows: usize,
    width: usize,
}

impl<'a> Table<'a> {
    fn new(array: Array<'a>) -> Result<Table<'a>, ConvertError> {
        let columns = array.columns();
        let (rows, width) = match (&array.dtype, array.shape.as_slice()) {
            (Dtype::Record(_), []) => (1, columns.len()),
            (Dtype::Record(_), [rows]) => (*rows, columns.len()),
            (Dtype::Scalar(_), []) => (1, 1),
            (Dtype::Scalar(_), [rows]) => (*rows, 1),
            (Dtype::Scalar(_), [rows, width]) => (*rows, *width),
            (dtype, shape) => {
                let mut sizes = String::new();
                for length in shape {
                    add_after(&mut sizes, ", ", &length.to_string());
                }
                let record = match dtype {
                    Dtype::Record(_) => "record ",
                    Dtype::Scalar(_) => "",
                };
                return Err(ConvertError::Unsupported(format!(
                    "a {}-dimensional {record}array of shape ({sizes}) is not a table; convert it to JSON, which nests it",
                    shape.len(),
                )));
            }
        };
        if width > SHEET_COLUMNS {
            return Err(ConvertError::Unsupported(format!(
                "{width} columns are more than the 16384 a table holds here"
            )));
        }
        Ok(Table {
            array,
            columns,
            rows,
            width,
        })
    }

    fn cell(&self, row: usize, column: usize, text: &mut String) -> Value {
        match &self.array.dtype {
            Dtype::Scalar(scalar) => {
                scalar.read(self.array.element(row * self.width + column), text)
            }
            Dtype::Record(_) => {
                let record = self.array.element(row);
                let column = &self.columns[column];
                let bytes = record.get(column.offset..).unwrap_or_default();
                column.scalar.read(bytes, text)
            }
        }
    }
}

/// The arrays of an `.npz` that are left out because they cannot be what
/// the others become: one of three dimensions among tables, one of Python
/// objects. The first one's reason is the file's, when no array is left.
#[derive(Default)]
struct LeftOut {
    names: String,
    count: usize,
    why: Option<ConvertError>,
}

impl LeftOut {
    /// What was read, or `None` for an array to leave out. An array alone,
    /// or a damaged one, is refused.
    fn take<T>(
        &mut self,
        read: Result<T, ConvertError>,
        arrays: &Arrays<'_>,
        at: usize,
    ) -> Result<Option<T>, ConvertError> {
        let error = match read {
            Ok(read) => return Ok(Some(read)),
            Err(ConvertError::Unsupported(why)) if arrays.chosen.len() > 1 => why,
            Err(error) => return Err(error),
        };
        self.count += 1;
        // As many as a reader would go through.
        if self.count <= 20 {
            let named = format!("'{}' ({error})", arrays.chosen[at].0);
            add_after(&mut self.names, ", ", &named);
        }
        if self.why.is_none() {
            self.why = Some(ConvertError::Unsupported(error));
        }
        Ok(None)
    }

    /// Reports them, or refuses the file when they are all there was.
    fn finish(
        self,
        arrays: &Arrays<'_>,
        name: &'static str,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let Some(why) = self.why else {
            return Ok(());
        };
        if self.count == arrays.chosen.len() {
            return Err(why);
        }
        let more = if self.count > 20 { ", ..." } else { "" };
        let description = format!(
            "{} of {} arrays left out: {}{more}",
            self.count,
            arrays.chosen.len(),
            self.names
        );
        context.loss(name, Location::default(), description);
        Ok(())
    }
}

/// How many arrays the bytes after one hold: `np.save` called again on an
/// open file puts them end to end.
fn count_further(mut rest: &[u8]) -> usize {
    let mut count = 0;
    while rest.starts_with(npy::MAGIC) {
        count += 1;
        let trailing = npy::parse(rest).map_or(0, |array| array.trailing);
        rest = &rest[rest.len() - trailing..];
    }
    count
}

/// Reads the array, and says when bytes were left after it.
#[inline(never)]
fn open_array<'a>(
    bytes: &'a [u8],
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<Array<'a>, ConvertError> {
    let array = npy::parse(bytes)?;
    let further = count_further(&bytes[bytes.len() - array.trailing..]);
    if further > 0 {
        let description = format!("the first array is kept and {further} more are dropped");
        context.loss(name, Location::default(), description);
    } else if array.trailing > 0 {
        let message = format!(
            "{} byte(s) past the array's end were ignored",
            array.trailing
        );
        context.warning(message);
    }
    Ok(array)
}

impl NpyTo {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: Fidelity::Conditional(self.note),
            tier: Tier::Native,
            converter: self,
        }
    }

    fn npz(&self) -> bool {
        self.from.id == "npz"
    }

    fn write_json(
        &self,
        arrays: &Arrays<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut writer = JsonWriter::new(output);
        let several = arrays.chosen.len() > 1;
        if several {
            writer.begin_object()?;
        }
        let mut notes = Notes::default();
        let mut left_out = LeftOut::default();
        for (at, (name, _)) in arrays.chosen.iter().enumerate() {
            let bytes = arrays.contents(at)?;
            let array = open_array(&bytes, self.name, context);
            let Some(array) = left_out.take(array, arrays, at)? else {
                continue;
            };
            if several {
                writer.key(name)?;
            }
            let mut json = Json {
                array: &array,
                next: 0,
                text: String::new(),
                notes: &mut notes,
                writer: &mut writer,
            };
            json.dimension(&array.shape)?;
        }
        if several {
            writer.end_object()?;
        }
        writer.flush()?;
        notes.report(self.name, context);
        left_out.finish(arrays, self.name, context)
    }

    /// Writes an array as a file of rows.
    fn write_rows(
        &self,
        arrays: &Arrays<'_>,
        at: usize,
        table: &Table<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut book = self.open(output, arrays, at, context)?;
        let mut notes = Notes::default();
        let mut exact = 0u64;
        self.write_table(&mut book, table, &mut notes, &mut exact, context)?;
        book.finish(self.name, context)?;
        notes.report(self.name, context);
        Ok(())
    }

    /// Writes the first array that is a table as rows, where the output is
    /// one file, or a step on the way to one.
    fn write_first(
        &self,
        arrays: &Arrays<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut left_out = LeftOut::default();
        for at in 0..arrays.chosen.len() {
            let bytes = arrays.contents(at)?;
            let table = open_array(&bytes, self.name, context).and_then(Table::new);
            let Some(table) = left_out.take(table, arrays, at)? else {
                continue;
            };
            self.write_rows(arrays, at, &table, output, context)?;
            let further = arrays.chosen.len() - at - 1;
            if further > 0 {
                let description = format!(
                    "the array '{}' is kept and {further} more are dropped (choose with --sheet)",
                    arrays.chosen[at].0
                );
                context.loss(self.name, Location::default(), description);
            }
            break;
        }
        left_out.finish(arrays, self.name, context)
    }

    /// Writes the arrays as a workbook's sheets.
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    fn write_tables(
        &self,
        arrays: &Arrays<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut left_out = LeftOut::default();
        let mut sink = Some(output);
        let mut book = None;
        let mut notes = Notes::default();
        let mut exact = 0u64;
        for at in 0..arrays.chosen.len() {
            let bytes = arrays.contents(at)?;
            let table = open_array(&bytes, self.name, context).and_then(Table::new);
            let Some(table) = left_out.take(table, arrays, at)? else {
                continue;
            };
            match sink.take() {
                Some(output) => book = Some(self.open(output, arrays, at, context)?),
                None => {
                    if let Some(book) = &mut book {
                        book.next_sheet(arrays.title(at))?;
                    }
                }
            }
            let Some(book) = &mut book else {
                break;
            };
            self.begin_sheet(book, &arrays.chosen[at].0, &table, context);
            self.write_table(book, &table, &mut notes, &mut exact, context)?;
        }
        if let Some(book) = book {
            book.finish(self.name, context)?;
        }
        if exact > 0 {
            let message = format!(
                "{exact} number(s) a spreadsheet's cannot hold exactly were written as text"
            );
            context.warning(message);
        }
        notes.report(self.name, context);
        left_out.finish(arrays, self.name, context)
    }

    fn write_table(
        &self,
        book: &mut Book<'_>,
        table: &Table<'_>,
        notes: &mut Notes,
        exact: &mut u64,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut texts = vec![String::new(); table.width];
        let mut values = vec![Value::Text; table.width];
        if let Dtype::Record(_) = table.array.dtype {
            for (text, column) in texts.iter_mut().zip(&table.columns) {
                text.push_str(&column.name);
            }
            book.write_row(&texts, &values, exact)?;
        }
        for row in 0..table.rows {
            for (column, text) in texts.iter_mut().enumerate() {
                values[column] = table.cell(row, column, text);
                notes.value(values[column], false);
            }
            book.write_row(&texts, &values, exact)?;
            if row % PROGRESS_INTERVAL == PROGRESS_INTERVAL - 1 {
                context.progress(self.name, row as u64);
            }
        }
        Ok(())
    }

    /// Says what an array's first row is, and reports a sheet that could
    /// not take its array's name.
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    fn begin_sheet(
        &self,
        book: &mut Book<'_>,
        array: &str,
        table: &Table<'_>,
        context: &mut Context<'_>,
    ) {
        let first_row = match table.array.dtype {
            Dtype::Record(_) => FirstRow::Header,
            Dtype::Scalar(_) => FirstRow::Data,
        };
        let sheet = match book {
            Book::Rows(_) => return,
            Book::Xlsx(writer) => {
                writer.set_first_row(first_row);
                writer.sheet_name()
            }
            Book::Ods(writer) => {
                writer.set_first_row(first_row);
                writer.sheet_name()
            }
        };
        if !array.is_empty() && sheet != array {
            let description = format!(
                "array '{array}': its sheet is named '{sheet}', since a sheet cannot have that name"
            );
            context.loss(self.name, Location::default(), description);
        }
    }

    fn open<'w>(
        &self,
        output: &'w mut dyn Write,
        arrays: &Arrays<'_>,
        at: usize,
        context: &Context<'_>,
    ) -> Result<Book<'w>, ConvertError> {
        #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
        {
            let title = arrays.title(at);
            let mut titles = (0..arrays.chosen.len()).map(|at| arrays.title(at));
            let effort = context.options.effort.unwrap_or_default();
            match self.target {
                Target::Xlsx => {
                    let mut writer = XlsxWriter::new(output, title, effort)?;
                    writer.expect_sheets(&mut titles);
                    return Ok(Book::Xlsx(writer));
                }
                Target::Ods => {
                    let mut writer = OdsWriter::new(output, title, effort)?;
                    writer.expect_sheets(&mut titles);
                    return Ok(Book::Ods(writer));
                }
                _ => {}
            }
        }
        #[cfg(all(feature = "trimmed", not(feature = "spreadsheets")))]
        let _ = (arrays, at);
        let delimiter = match self.target {
            Target::Rows(delimiter) => delimiter,
            _ => b',',
        };
        let delimiter = crate::converters::input::written_delimiter(delimiter, context);
        Ok(Book::Rows(CsvWriter::with_delimiter(output, delimiter)))
    }
}

/// Where tables are written.
enum Book<'w> {
    Rows(CsvWriter<&'w mut dyn Write>),
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    Xlsx(XlsxWriter<&'w mut dyn Write>),
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    Ods(OdsWriter<&'w mut dyn Write>),
}

impl Book<'_> {
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    fn next_sheet(&mut self, title: &str) -> Result<(), ConvertError> {
        match self {
            // Each array is a file of its own.
            Book::Rows(_) => {}
            Book::Xlsx(writer) => writer.next_sheet(title)?,
            Book::Ods(writer) => writer.next_sheet(title)?,
        }
        Ok(())
    }

    /// `exact` counts the integers a spreadsheet's number would change.
    fn write_row(
        &mut self,
        texts: &[String],
        values: &[Value],
        exact: &mut u64,
    ) -> Result<(), ConvertError> {
        #[cfg(all(feature = "trimmed", not(feature = "spreadsheets")))]
        let _ = (values, exact);
        match self {
            Book::Rows(writer) => write_row(writer, texts),
            #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
            Book::Xlsx(writer) => Ok(writer.write_cells(&typed(texts, values, exact))?),
            #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
            Book::Ods(writer) => {
                let cells: Vec<(Cell<'_>, Option<&str>, Option<&str>)> =
                    typed(texts, values, exact)
                        .iter()
                        .map(|(cell, format)| (*cell, *format, None))
                        .collect();
                Ok(writer.write_cells(&cells)?)
            }
        }
    }

    fn finish(self, name: &'static str, context: &mut Context<'_>) -> Result<(), ConvertError> {
        #[cfg(all(feature = "trimmed", not(feature = "spreadsheets")))]
        let _ = (name, context);
        match self {
            Book::Rows(mut writer) => writer.flush()?,
            #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
            Book::Xlsx(writer) => {
                let (output, overflows) = writer.finish()?;
                output.flush()?;
                crate::converters::sheets::report(name, overflows, context);
            }
            #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
            Book::Ods(writer) => {
                let (output, overflows) = writer.finish()?;
                output.flush()?;
                crate::converters::sheets::report(name, overflows, context);
            }
        }
        Ok(())
    }
}

/// A row's cells by the values they are, none with a format.
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
#[inline(never)]
fn typed<'a>(
    texts: &'a [String],
    values: &[Value],
    exact: &mut u64,
) -> Vec<(Cell<'a>, Option<&'a str>)> {
    let mut cells = Vec::with_capacity(texts.len());
    for (text, value) in texts.iter().zip(values) {
        let cell = match value {
            Value::Bool(flag) => Cell::Boolean(*flag),
            Value::Number | Value::Rounded => number_cell(text, exact),
            _ => Cell::Text(text),
        };
        cells.push((cell, None));
    }
    cells
}

/// The text as a spreadsheet's number, unless that would change an integer
/// or it is no number a sheet holds (`nan`, a complex one).
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
fn number_cell<'a>(text: &'a str, exact: &mut u64) -> Cell<'a> {
    let Some(number) = text.parse::<f64>().ok().filter(|number| number.is_finite()) else {
        return Cell::Text(text);
    };
    let integer = !text.contains(['.', 'e']);
    // Excel takes a number of fewer bits than a double's for zero.
    if number.is_subnormal() || (integer && number.abs() >= 9_007_199_254_740_992.0) {
        *exact += 1;
        return Cell::Text(text);
    }
    Cell::Number(number)
}

/// One array written as nested JSON, its elements in C order.
struct Json<'a, 'w, 'o> {
    array: &'a Array<'a>,
    next: usize,
    text: String,
    notes: &'w mut Notes,
    writer: &'w mut JsonWriter<&'o mut dyn Write>,
}

impl Json<'_, '_, '_> {
    /// At most 64 levels, the reader's limit on dimensions.
    fn dimension(&mut self, shape: &[usize]) -> Result<(), ConvertError> {
        let Some((length, rest)) = shape.split_first() else {
            let bytes = self.array.element(self.next);
            self.next += 1;
            let array = self.array;
            return self.value(&array.dtype, bytes);
        };
        self.writer.begin_array()?;
        for _ in 0..*length {
            self.dimension(rest)?;
        }
        self.writer.end_array()?;
        Ok(())
    }

    fn value(&mut self, dtype: &Dtype, bytes: &[u8]) -> Result<(), ConvertError> {
        match dtype {
            Dtype::Scalar(scalar) => self.scalar(*scalar, bytes),
            Dtype::Record(fields) => {
                self.writer.begin_object()?;
                for field in fields {
                    self.writer.key(&field.name)?;
                    let mut next = field.offset;
                    self.field(&field.dtype, &field.shape, field.item, bytes, &mut next)?;
                }
                self.writer.end_object()?;
                Ok(())
            }
        }
    }

    fn field(
        &mut self,
        dtype: &Dtype,
        shape: &[usize],
        item: usize,
        bytes: &[u8],
        next: &mut usize,
    ) -> Result<(), ConvertError> {
        let Some((length, rest)) = shape.split_first() else {
            let element = bytes.get(*next..*next + item).unwrap_or_default();
            *next += item;
            return self.value(dtype, element);
        };
        self.writer.begin_array()?;
        for _ in 0..*length {
            self.field(dtype, rest, item, bytes, next)?;
        }
        self.writer.end_array()?;
        Ok(())
    }

    fn scalar(&mut self, scalar: Scalar, bytes: &[u8]) -> Result<(), ConvertError> {
        let value = scalar.read(bytes, &mut self.text);
        self.notes.value(value, true);
        match value {
            Value::Bool(flag) => self.writer.raw(if flag { "true" } else { "false" })?,
            Value::Number => self.writer.raw(&self.text)?,
            Value::Rounded if !matches!(self.text.as_str(), "nan" | "inf" | "-inf") => {
                // A complex one has its parts in one text.
                match self.text.ends_with('j') {
                    true => self.writer.string(&self.text)?,
                    false => self.writer.raw(&self.text)?,
                }
            }
            _ => self.writer.string(&self.text)?,
        }
        Ok(())
    }
}

impl Converter for NpyTo {
    fn options(&self, from: &'static Format, to: &'static Format) -> Vec<Setting> {
        let mut options = from.read_options.to_vec();
        options.extend_from_slice(to.write_options);
        // Sheets are named for the arrays.
        if from.id != "npz" {
            options.retain(|setting| *setting != Setting::Sheet);
        }
        options
    }

    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let bytes = read_binary_document(&mut input)?;
        let arrays = Arrays::open(&bytes, self.npz(), self.name, context)?;
        match self.target {
            Target::Json => self.write_json(&arrays, output, context),
            Target::Rows(_) => self.write_first(&arrays, output, context),
            #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
            Target::Xlsx | Target::Ods => self.write_tables(&arrays, output, context),
        }
    }

    fn splits(&self) -> bool {
        matches!(self.target, Target::Rows(_)) && self.npz()
    }

    fn convert_parts(
        &self,
        mut input: Input<'_>,
        parts: &mut dyn Parts,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        if !self.splits() {
            let output = parts.part("")?;
            return self.convert(input, output, context);
        }
        let bytes = read_binary_document(&mut input)?;
        let arrays = Arrays::open(&bytes, true, self.name, context)?;
        let mut left_out = LeftOut::default();
        for (at, (name, _)) in arrays.chosen.iter().enumerate() {
            let bytes = arrays.contents(at)?;
            let table = open_array(&bytes, self.name, context).and_then(Table::new);
            let Some(table) = left_out.take(table, &arrays, at)? else {
                continue;
            };
            let output = parts.part(name)?;
            self.write_rows(&arrays, at, &table, output, context)?;
        }
        left_out.finish(&arrays, self.name, context)
    }
}

/// A numeric CSV or TSV -> `.npy`.
pub struct TableToNpy {
    name: &'static str,
    from: &'static Format,
    delimiter: u8,
}

pub static CSV_TO_NPY: TableToNpy = TableToNpy {
    name: "csv-to-npy",
    from: &formats::CSV,
    delimiter: b',',
};

pub static TSV_TO_NPY: TableToNpy = TableToNpy {
    name: "tsv-to-npy",
    from: &formats::TSV,
    delimiter: b'\t',
};

const TO_NPY_NOTE: &str = "the table must be numbers and True/False throughout, but for a header row; one column is a 1-D array, more a 2-D one, and a header makes a record array of named fields; int64, uint64, bool, or float64 by column; empty cells become nan";

/// What a column's cells so far can be held as.
#[derive(Clone, Copy)]
struct Holds {
    bools: bool,
    signed: bool,
    unsigned: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Code {
    Bool,
    Int,
    Uint,
    Float,
}

impl Code {
    fn descr(self) -> &'static str {
        match self {
            Code::Bool => "|b1",
            Code::Int => "<i8",
            Code::Uint => "<u8",
            Code::Float => "<f8",
        }
    }
}

impl Holds {
    fn code(self) -> Code {
        match (self.bools, self.signed, self.unsigned) {
            (true, _, _) => Code::Bool,
            (_, true, _) => Code::Int,
            (_, _, true) => Code::Uint,
            _ => Code::Float,
        }
    }

    fn take(&mut self, cell: &str) {
        self.bools &= boolean(cell).is_some();
        self.signed &= cell.parse::<i64>().is_ok();
        self.unsigned &= cell.parse::<u64>().is_ok();
    }
}

#[inline(never)]
fn boolean(cell: &str) -> Option<bool> {
    match cell {
        "True" | "TRUE" | "true" => Some(true),
        "False" | "FALSE" | "false" => Some(false),
        _ => None,
    }
}

/// An empty cell is `nan`; `None` for what is not a number.
#[inline(never)]
fn number(cell: &str) -> Option<f64> {
    if cell.is_empty() {
        return Some(f64::NAN);
    }
    cell.parse().ok()
}

/// Whether writing `cell` as a number of `code` says something else than
/// its text did.
#[inline(never)]
fn changed(cell: &str, code: Code) -> bool {
    let digits = cell.strip_prefix(['+', '-']).unwrap_or(cell);
    let integer = !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit());
    if !integer {
        // `nan` and `inf` are what they say.
        let has_digits = digits.starts_with(|first: char| first == '.' || first.is_ascii_digit());
        let held = || as_double(&canonical(cell));
        return code == Code::Float
            && has_digits
            && matches!(held(), Double::Rounded(_) | Double::Beyond);
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return true;
    }
    if code != Code::Float {
        return false;
    }
    let exact = format!("{:.0}", cell.parse::<f64>().unwrap_or(f64::NAN));
    exact.trim_start_matches('-') != digits
}

impl Converter for TableToNpy {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut rest = None;
        let (delimiter, input) =
            crate::converters::input::delimited_input(input, self.delimiter, context, &mut rest)?;
        let mut input = input;
        let mut reader = CsvReader::with_delimiter(&mut input as &mut dyn std::io::Read, delimiter);
        let mut record = Record::new();
        let mut header: Option<Vec<String>> = None;
        let mut cells = Cells::default();
        let mut columns: Vec<Holds> = Vec::new();
        let mut rows = 0usize;
        let mut held = limits::Budget::default();
        let mut first = true;
        while reader.read_record(&mut record)? {
            if first {
                first = false;
                if record.len() > SHEET_COLUMNS {
                    return Err(ConvertError::Unsupported(
                        "more than 16384 columns".to_string(),
                    ));
                }
                columns = vec![
                    Holds {
                        bools: true,
                        signed: true,
                        unsigned: true,
                    };
                    record.len()
                ];
                let is_header = record.fields().any(|cell| {
                    let cell = trim(cell);
                    number(cell).is_none() && boolean(cell).is_none()
                });
                if is_header {
                    header = Some(record.fields().map(str::to_string).collect());
                    continue;
                }
            }
            if record.len() != columns.len() {
                return Err(ConvertError::Malformed {
                    location: Location {
                        line: record.line(),
                        column: 0,
                    },
                    message: format!(
                        "a row of {} cells in a table of {} columns",
                        record.len(),
                        columns.len()
                    ),
                });
            }
            for (column, cell) in record.fields().enumerate() {
                let cell = trim(cell);
                if number(cell).is_none() && boolean(cell).is_none() {
                    return Err(ConvertError::Unsupported(format!(
                        "line {}, column {}: '{}' is not a number; an array holds numbers only",
                        record.line(),
                        column + 1,
                        cell.chars().take(40).collect::<String>()
                    )));
                }
                columns[column].take(cell);
                held.take(cell.len() as u64 + std::mem::size_of::<usize>() as u64)
                    .map_err(std::io::Error::from)?;
                cells.text.push_str(cell);
                cells.ends.push(cells.text.len());
            }
            rows += 1;
            if rows % PROGRESS_INTERVAL == 0 {
                context.progress(self.name, reader.bytes_consumed());
            }
        }
        self.write(header, &columns, &cells, rows, output, context)
    }
}

/// A table's cells, row by row, in one text.
#[derive(Default)]
struct Cells {
    text: String,
    ends: Vec<usize>,
}

impl Cells {
    fn iter(&self) -> impl Iterator<Item = &str> {
        let mut start = 0;
        self.ends.iter().map(move |end| {
            let cell = &self.text[start..*end];
            start = *end;
            cell
        })
    }
}

impl TableToNpy {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: &formats::NPY,
            fidelity: Fidelity::Conditional(TO_NPY_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }

    #[inline(never)]
    fn write(
        &self,
        header: Option<Vec<String>>,
        columns: &[Holds],
        cells: &Cells,
        rows: usize,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let width = columns.len();
        let mut codes: Vec<Code> = columns.iter().map(|holds| holds.code()).collect();
        if rows == 0 {
            codes.fill(Code::Float);
        }
        // Without names the array has one type.
        if header.is_none() && codes.iter().any(|code| *code != codes[0]) {
            let numeric = codes.iter().all(|code| *code != Code::Bool);
            if !numeric {
                return Err(ConvertError::Unsupported(
                    "True/False and numbers in one array need a header row to name the columns"
                        .to_string(),
                ));
            }
            codes.fill(Code::Float);
        }
        let mut empty = 0u64;
        let mut altered = 0u64;
        for (at, cell) in cells.iter().enumerate() {
            let code = codes[at % width];
            if code != Code::Bool && boolean(cell).is_some() {
                return Err(ConvertError::Unsupported(
                    "a column mixes True/False with numbers".to_string(),
                ));
            }
            empty += u64::from(cell.is_empty());
            altered += u64::from(changed(cell, code));
        }
        let (descr, shape) = match header {
            Some(header) => {
                let (names, renamed) = field_names(header)?;
                if renamed > 0 {
                    let description =
                        format!("{renamed} header cell(s) blank or repeated; names made unique");
                    context.loss(self.name, Location::default(), description);
                }
                let fields: Vec<(String, &str)> = names
                    .into_iter()
                    .zip(&codes)
                    .map(|(name, code)| (name, code.descr()))
                    .collect();
                (writer::descr_of(&fields), vec![rows])
            }
            None => {
                let code = codes.first().copied().unwrap_or(Code::Float);
                let shape = match width {
                    1 => vec![rows],
                    0 => vec![0],
                    width => vec![rows, width],
                };
                (format!("'{}'", code.descr()), shape)
            }
        };
        if descr.len() > NUMPY_HEADER {
            context.warning(
                "the header is longer than the 10000 bytes NumPy reads unless np.load is given a larger max_header_size",
            );
        }
        writer::write_header(output, &descr, &shape)?;
        let mut data = Vec::with_capacity(1 << 16);
        for (at, cell) in cells.iter().enumerate() {
            match codes[at % width] {
                Code::Bool => data.push(u8::from(boolean(cell) == Some(true))),
                Code::Int => data.extend(cell.parse::<i64>().unwrap_or(0).to_le_bytes()),
                Code::Uint => data.extend(cell.parse::<u64>().unwrap_or(0).to_le_bytes()),
                Code::Float => data.extend(number(cell).unwrap_or(f64::NAN).to_le_bytes()),
            }
            if data.len() >= 1 << 16 {
                output.write_all(&data)?;
                data.clear();
            }
        }
        output.write_all(&data)?;
        output.flush()?;
        if empty > 0 {
            let description = format!("{empty} empty cell(s) became nan");
            context.loss(self.name, Location::default(), description);
        }
        if altered > 0 {
            let description = format!(
                "{altered} number(s) changed: leading zeros, or more precision or range than 64 bits hold"
            );
            context.loss(self.name, Location::default(), description);
        }
        Ok(())
    }
}

/// Field names that are all different and none empty, and how many were
/// changed to be.
#[inline(never)]
fn field_names(header: Vec<String>) -> Result<(Vec<String>, usize), ConvertError> {
    let mut names: Vec<String> = Vec::with_capacity(header.len());
    let mut renamed = 0;
    for (index, cell) in header.into_iter().enumerate() {
        if cell.len() > 250 {
            return Err(ConvertError::Unsupported(owned(
                "a column name is longer than 250 bytes",
            )));
        }
        let mut name = cell;
        let mut changed = false;
        if name.is_empty() {
            name = format!("column_{}", index + 1);
            changed = true;
        }
        // The column's number tells it from the one before; the loop goes
        // round again only for a table that has that name too.
        while names.contains(&name) {
            name = format!("{name}_{}", index + 1);
            changed = true;
        }
        renamed += usize::from(changed);
        names.push(name);
    }
    Ok((names, renamed))
}
