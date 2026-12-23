//! The write-ahead log where a conversion is given one file only (the
//! WebAssembly module): there is none, and no code to read one.

use super::SqliteError;

/// Never made.
pub enum Wal {}

/// What was found beside a database.
pub enum LogState {
    Absent,
    Invalid,
    Read(Wal),
}

impl Wal {
    pub fn pages(&self) -> u32 {
        match *self {}
    }

    pub fn read_page(&mut self, _number: u32, _into: &mut [u8]) -> Result<bool, SqliteError> {
        match *self {}
    }

    pub fn unchanged(&mut self) -> bool {
        match *self {}
    }
}
