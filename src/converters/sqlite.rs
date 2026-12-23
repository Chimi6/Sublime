//! SQLite databases -> rows: a database is tables as a workbook is sheets,
//! read without an SQL engine (`io::sqlite`) and streamed a row at a time.
//! Each table is one part: its own file for formats that hold one table
//! (CSV, TSV, JSON Lines), a sheet of a workbook, a member of a JSON
//! object, a table of a document. `--sheet` picks one by name or number.
//!
//! Values keep their types where the target has them. Nothing is guessed:
//! text that looks like a date or a number stays text, and a number that
//! may stand for a date stays a number.

use std::fmt::Write as _;
use std::io::Write;

use crate::converter::{
    ConvertError, Converter, Entry, Fidelity, Input, Location, Parts, RewindableRead, Tier,
};
use crate::event::Context;
use crate::format::{Format, formats};
use crate::io::csv::CsvWriter;
use crate::io::json::{JsonWriter, PreparedKey};
use crate::io::sqlite::{
    Database, LogState, NAMES_SHOWN, Row, SqliteError, Table, TableInfo, Value,
};
use crate::value::push_float;

const PROGRESS_INTERVAL: u64 = 4096;
/// Delimited text gathered before it is handed to the output.
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Copy)]
enum Target {
    /// Delimited rows, by their column delimiter.
    Rows(u8),
    /// JSON Lines.
    Lines,
    Json,
    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    Markdown,
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    Xlsx,
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    Ods,
    #[cfg(any(feature = "iwork", not(feature = "trimmed")))]
    Numbers,
}

pub struct SqliteTo {
    name: &'static str,
    to: &'static Format,
    target: Target,
    note: &'static str,
}

const ROWS_NOTE: &str = "each table its own file (or the one --sheet picks), the column names as its first row; numbers in full, NULL as an empty cell, binary as base64 text; column types, keys, indexes, triggers, views, and virtual tables are dropped";

pub static SQLITE_TO_CSV: SqliteTo = SqliteTo {
    name: "sqlite-to-csv",
    to: &formats::CSV,
    target: Target::Rows(b','),
    note: ROWS_NOTE,
};

pub static SQLITE_TO_TSV: SqliteTo = SqliteTo {
    name: "sqlite-to-tsv",
    to: &formats::TSV,
    target: Target::Rows(b'\t'),
    note: ROWS_NOTE,
};

pub static SQLITE_TO_JSONL: SqliteTo = SqliteTo {
    name: "sqlite-to-jsonl",
    to: &formats::JSONL,
    target: Target::Lines,
    note: "each table its own file (or the one --sheet picks), a row an object keyed by its columns; integers, reals, text, and null as such, binary as base64 text, infinities as text; column types, keys, indexes, triggers, views, and virtual tables are dropped",
};

pub static SQLITE_TO_JSON: SqliteTo = SqliteTo {
    name: "sqlite-to-json",
    to: &formats::JSON,
    target: Target::Json,
    note: "one table as an array of objects keyed by its columns, several as an object of such arrays keyed by table name (or the one --sheet picks); integers, reals, text, and null as such, binary as base64 text, infinities as text; column types, keys, indexes, triggers, views, and virtual tables are dropped",
};

#[cfg(any(feature = "documents", not(feature = "trimmed")))]
pub static SQLITE_TO_MARKDOWN: SqliteTo = SqliteTo {
    name: "sqlite-to-markdown",
    to: &formats::MARKDOWN,
    target: Target::Markdown,
    note: "each table under a heading of its name (one table, the table alone), the column names as its header; NULL as an empty cell, binary as base64 text, line breaks inside cells as spaces; column types, keys, indexes, triggers, views, and virtual tables are dropped",
};

#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
pub static SQLITE_TO_XLSX: SqliteTo = SqliteTo {
    name: "sqlite-to-xlsx",
    to: &formats::XLSX,
    target: Target::Xlsx,
    note: WORKBOOK_NOTE,
};

#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
pub static SQLITE_TO_ODS: SqliteTo = SqliteTo {
    name: "sqlite-to-ods",
    to: &formats::ODS,
    target: Target::Ods,
    note: WORKBOOK_NOTE,
};

