//! vCard 2.1, 3.0 and 4.0: contacts read as cards of properties, their
//! text unescaped, decoded from quoted-printable and their charsets, and
//! written back in their version's way. A property this does not know keeps
//! its value as it is written.

mod reader;
mod writer;

pub use reader::{Parsed, VcardError, parse};
pub use writer::write;

use crate::io::contentline::Params;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// A text value unescaped; anything else (a URI, a date, base64) as
    /// written.
    Text(String),
    /// `;` components (`N`, `ADR`, `ORG`), each its `,` values.
    Structured(Vec<Vec<String>>),
    /// `,` values (`NICKNAME`, `CATEGORIES`).
    List(Vec<String>),
    /// A card inside a card (2.1's `AGENT`).
    Card(Box<Card>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    /// `item1` of `item1.TEL`; empty without one.
    pub group: String,
    /// In capitals.
    pub name: String,
    pub params: Params,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Card {
    /// `2.1`, `3.0`, `4.0`; empty when the card does not say.
    pub version: String,
    pub properties: Vec<Property>,
}

/// How a property's value is put together.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Structured,
    List,
    Text,
    /// Kept as written.
    Raw,
}

pub fn shape(name: &str, params: &Params) -> Shape {
    let encoded = crate::io::contentline::param(params, "ENCODING").is_some_and(is_base64);
    let uri = crate::io::contentline::param(params, "VALUE")
        .is_some_and(|value| value.eq_ignore_ascii_case("uri"));
    if encoded || uri {
        return Shape::Raw;
    }
    match name {
        "N" | "ADR" | "ORG" | "GENDER" | "CLIENTPIDMAP" => Shape::Structured,
        "NICKNAME" | "CATEGORIES" => Shape::List,
        "FN" | "NOTE" | "TITLE" | "ROLE" | "EMAIL" | "TEL" | "LABEL" | "PRODID" | "SORT-STRING"
        | "MAILER" | "NAME" | "PROFILE" | "CLASS" | "KIND" | "XML" => Shape::Text,
        _ => Shape::Raw,
    }
}

pub fn is_base64(encoding: &str) -> bool {
    encoding.eq_ignore_ascii_case("b") || encoding.eq_ignore_ascii_case("base64")
}
