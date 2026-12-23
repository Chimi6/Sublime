//! SQLite 3 database files, read directly: no SQL engine, no locks,
//! nothing written. A database is pages of one size (`pager`, which also
//! overlays the pages of a write-ahead log, `wal`); tables are b-trees of
//! pages holding one record a row (`btree`, `record`); and page 1 is the
//! root of the table that lists the others, each with the SQL that made it
//! (`schema` reads the columns out of that). `Database` puts them together.
//! The format: <https://www.sqlite.org/fileformat2.html>.

mod btree;
mod pager;
mod reader;
mod record;
mod schema;
#[cfg(not(target_arch = "wasm32"))]
mod wal;
#[cfg(target_arch = "wasm32")]
#[path = "wal_absent.rs"]
mod wal;

use std::fmt;
use std::io;

pub use reader::{Database, Row, Table, TableInfo, Unread};
pub use record::Value;
pub use wal::{LogState, Wal};

/// The first bytes of every database.
pub const MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// Why a database, or one of its tables, was not read.
#[derive(Debug)]
pub enum SqliteError {
    Io(io::Error),
    /// The file is something else, or encrypted.
    NotADatabase,
    /// A page that breaks the format, by number (0 for none in particular).
    Malformed {
        page: u32,
        message: &'static str,
    },
    /// A table's definition that cannot be followed.
    Definition(&'static str),
    NoSuchTable {
        wanted: String,
        available: Vec<String>,
    },
    Unsupported(String),
}

impl SqliteError {
    pub(crate) fn malformed(page: u32, message: &'static str) -> SqliteError {
        SqliteError::Malformed { page, message }
    }
}

impl From<io::Error> for SqliteError {
    fn from(error: io::Error) -> SqliteError {
        SqliteError::Io(error)
    }
}

impl fmt::Display for SqliteError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SqliteError::Io(error) => write!(formatter, "{error}"),
            SqliteError::NotADatabase => {
                formatter.write_str("not a SQLite 3 database, or an encrypted one")
            }
            SqliteError::Malformed { page: 0, message } => {
                write!(formatter, "the database is damaged: {message}")
            }
            SqliteError::Malformed { page, message } => {
                write!(formatter, "the database is damaged: page {page} {message}")
            }
            SqliteError::Definition(message) => {
                write!(formatter, "its definition cannot be read: {message}")
            }
            SqliteError::NoSuchTable { wanted, available } => {
                write!(formatter, "no table '{wanted}' (the tables are: ")?;
                for (index, name) in available.iter().take(NAMES_SHOWN).enumerate() {
                    if index > 0 {
                        formatter.write_str(", ")?;
                    }
                    formatter.write_str(name)?;
                }
                if available.len() > NAMES_SHOWN {
                    write!(formatter, " and {} more", available.len() - NAMES_SHOWN)?;
                }
                formatter.write_str(")")
            }
            SqliteError::Unsupported(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for SqliteError {}

/// The most names one message lists.
pub const NAMES_SHOWN: usize = 50;
