//! A database's tables, by the list page 1 is the root of, and their rows,
//! one at a time.

use super::btree::Walk;
use super::pager::{Encoding, Pager, page_size};
use super::record::{Field, Value, fields};
use super::schema::{Affinity, Column, DefaultValue, Place, definition, is_virtual};
use super::{LogState, SqliteError};
use crate::converter::RewindableRead;
use crate::limits::{Budget, SQLITE_SCHEMA};

/// A table as the schema lists it, its definition not yet read.
#[derive(Debug, Clone)]
pub struct TableInfo {
    pub name: String,
    /// SQLite's own bookkeeping (`sqlite_sequence`, `sqlite_stat1`).
    pub internal: bool,
    root: u32,
    sql: String,
}

/// What a schema lists that holds no rows of its own, by name.
#[derive(Debug, Clone, Default)]
pub struct Unread {
    pub views: Vec<String>,
    pub virtual_tables: Vec<String>,
    pub triggers: Vec<String>,
}

/// A table ready to be read.
#[derive(Debug, Clone)]
pub struct Table {
    columns: Vec<Column>,
    /// The columns no row stores, worked out by SQLite when read.
    pub computed: Vec<String>,
    root: u32,
    without_rowid: bool,
    stored: usize,
}

impl Table {
    /// The names of the columns a row has, in order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.columns.iter().map(|column| column.name.as_str())
    }

    pub fn width(&self) -> usize {
        self.columns.len()
    }
}

/// A row: its values are read out of it as they are asked for.
pub struct Row<'r> {
    columns: &'r [Column],
    fields: &'r [Field],
    payload: &'r [u8],
    rowid: i64,
    encoding: Encoding,
}

impl Row<'_> {
    /// The value of column `index` (of `Table::names`).
    pub fn value(&self, index: usize) -> Value<'_> {
        let Some(column) = self.columns.get(index) else {
            return Value::Null;
        };
        let field = match column.place {
            Place::Rowid => return Value::Integer(self.rowid),
            Place::Computed => return Value::Unknown,
            Place::Field(field) => field,
        };
        let Some(field) = self.fields.get(field) else {
            return column.default.value();
        };
        match field.value(self.payload, self.encoding) {
            // A whole number in a REAL column is stored as an integer.
            Value::Integer(number) if column.affinity == Affinity::Real => {
                Value::Real(number as f64)
            }
            value => value,
        }
    }

    pub fn values(&self) -> impl Iterator<Item = Value<'_>> {
        (0..self.columns.len()).map(|index| self.value(index))
    }
}

pub struct Database<'a> {
    pager: Pager<'a>,
    pub tables: Vec<TableInfo>,
    pub unread: Unread,
    /// Whether the file beside the database is no log of its.
    pub invalid_log: bool,
    /// Whether newer rows may lie in a log, by the header, and whether one
    /// was read.
    pub log_mode: bool,
    /// What may still be made up for rows older than their columns.
    filler: Budget,
}