#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
const WORKBOOK_NOTE: &str = crate::converters::sheets::sheet_note!(
    "each table a worksheet (or the one --sheet picks), the column names as its first row; numbers as numbers, integers of more than fifteen digits as text, text as text whatever it looks like, NULL as an empty cell, binary as base64 text; column types, keys, indexes, triggers, views, and virtual tables are dropped"
);

#[cfg(any(feature = "iwork", not(feature = "trimmed")))]
pub static SQLITE_TO_NUMBERS: SqliteTo = SqliteTo {
    name: "sqlite-to-numbers",
    to: &formats::NUMBERS,
    target: Target::Numbers,
    note: crate::converters::sheets::numbers_note!(
        "each table a sheet of one table (or the one --sheet picks), the column names as its header; numbers as numbers, integers of more than fifteen digits as text, text as text whatever it looks like, NULL as an empty cell, binary as base64 text; column types, keys, indexes, triggers, views, and virtual tables are dropped"
    ),
};

impl From<SqliteError> for ConvertError {
    fn from(error: SqliteError) -> Self {
        match error {
            SqliteError::Io(error) => ConvertError::Io(error),
            SqliteError::NoSuchTable { .. } | SqliteError::Unsupported(_) => {
                ConvertError::Unsupported(error.to_string())
            }
            other => ConvertError::Malformed {
                location: Location::default(),
                message: other.to_string(),
            },
        }
    }
}

impl Converter for SqliteTo {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut source = input.into_rewindable()?;
        let mut database = open(&mut source, context)?;
        let tables = self.pick(&database, context)?;
        self.write(&mut database, &tables, output, context)?;
        output.flush()?;
        warn_if_changed(&mut database, context);
        Ok(())
    }

    fn splits(&self) -> bool {
        matches!(self.target, Target::Rows(_) | Target::Lines)
    }

    fn convert_parts(
        &self,
        input: Input<'_>,
        parts: &mut dyn Parts,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        if !self.splits() {
            let output = parts.part("")?;
            return self.convert(input, output, context);
        }
        let mut source = input.into_rewindable()?;
        let mut database = open(&mut source, context)?;
        for info in self.pick(&database, context)? {
            let output = parts.part(&info.name)?;
            self.write_table(&mut database, &info, output, context)?;
            output.flush()?;
        }
        warn_if_changed(&mut database, context);
        Ok(())
    }
}

/// Opens the database, with the write-ahead log beside it when the input
/// is a file that has one.
fn open<'a>(
    source: &'a mut dyn RewindableRead,
    context: &mut Context<'_>,
) -> Result<Database<'a>, ConvertError> {
    if source.length() == Some(0) {
        return Err(ConvertError::Unsupported(
            "the database is empty: it has no tables".to_string(),
        ));
    }
    #[cfg(not(target_arch = "wasm32"))]
    let beside = context
        .options
        .file
        .as_deref()
        // A link's log lies beside the database it leads to.
        .map(|path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()));
    #[cfg(target_arch = "wasm32")]
    let beside: Option<std::path::PathBuf> = None;
    #[cfg(not(target_arch = "wasm32"))]
    let mut log = |page_size: usize| {
        let Some(path) = &beside else {
            return Ok(LogState::Absent);
        };
        match std::fs::File::open(with_suffix(path, "-wal")) {
            Ok(file) => crate::io::sqlite::Wal::open(Box::new(file), page_size),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(LogState::Absent),
            Err(error) => Err(SqliteError::Unsupported(format!(
                "the write-ahead log beside the database cannot be opened ({error}); it may hold the newest rows"
            ))),
        }
    };
    #[cfg(target_arch = "wasm32")]
    let mut log = |_: usize| Ok(LogState::Absent);
    let database = Database::open(source, &mut log)?;
    if database.invalid_log {
        context.warning(
            "the '-wal' file beside the database is not a log of its and was not read, as SQLite would not read it",
        );
    }
    if database.log_mode && beside.is_none() {
        context.warning(
            "the database is in write-ahead log mode: its newest rows may be in the '-wal' file beside it, which was not given. Convert it from its folder on the command line, or run 'PRAGMA wal_checkpoint' on it first",
        );
    }
    #[cfg(not(target_arch = "wasm32"))]
    if beside.is_some_and(|path| has_hot_journal(&path)) {
        context.warning(
            "a '-journal' file lies beside the database: a transaction is open or was cut short, and some rows may be half changed. Open the database with SQLite once to roll it back",
        );
    }
    Ok(database)
}

