//! INI: a reader into the value hub and a writer from it. The dialect is
//! `DOCS/formats/ini.md`'s.

pub mod reader;
pub mod writer;

pub use reader::{IniError, parse};
pub use writer::write_document;
