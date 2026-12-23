//! vCard 2.1, 3.0 and 4.0, read and written by `io::contentline`: cards of
//! properties, their text unescaped, decoded from quoted-printable and
//! their charsets, and written back in their version's way. A property not
//! named here keeps its value as it is written.

use crate::io::contentline::{Dialect, Shape};

pub static VCARD: Dialect = Dialect {
    root: "VCARD",
    cards: true,
    shapes: &[
        ("N", Shape::Lists),
        ("ADR", Shape::Lists),
        ("ORG", Shape::Structured),
        ("GENDER", Shape::Structured),
        ("CLIENTPIDMAP", Shape::Structured),
        ("NICKNAME", Shape::List),
        ("CATEGORIES", Shape::List),
        ("FN", Shape::Text),
        ("NOTE", Shape::Text),
        ("TITLE", Shape::Text),
        ("ROLE", Shape::Text),
        ("EMAIL", Shape::Text),
        ("TEL", Shape::Text),
        ("LABEL", Shape::Text),
        ("PRODID", Shape::Text),
        ("SORT-STRING", Shape::Text),
        ("MAILER", Shape::Text),
        ("NAME", Shape::Text),
        ("PROFILE", Shape::Text),
        ("CLASS", Shape::Text),
        ("KIND", Shape::Text),
        ("XML", Shape::Text),
        ("X-ABLABEL", Shape::Text),
    ],
};