#[cfg(not(target_arch = "wasm32"))]
fn with_suffix(path: &std::path::Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Whether a rollback journal with something to roll back lies beside the
/// database. One left over from a finished transaction is empty, or its
/// first bytes are zeroed.
#[cfg(not(target_arch = "wasm32"))]
fn has_hot_journal(path: &std::path::Path) -> bool {
    use std::io::Read;
    const JOURNAL: [u8; 8] = [0xD9, 0xD5, 0x05, 0xF9, 0x20, 0xA1, 0x63, 0xD7];
    let mut head = [0u8; 8];
    std::fs::File::open(with_suffix(path, "-journal"))
        .and_then(|mut file| file.read_exact(&mut head))
        .is_ok()
        && head == JOURNAL
}

fn warn_if_changed(database: &mut Database<'_>, context: &mut Context<'_>) {
    if !database.unchanged() {
        context.warning(
            "the database was written to while it was read: the rows may be of two moments; convert it again while nothing uses it",
        );
    }
}

/// Names in a message: the first of them, and how many more.
fn listed<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    let mut more = 0;
    for (index, name) in names.enumerate() {
        if index >= NAMES_SHOWN {
            more += 1;
            continue;
        }
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(name);
    }
    if more > 0 {
        let _ = write!(out, " and {more} more");
    }
    out
}

/// What a column's cells lost, each kind reported once a table.
#[derive(Clone, Copy, PartialEq)]
enum Loss {
    Null = 1,
    Binary = 2,
    Damaged = 4,
    Large = 8,
    Infinite = 16,
    Unknown = 32,
    /// No loss, but what makes one of `Null`: with no empty text in its
    /// column, an empty cell can only be a NULL.
    EmptyText = 64,
}

const LOSSES: [(Loss, &str); 6] = [
    (
        Loss::Null,
        "NULL and empty text are both written as an empty cell",
    ),
    (Loss::Binary, "binary data written as base64 text"),
    (
        Loss::Damaged,
        "text with bytes that are none in the database's encoding, replaced by U+FFFD",
    ),
    (
        Loss::Large,
        "numbers written as text that a spreadsheet would round (integers of more than 15 digits) or take for zero",
    ),
    (Loss::Infinite, "infinity written as text"),
    (
        Loss::Unknown,
        "rows older than the column lack it, and its default is an expression, which is not worked out",
    ),
];

/// Per column, the losses seen.
struct Lost(Vec<u8>);

impl Lost {
    fn note(&mut self, column: usize, loss: Loss) {
        if let Some(seen) = self.0.get_mut(column) {
            *seen |= loss as u8;
        }
    }

    /// Notes what any text form of a value loses.
    fn note_value(&mut self, column: usize, value: &Value<'_>) {
        match value {
            Value::Blob(_) => self.note(column, Loss::Binary),
            Value::DamagedText(_) => self.note(column, Loss::Damaged),
            Value::Unknown => self.note(column, Loss::Unknown),
            Value::Text(text) if text.is_empty() => self.note(column, Loss::EmptyText),
            _ => {}
        }
    }
}

fn infinite(number: f64) -> &'static str {
    if number > 0.0 { "inf" } else { "-inf" }
}

/// A row as text, every cell in one buffer.
#[derive(Default)]
struct TextRow {
    text: String,
    ends: Vec<usize>,
}

impl TextRow {
    fn fill(&mut self, row: &Row<'_>, lost: &mut Lost) {
        self.text.clear();
        self.ends.clear();
        for (column, value) in row.values().enumerate() {
            lost.note_value(column, &value);
            match value {
                Value::Null => lost.note(column, Loss::Null),
                Value::Unknown => {}
                Value::Integer(number) => {
                    let _ = write!(self.text, "{number}");
                }
                Value::Real(number) if number.is_infinite() => {
                    self.text.push_str(infinite(number));
                }
                Value::Real(number) => push_float(&mut self.text, number),
                Value::Text(text) => self.text.push_str(&text),
                Value::DamagedText(text) => self.text.push_str(&text),
                Value::Blob(bytes) => crate::io::base64::encode(bytes, &mut self.text),
            }
            self.ends.push(self.text.len());
        }
    }