impl<'a> Database<'a> {
    /// Opens a database and reads its schema. `log` is given the page size
    /// and says what write-ahead log there is.
    pub fn open(
        source: &'a mut dyn RewindableRead,
        log: &mut dyn FnMut(usize) -> Result<LogState, SqliteError>,
    ) -> Result<Database<'a>, SqliteError> {
        let length = match source.length() {
            Some(length) => length,
            None => {
                source.rewind()?;
                std::io::copy(source, &mut std::io::sink())?
            }
        };
        let mut head = [0u8; 100];
        source.rewind()?;
        match source.read_exact(&mut head) {
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Err(SqliteError::NotADatabase);
            }
            other => other?,
        }
        let mut invalid_log = false;
        let wal = match log(page_size(&head)?)? {
            LogState::Read(wal) => Some(wal),
            LogState::Invalid => {
                invalid_log = true;
                None
            }
            LogState::Absent => None,
        };
        let pager = Pager::new(source, length, head, wal)?;
        let mut database = Database {
            log_mode: pager.log_mode(),
            pager,
            tables: Vec::new(),
            unread: Unread::default(),
            invalid_log,
            filler: Budget::default(),
        };
        database.read_schema()?;
        Ok(database)
    }

    fn read_schema(&mut self) -> Result<(), SqliteError> {
        let encoding = self.pager.encoding();
        let mut budget = Budget::new(SQLITE_SCHEMA);
        let mut walk = Walk::new(&mut self.pager, 1, false)?;
        let mut found = Vec::new();
        while let Some(cell) = walk.next(&mut self.pager)? {
            fields(cell.payload, &mut found, cell.page)?;
            budget
                .take(cell.payload.len() as u64)
                .map_err(|_| SqliteError::malformed(0, "its schema is too large to hold"))?;
            let text = |index: usize| match found
                .get(index)
                .map(|field: &Field| field.value(cell.payload, encoding))
            {
                Some(Value::Text(text)) => text.into_owned(),
                Some(Value::DamagedText(text)) => text,
                _ => String::new(),
            };
            let name = text(1);
            let root = match found
                .get(3)
                .map(|field| field.value(cell.payload, encoding))
            {
                Some(Value::Integer(root)) => u32::try_from(root).unwrap_or(0),
                _ => 0,
            };
            match text(0).as_str() {
                "table" => {
                    let sql = text(4);
                    if is_virtual(&sql) {
                        self.unread.virtual_tables.push(name);
                    } else {
                        self.tables.push(TableInfo {
                            internal: name
                                .get(..7)
                                .is_some_and(|start| start.eq_ignore_ascii_case("sqlite_")),
                            name,
                            root,
                            sql,
                        });
                    }
                }
                "view" => self.unread.views.push(name),
                "trigger" => self.unread.triggers.push(name),
                _ => {}
            }
        }
        Ok(())
    }

    /// Reads a table's definition.
    pub fn table(&self, info: &TableInfo) -> Result<Table, SqliteError> {
        let definition = definition(&info.sql)?;
        let mut computed = Vec::new();
        let mut columns = Vec::with_capacity(definition.columns.len());
        for column in definition.columns {
            if column.place == Place::Computed {
                computed.push(column.name);
            } else {
                columns.push(column);
            }
        }
        if columns.is_empty() {
            return Err(SqliteError::Definition("it lists no columns"));
        }
        Ok(Table {
            columns,
            computed,
            root: info.root,
            without_rowid: definition.without_rowid,
            stored: definition.stored,
        })
    }

    /// Hands every row of `table` to `each`, in the order of its key.
    /// Returns how many rows held more values than the table has columns.
    pub fn read<E: From<SqliteError>>(
        &mut self,
        table: &Table,
        each: &mut dyn FnMut(&Row<'_>, u64) -> Result<(), E>,
    ) -> Result<u64, E> {
        let encoding = self.pager.encoding();
        let mut walk = Walk::new(&mut self.pager, table.root, table.without_rowid)?;
        let mut found = Vec::new();
        let mut longer = 0;
        while let Some(cell) = walk.next(&mut self.pager)? {
            fields(cell.payload, &mut found, cell.page)?;
            if found.len() > table.stored {
                longer += 1;
            } else if found.len() < table.stored {
                self.filler
                    .take(made_up(&table.columns, found.len()))
                    .map_err(|_| {
                        SqliteError::Unsupported(
                            "the defaults of columns its rows lack come to more than 2 GiB"
                                .to_string(),
                        )
                    })?;
            }
            let row = Row {
                columns: &table.columns,
                fields: &found,
                payload: cell.payload,
                rowid: cell.rowid,
                encoding,
            };
            each(&row, self.pager.bytes_read())?;
        }
        Ok(longer)
    }

    /// Whether the database still is what it was when it was opened, as
    /// far as its header says.
    pub fn unchanged(&mut self) -> bool {
        self.pager.unchanged()
    }
}

/// The bytes the defaults of the columns a row of `held` values lacks come
/// to: a few bytes of file can ask for a long default many times over.
fn made_up(columns: &[Column], held: usize) -> u64 {
    columns
        .iter()
        .filter(|column| matches!(column.place, Place::Field(field) if field >= held))
        .map(|column| match &column.default {
            DefaultValue::Text(text) => 1 + text.len() as u64,
            DefaultValue::Blob(bytes) => 1 + bytes.len() as u64,
            _ => 1,
        })
        .sum()
}
