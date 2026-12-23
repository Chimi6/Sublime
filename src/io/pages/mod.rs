//! Apple Pages documents: a ZIP package of IWA streams (`io::iwa`) whose
//! objects are the Pages, shared text (TSWP), drawing (TSD), and table
//! (TST) archives. This module holds what is specific to Pages: the type
//! registry and, as they are mapped, the readers for its archives.

pub mod document;
pub mod format;
pub mod json;
pub mod lazy;
pub mod package;
pub mod schema;
pub mod types;
pub mod writer;

pub use document::{
    Cells, Models, Outline, Tables, WorkbookReader, WorkbookSheet, WorkbookTable, outline,
    read_document,
};
pub use lazy::Lazy;
pub use package::{Entry, Object, ObjectMessage, Package, PackageError, Scope, Stream};
pub use types::type_name;
pub use writer::{
    CellKind, NumbersRows, NumbersSheet, NumbersTable, reads_as_value, write as write_package,
    write_numbers_to, write_owned_to as write_owned_package_to, write_to as write_package_to,
};

/// Schema of a message type, when the registry and the schema both know it.
pub fn message_schema(message_type: u32) -> Option<crate::io::protobuf::schema::MessageRef> {
    let index = types::schema_index(message_type)?;
    schema::SCHEMA.message_at(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_resolves_to_the_message_its_name_finds() {
        for message_type in 0..20_000u32 {
            let by_name = type_name(message_type).and_then(|name| schema::SCHEMA.message(name));
            assert_eq!(message_schema(message_type), by_name, "type {message_type}");
        }
    }
}