    fn cells(&self) -> impl Iterator<Item = &str> {
        let mut start = 0;
        self.ends.iter().map(move |&end| {
            let cell = &self.text[start..end];
            start = end;
            cell
        })
    }
}

/// Writes a row as a JSON object.
fn write_object(
    writer: &mut JsonWriter<&mut dyn Write>,
    keys: &[PreparedKey],
    row: &Row<'_>,
    lost: &mut Lost,
    scratch: &mut String,
) -> std::io::Result<()> {
    writer.begin_object()?;
    for (column, (key, value)) in keys.iter().zip(row.values()).enumerate() {
        writer.prepared_key(key)?;
        lost.note_value(column, &value);
        match value {
            Value::Null | Value::Unknown => writer.null()?,
            Value::Integer(number) => {
                scratch.clear();
                let _ = write!(scratch, "{number}");
                writer.raw(scratch)?;
            }
            Value::Real(number) if number.is_infinite() => {
                lost.note(column, Loss::Infinite);
                writer.string(infinite(number))?;
            }
            Value::Real(number) => {
                scratch.clear();
                push_float(scratch, number);
                writer.raw(scratch)?;
            }
            Value::Text(text) => writer.string(&text)?,
            Value::DamagedText(text) => writer.string(&text)?,
            Value::Blob(bytes) => writer.base64_string(bytes)?,
        }
    }
    writer.end_object()
}

