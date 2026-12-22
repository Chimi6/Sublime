//! Apple property lists, XML and binary (`bplist00`): two readers into the
//! value hub, told apart by content, and a writer for each form.
//!
//! A UID (keyed archives use them) is the table `{"CF$UID": n}`, as
//! `plutil` writes it, and such a table is written back as a UID.

pub mod binary_reader;
pub mod binary_writer;
pub mod xml_reader;
pub mod xml_writer;

use crate::value::{Data, Tree};

pub use binary_writer::write_binary;
pub use xml_writer::write_xml;

/// What every binary property list starts with, whatever its version.
pub const BINARY_MAGIC: &[u8] = b"bplist";
/// 1970-01-01 to 2001-01-01, where plist dates count from.
const EPOCH_2001: i64 = 978_307_200;
const UID_KEY: &str = "CF$UID";

#[derive(Debug)]
pub struct Parsed {
    pub tree: Tree,
    pub root: u32,
    /// What was lost, each said once.
    pub notes: Vec<String>,
}

/// The number of the UID a table stands for.
fn uid(tree: &Tree, node: u32) -> Option<u64> {
    let mut members = tree.children(node);
    let member = members.next()?;
    if members.next().is_some() || tree.key(member) != UID_KEY {
        return None;
    }
    match tree.data(member) {
        Data::Integer(number) => u64::try_from(number).ok(),
        _ => None,
    }
}
