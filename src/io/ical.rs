//! iCalendar (RFC 5545), read and written by `io::contentline`: components
//! and their properties, text unescaped, everything else (dates, durations,
//! recurrence rules) as written and never expanded.

use crate::io::contentline::{Dialect, Shape};

pub static ICALENDAR: Dialect = Dialect {
    root: "VCALENDAR",
    cards: false,
    shapes: &[
        ("CATEGORIES", Shape::List),
        ("RESOURCES", Shape::List),
        ("SUMMARY", Shape::Text),
        ("DESCRIPTION", Shape::Text),
        ("LOCATION", Shape::Text),
        ("COMMENT", Shape::Text),
        ("CONTACT", Shape::Text),
        ("UID", Shape::Text),
        ("TZNAME", Shape::Text),
        ("TZID", Shape::Text),
        ("PRODID", Shape::Text),
        ("RELATED-TO", Shape::Text),
        ("NAME", Shape::Text),
    ],
};