impl SqliteTo {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: &formats::SQLITE,
            to: self.to,
            fidelity: Fidelity::Conditional(self.note),
            tier: Tier::Native,
            converter: self,
        }
    }

    fn lose(&self, context: &mut Context<'_>, message: String) {
        context.loss(self.name, Location::default(), message);
    }

    /// The tables to write: the one `--sheet` picks (a table's name, in
    /// any case as in SQL, or its number from 1), or every one but
    /// SQLite's own. What the database has besides is reported.
    fn pick(
        &self,
        database: &Database<'_>,
        context: &mut Context<'_>,
    ) -> Result<Vec<TableInfo>, ConvertError> {
        let visible = || database.tables.iter().filter(|table| !table.internal);
        if let Some(wanted) = context.options.sheet.as_deref() {
            let same = |name: &str| name.eq_ignore_ascii_case(wanted);
            let exact = database.tables.iter().find(|table| table.name == wanted);
            let named = exact.or_else(|| database.tables.iter().find(|table| same(&table.name)));
            if let Some(table) = named {
                return Ok(vec![table.clone()]);
            }
            let unread = &database.unread;
            for (names, what) in [
                (&unread.views, "a view"),
                (&unread.virtual_tables, "a virtual table"),
            ] {
                if names.iter().any(|name| same(name)) {
                    return Err(ConvertError::Unsupported(format!(
                        "'{wanted}' is {what}: only SQLite can work out its rows"
                    )));
                }
            }
            let numbered = wanted
                .parse::<usize>()
                .ok()
                .and_then(|number| number.checked_sub(1))
                .and_then(|index| visible().nth(index));
            return match numbered {
                Some(table) => Ok(vec![table.clone()]),
                None => Err(SqliteError::NoSuchTable {
                    wanted: wanted.to_string(),
                    available: visible().map(|table| table.name.clone()).collect(),
                }
                .into()),
            };
        }
        let unread = &database.unread;
        // Views and triggers are SQL about the rows, all of which are kept.
        for (names, what, holds_rows) in [
            (&unread.views, "view(s) hold no rows of their own", false),
            (
                &unread.virtual_tables,
                "virtual table(s) keep their rows in a module's own form",
                true,
            ),
            (&unread.triggers, "trigger(s) are SQL", false),
        ] {
            if names.is_empty() {
                continue;
            }
            let list = listed(names.iter().map(String::as_str));
            let message = format!("{} {what}, left out: {list}", names.len());
            match holds_rows {
                true => self.lose(context, message),
                false => context.warning(message),
            }
        }
        let mut picked = Vec::new();
        for info in visible() {
            // Read again when its turn comes: many wide tables' columns
            // are not held together.
            match database.table(info) {
                Ok(_) => picked.push(info.clone()),
                Err(error) => {
                    self.lose(context, format!("table '{}' left out: {error}", info.name))
                }
            }
        }
        if picked.is_empty() {
            return Err(ConvertError::Unsupported(
                "the database has no table to convert".to_string(),
            ));
        }
        Ok(picked)
    }

    /// Reads a table's rows into `each`, then reports what they lost.
    fn read(
        &self,
        database: &mut Database<'_>,
        info: &TableInfo,
        table: &Table,
        context: &mut Context<'_>,
        each: &mut dyn FnMut(&Row<'_>, &mut Lost) -> Result<(), ConvertError>,
    ) -> Result<u64, ConvertError> {
        let name = &info.name;
        let mut lost = Lost(vec![0; table.width()]);
        let mut count = 0u64;
        let longer = database
            .read(table, &mut |row, bytes_read| -> Result<(), ConvertError> {
                each(row, &mut lost)?;
                count += 1;
                if count % PROGRESS_INTERVAL == 0 {
                    context.progress(self.name, bytes_read);
                }
                Ok(())
            })
            .map_err(|error| match error {
                ConvertError::Malformed { location, message } => ConvertError::Malformed {
                    location,
                    message: format!("table '{name}': {message}"),
                },
                other => other,
            })?;
        for (loss, what) in LOSSES {
            let needed = match loss {
                Loss::Null => Loss::Null as u8 | Loss::EmptyText as u8,
                _ => loss as u8,
            };
            let has = |seen: &u8| seen & needed == needed;
            if !lost.0.iter().any(has) {
                continue;
            }
            let columns = table
                .names()
                .zip(&lost.0)
                .filter(|(_, seen)| has(seen))
                .map(|(column, _)| column);
            let message = format!("table '{name}': {what} ({})", listed(columns));
            // An integer as text is whole, digit for digit.
            match loss {
                Loss::Large => context.warning(message),
                _ => self.lose(context, message),
            }
        }
        if !table.computed.is_empty() {
            let columns = listed(table.computed.iter().map(String::as_str));
            self.lose(
                context,
                format!(
                    "table '{name}': virtual generated columns are not stored and not worked out, left out ({columns})"
                ),
            );
        }
        if longer > 0 {
            self.lose(
                context,
                format!(
                    "table '{name}': {longer} row(s) hold more values than the table has columns; the rest dropped"
                ),
            );
        }
        Ok(count)
    }

    /// Writes one table as the whole of `output`: delimited rows, or JSON
    /// Lines.
    fn write_table(
        &self,
        database: &mut Database<'_>,
        info: &TableInfo,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let table = database.table(info)?;
        let Target::Rows(delimiter) = self.target else {
            let mut writer = JsonWriter::new(output);
            self.write_objects(database, info, &mut writer, true, context)?;
            writer.flush()?;
            return Ok(());
        };
        let delimiter = crate::converters::input::written_delimiter(delimiter, context);
        let mut writer = CsvWriter::with_delimiter(Vec::with_capacity(CHUNK), delimiter);
        writer.write_record(table.names())?;
        let mut cells = TextRow::default();
        self.read(database, info, &table, context, &mut |row, lost| {
            cells.fill(row, lost);
            writer.write_record(cells.cells())?;
            if writer.sink_mut().len() >= CHUNK {
                output.write_all(writer.sink_mut())?;
                writer.sink_mut().clear();
            }
            Ok(())
        })?;
        output.write_all(writer.sink_mut())?;
        Ok(())
    }

    /// Writes a table's rows as objects: one a line, or as an array.
    fn write_objects(
        &self,
        database: &mut Database<'_>,
        info: &TableInfo,
        writer: &mut JsonWriter<&mut dyn Write>,
        lines: bool,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let table = database.table(info)?;
        let keys: Vec<PreparedKey> = table
            .names()
            .map(JsonWriter::<&mut dyn Write>::prepare_key)
            .collect();
        let mut scratch = String::new();
        if !lines {
            writer.begin_array()?;
        }
        self.read(database, info, &table, context, &mut |row, lost| {
            write_object(writer, &keys, row, lost, &mut scratch)?;
            if lines {
                writer.raw("\n")?;
            }
            Ok(())
        })?;
        if !lines {
            writer.end_array()?;
        }
        Ok(())
    }

    /// Writes the tables as one output.
    fn write(
        &self,
        database: &mut Database<'_>,
        tables: &[TableInfo],
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        match self.target {
            Target::Rows(_) | Target::Lines => {
                let Some((first, rest)) = tables.split_first() else {
                    return Ok(());
                };
                if !rest.is_empty() {
                    self.lose(
                        context,
                        format!(
                            "a {} file holds one table: wrote '{}' and left out {} more ({}); pick one with --sheet",
                            self.to.display_name,
                            first.name,
                            rest.len(),
                            listed(rest.iter().map(|table| table.name.as_str()))
                        ),
                    );
                }
                self.write_table(database, first, output, context)
            }
            Target::Json => {
                let mut writer = JsonWriter::new(output);
                if let [only] = tables {
                    self.write_objects(database, only, &mut writer, false, context)?;
                } else {
                    writer.begin_object()?;
                    for info in tables {
                        writer.key(&info.name)?;
                        self.write_objects(database, info, &mut writer, false, context)?;
                    }
                    writer.end_object()?;
                }
                writer.flush()?;
                Ok(())
            }
            #[cfg(any(feature = "documents", not(feature = "trimmed")))]
            Target::Markdown => self.write_markdown(database, tables, output, context),
            #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
            Target::Xlsx => self.write_xlsx(database, tables, output, context),
            #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
            Target::Ods => self.write_ods(database, tables, output, context),
            #[cfg(any(feature = "iwork", not(feature = "trimmed")))]
            Target::Numbers => self.write_numbers(database, tables, output, context),
        }
    }

    #[cfg(any(feature = "documents", not(feature = "trimmed")))]
    fn write_markdown(
        &self,
        database: &mut Database<'_>,
        tables: &[TableInfo],
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        use crate::io::csv::table::{RowsAsTable, TableNotes};
        use crate::io::markdown::MarkdownWriter;
        for (position, info) in tables.iter().enumerate() {
            if position > 0 {
                output.write_all(b"\n")?;
            }
            if tables.len() > 1 {
                crate::converters::rows_document::write_heading(&info.name, output)?;
            }
            let table = database.table(info)?;
            let mut writer = MarkdownWriter::streaming(&mut *output);
            let mut notes = TableNotes::default();
            let mut rows = RowsAsTable::open(table.width(), &mut writer);
            rows.row(table.names(), &mut notes);
            let mut cells = TextRow::default();
            self.read(database, info, &table, context, &mut |row, lost| {
                cells.fill(row, lost);
                rows.row(cells.cells(), &mut notes);
                Ok(())
            })?;
            rows.close();
            writer.finish()?;
            if notes.folded_cells > 0 {
                self.lose(
                    context,
                    format!(
                        "table '{}': {} cell(s) held line breaks, folded to spaces",
                        info.name, notes.folded_cells
                    ),
                );
            }
        }
        Ok(())
    }

    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    fn write_xlsx(
        &self,
        database: &mut Database<'_>,
        tables: &[TableInfo],
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        use crate::io::xlsx::{XlsxCell, XlsxWriter};
        let effort = context.options.effort.unwrap_or_default();
        let first = tables.first().map_or("", |table| table.name.as_str());
        let mut writer = XlsxWriter::new(output, first, effort)?;
        writer.set_first_row(crate::io::sheets::FirstRow::Header);
        writer.expect_sheets(&mut tables.iter().map(|table| table.name.as_str()));
        for (index, info) in tables.iter().enumerate() {
            if index > 0 {
                writer.next_sheet(&info.name)?;
            }
            self.renamed(info, writer.sheet_name(), context);
            let table = database.table(info)?;
            let header: Vec<(XlsxCell<'_>, Option<&str>)> = table
                .names()
                .map(|name| (XlsxCell::Text(name), None))
                .collect();
            writer.write_cells(&header)?;
            let mut long = 0u64;
            self.read(database, info, &table, context, &mut |row, lost| {
                let held: Vec<Held<'_>> = held_cells(row, lost);
                let cells: Vec<(XlsxCell<'_>, Option<&str>)> =
                    held.iter().map(|cell| (cell.cell(), None)).collect();
                long += cells
                    .iter()
                    .filter(|(cell, _)| matches!(cell, XlsxCell::Text(text) if is_long(text)))
                    .count() as u64;
                writer.write_cells(&cells)?;
                Ok(())
            })?;
            if long > 0 {
                context.warning(format!(
                    "table '{}': {long} cell(s) are longer than the {LONGEST_CELL} characters Excel opens",
                    info.name
                ));
            }
        }
        let (_, overflows) = writer.finish()?;
        crate::converters::sheets::report(self.name, overflows, context);
        Ok(())
    }

    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    fn write_ods(
        &self,
        database: &mut Database<'_>,
        tables: &[TableInfo],
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        use crate::io::ods::OdsWriter;
        use crate::io::xlsx::XlsxCell;
        let effort = context.options.effort.unwrap_or_default();
        let first = tables.first().map_or("", |table| table.name.as_str());
        let mut writer = OdsWriter::new(output, first, effort)?;
        writer.set_first_row(crate::io::sheets::FirstRow::Header);
        writer.expect_sheets(&mut tables.iter().map(|table| table.name.as_str()));
        for (index, info) in tables.iter().enumerate() {
            if index > 0 {
                writer.next_sheet(&info.name)?;
            }
            self.renamed(info, writer.sheet_name(), context);
            let table = database.table(info)?;
            let header: Vec<(XlsxCell<'_>, Option<&str>, Option<&str>)> = table
                .names()
                .map(|name| (XlsxCell::Text(name), None, None))
                .collect();
            writer.write_cells(&header)?;
            self.read(database, info, &table, context, &mut |row, lost| {
                let held: Vec<Held<'_>> = held_cells(row, lost);
                let cells: Vec<(XlsxCell<'_>, Option<&str>, Option<&str>)> =
                    held.iter().map(|cell| (cell.cell(), None, None)).collect();
                writer.write_cells(&cells)?;
                Ok(())
            })?;
        }
        let (_, overflows) = writer.finish()?;
        crate::converters::sheets::report(self.name, overflows, context);
        Ok(())
    }

    /// Reports a sheet that could not take its table's name.
    #[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
    fn renamed(&self, info: &TableInfo, sheet: &str, context: &mut Context<'_>) {
        if sheet != info.name {
            self.lose(
                context,
                format!(
                    "table '{}': its sheet is named '{sheet}', since a sheet cannot have that name",
                    info.name
                ),
            );
        }
    }

    /// Numbers' writer takes every table whole, so what they hold is
    /// counted against the budget.
    #[cfg(any(feature = "iwork", not(feature = "trimmed")))]
    fn write_numbers(
        &self,
        database: &mut Database<'_>,
        tables: &[TableInfo],
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        use crate::io::pages::{CellKind, NumbersSheet, NumbersTable, write_numbers_to};
        /// What a cell takes beside its text.
        const CELL: u64 = 8;
        /// A sheet takes the writer some 180 KB, and time by their number.
        const MOST_SHEETS: usize = 2_000;
        if tables.len() > MOST_SHEETS {
            return Err(ConvertError::Unsupported(format!(
                "{} tables are more than the {MOST_SHEETS} sheets written into a Numbers document; pick one with --sheet",
                tables.len()
            )));
        }
        let mut budget = crate::limits::Budget::default();
        let mut sheets = Vec::new();
        for info in tables {
            let table = database.table(info)?;
            let mut written = NumbersTable {
                name: "Table 1".to_string(),
                first_row: crate::io::sheets::FirstRow::Header,
                ..NumbersTable::default()
            };
            let mut cells: Vec<String> = table.names().map(str::to_string).collect();
            for (column, name) in cells.iter().enumerate() {
                if crate::io::pages::reads_as_value(name) {
                    written.kinds.insert((0, column), CellKind::Text);
                }
            }
            written.rows.push_row(cells.iter().map(String::as_str));
            self.read(database, info, &table, context, &mut |row, lost| {
                let index = written.rows.len();
                for (column, (value, cell)) in row.values().zip(&mut cells).enumerate() {
                    cell.clear();
                    if matches!(value, Value::Null) {
                        lost.note(column, Loss::Null);
                    }
                    match held(value, column, lost) {
                        Held::Empty => {}
                        Held::Number(number) => {
                            let magnitude = number.abs();
                            let _ = if magnitude == 0.0 || (1e-6..1e15).contains(&magnitude) {
                                write!(cell, "{number}")
                            } else {
                                write!(cell, "{number:e}")
                            };
                            if !crate::io::pages::reads_as_value(cell) {
                                written.kinds.insert((index, column), CellKind::Number);
                            }
                        }
                        Held::Text(text) => {
                            cell.push_str(&text);
                            if crate::io::pages::reads_as_value(cell) {
                                written.kinds.insert((index, column), CellKind::Text);
                            }
                        }
                    }
                    budget
                        .take(CELL + cell.len() as u64)
                        .map_err(std::io::Error::from)?;
                }
                written.rows.push_row(cells.iter().map(String::as_str));
                Ok(())
            })?;
            sheets.push(NumbersSheet {
                name: info.name.clone(),
                tables: vec![written],
            });
        }
        let overflows = write_numbers_to(sheets, output)
            .map_err(crate::converters::pages_to_json::package_error)?;
        crate::converters::sheets::report(self.name, overflows, context);
        Ok(())
    }
}

/// The most characters a cell of Excel's holds.
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
const LONGEST_CELL: usize = 32_767;

#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
fn is_long(text: &str) -> bool {
    text.len() > LONGEST_CELL && text.encode_utf16().count() > LONGEST_CELL
}

/// A value as a spreadsheet's cell holds it.
#[cfg(any(feature = "spreadsheets", feature = "iwork", not(feature = "trimmed")))]
enum Held<'a> {
    Empty,
    Number(f64),
    Text(std::borrow::Cow<'a, str>),
}

#[cfg(any(feature = "spreadsheets", feature = "iwork", not(feature = "trimmed")))]
fn held<'a>(value: Value<'a>, column: usize, lost: &mut Lost) -> Held<'a> {
    /// Past this a spreadsheet's numbers, shown in 15 digits, round.
    const LARGE: u64 = 1_000_000_000_000_000;
    lost.note_value(column, &value);
    match value {
        Value::Null | Value::Unknown => Held::Empty,
        Value::Integer(number) if number.unsigned_abs() >= LARGE => {
            lost.note(column, Loss::Large);
            Held::Text(number.to_string().into())
        }
        Value::Integer(number) => Held::Number(number as f64),
        Value::Real(number) if number.is_infinite() => {
            lost.note(column, Loss::Infinite);
            Held::Text(infinite(number).into())
        }
        // Excel takes a number of fewer bits than a double's for zero.
        Value::Real(number) if number.is_subnormal() => {
            lost.note(column, Loss::Large);
            let mut text = String::new();
            push_float(&mut text, number);
            Held::Text(text.into())
        }
        Value::Real(number) => Held::Number(number),
        Value::Text(text) => Held::Text(text),
        Value::DamagedText(text) => Held::Text(text.into()),
        Value::Blob(bytes) => {
            let mut text = String::new();
            crate::io::base64::encode(bytes, &mut text);
            Held::Text(text.into())
        }
    }
}

#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
fn held_cells<'r>(row: &'r Row<'_>, lost: &mut Lost) -> Vec<Held<'r>> {
    row.values()
        .enumerate()
        .map(|(column, value)| held(value, column, lost))
        .collect()
}

#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
impl Held<'_> {
    fn cell(&self) -> crate::io::xlsx::XlsxCell<'_> {
        use crate::io::xlsx::XlsxCell;
        match self {
            Held::Empty => XlsxCell::Empty,
            Held::Number(number) => XlsxCell::Number(*number),
            Held::Text(text) => XlsxCell::Text(text),
        }
    }
}
