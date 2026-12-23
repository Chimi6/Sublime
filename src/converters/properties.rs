//! Contacts and calendars as tables, both ways: what the row converters of
//! vCard (`vcard`) and iCalendar (`ics`) share. Their JSON is the value
//! tree `io::contentline` reads, a pair of the hub (`hub`).

use std::io::Write;

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::converters::input::{delimited_input, written_delimiter};
use crate::converters::{hub, ics, vcard};
use crate::event::Context;
use crate::format::Format;
use crate::io::contentline::{self, Dialect, Property, Writer};
use crate::io::csv::{CsvReader, CsvWriter, Record};
use crate::io::words::{add_after, digits, owned, position, trim};
use crate::value::Tree;
use crate::value::time::{civil_from_days, days_from_civil};

/// The bytes of output gathered before they are written.
const CHUNK: usize = 1 << 16;

pub enum Rows {
    /// Cards or components, written as rows.
    Written,
    /// A table, read into cards or components.
    Read,
}

/// CSV or TSV out of, or into, vCard or iCalendar.
pub struct PropertyRows {
    pub name: &'static str,
    pub from: &'static Format,
    pub to: &'static Format,
    pub rows: Rows,
    pub dialect: &'static Dialect,
    /// `,` or `\t`.
    pub delimiter: u8,
    pub note: &'static str,
}

impl PropertyRows {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: self.to,
            fidelity: Fidelity::Conditional(self.note),
            tier: Tier::Native,
            converter: self,
        }
    }
}

impl Converter for PropertyRows {
    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        if matches!(self.rows, Rows::Read) {
            return self.read(input, output, context);
        }
        let tree = hub::read_content_lines(&mut input, self.dialect, self.name, context)?;
        let delimiter = written_delimiter(self.delimiter, context);
        let mut writer = CsvWriter::with_delimiter(output, delimiter);
        let mut lost = Lost::default();
        match self.dialect.cards {
            true => vcard::write_rows(&tree, &mut writer, &mut lost)?,
            false => ics::write_rows(&tree, &mut writer, &mut lost, context)?,
        }
        writer.flush()?;
        lost.report(self.name, context);
        Ok(())
    }
}

impl PropertyRows {
    #[inline(never)]
    fn read(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut rest = None;
        let (delimiter, mut input) = delimited_input(input, self.delimiter, context, &mut rest)?;
        let mut reader = CsvReader::with_delimiter(&mut input as &mut dyn std::io::Read, delimiter);
        let mut record = Record::new();
        let mut writer = Writer::default();
        if !self.dialect.cards {
            writer.plain("BEGIN:VCALENDAR");
            writer.plain("VERSION:2.0");
            writer.plain("PRODID:-//Sublime//sublime//EN");
        }
        if reader.read_record(&mut record)? {
            let names: Vec<String> = record.fields().map(str::to_string).collect();
            let columns = columns(&names, self.dialect.cards);
            if columns.iter().all(Option::is_none) {
                let known = match self.dialect.cards {
                    true => "contact column (First Name, E-mail 1 - Value, ...)",
                    false => "calendar column (Subject, Start Date, ...)",
                };
                return Err(ConvertError::Unsupported(format!(
                    "the header names no {known}"
                )));
            }
            let mut dropped = vec![false; names.len()];
            let mut beyond = false;
            let mut zoned = false;
            let mut number = 0;
            while reader.read_record(&mut record)? {
                let mut cells: Vec<(u16, &str)> = Vec::new();
                for (at, cell) in record.fields().enumerate() {
                    if trim(cell).is_empty() {
                        continue;
                    }
                    match columns.get(at) {
                        Some(Some(column)) => cells.push((*column, cell)),
                        Some(None) => dropped[at] = true,
                        None => beyond = true,
                    }
                }
                if cells.is_empty() {
                    continue;
                }
                number += 1;
                match self.dialect.cards {
                    true => vcard::write_card(&cells, &mut writer),
                    false => zoned |= ics::write_event(&cells, record.line(), number, &mut writer)?,
                }
                if writer.out.len() >= CHUNK {
                    output.write_all(writer.out.as_bytes())?;
                    writer.out.clear();
                    context.progress(self.name, reader.bytes_consumed());
                }
            }
            if zoned {
                context.warning(
                    "times name their zone by TZID with no VTIMEZONE definition; calendar apps know the IANA names (Europe/Paris)",
                );
            }
            for (name, dropped) in names.iter().zip(dropped) {
                if dropped {
                    writer.notes.push(format!(
                        "the column '{name}' is left out: it is not one this reads, or repeats another"
                    ));
                }
            }
            if beyond {
                writer
                    .notes
                    .push(owned("cells past the header's were dropped"));
            }
        }
        if !self.dialect.cards {
            writer.plain("END:VCALENDAR");
        }
        output.write_all(writer.out.as_bytes())?;
        output.flush()?;
        for note in writer.notes {
            context.loss(self.name, Location::default(), note);
        }
        Ok(())
    }
}

/// The column each header names; none for one that names no column, or
/// one an earlier header does.
fn columns(names: &[String], cards: bool) -> Vec<Option<u16>> {
    // Outlook's `Title` is the honorific, its `Job Title` the title.
    let outlook = names
        .iter()
        .any(|name| position(&["job title"], trim(name)).is_some());
    let mut columns: Vec<Option<u16>> = Vec::with_capacity(names.len());
    // The columns there are, not the headers: a short list.
    let mut taken: Vec<u16> = Vec::new();
    for name in names {
        let column = match cards {
            true => vcard::column_of(trim(name), outlook),
            false => ics::column_of(trim(name)),
        };
        let column = column.filter(|column| !taken.contains(column));
        taken.extend(column);
        columns.push(column);
    }
    columns
}

#[inline(never)]
pub fn write_row(
    writer: &mut CsvWriter<&mut dyn Write>,
    cells: &[String],
) -> Result<(), ConvertError> {
    writer.write_record(cells.iter().map(String::as_str))?;
    Ok(())
}

/// What a calendar or a card says of itself, not of the event or the
/// person: nearly every file has some, and a reader misses none.
const RECORDS: [&str; 9] = [
    "time zone definitions",
    "DTSTAMP",
    "CREATED",
    "LAST-MODIFIED",
    "SEQUENCE",
    "TRANSP",
    "PRODID",
    "REV",
    "UID",
];

/// The most kinds of loss named.
const NAMED: usize = 40;

/// What a file has that a row has no column for, and how often.
#[derive(Default)]
pub struct Lost {
    named: Vec<(String, u32)>,
    more: u32,
}

impl Lost {
    #[inline(never)]
    pub fn note(&mut self, what: &str) {
        if let Some((_, count)) = self.named.iter_mut().find(|(known, _)| known == what) {
            *count += 1;
        } else if self.named.len() < NAMED {
            self.named.push((owned(what), 1));
        } else {
            self.more = self.more.saturating_add(1);
        }
    }

    /// `a further TITLE`, `the LANGUAGE parameter of NOTE`.
    #[inline(never)]
    pub fn note_of(&mut self, what: &str, name: &str) {
        self.note(&format!("{what} {name}"));
    }

    #[inline(never)]
    fn report(self, name: &'static str, context: &mut Context<'_>) {
        if self.named.is_empty() {
            return;
        }
        let mut description = String::new();
        let mut records = String::new();
        for (what, count) in &self.named {
            let of_records = position(&RECORDS, what).is_some();
            let list = match of_records {
                true => &mut records,
                false => &mut description,
            };
            add_after(list, ", ", &format!("{what} ({count})"));
        }
        if self.more > 0 {
            add_after(&mut description, ", ", &format!("and {} more", self.more));
        }
        if !description.is_empty() {
            let description = format!("no column for: {description}");
            context.loss(name, Location::default(), description);
        }
        if !records.is_empty() {
            context.warning(format!("the file's own records are left out: {records}"));
        }
    }
}

/// The parameters of a property by name, their values joined by commas.
#[inline(never)]
pub fn params(tree: &Tree, property: &Property<'_>) -> Vec<(String, String)> {
    let mut params = Vec::new();
    if let Some(table) = property.params {
        for param in tree.children(table) {
            let values = contentline::joined(tree, param, &[","]);
            params.push((owned(tree.key(param)), values));
        }
    }
    params
}

/// The parameter `name`, empty when there is none.
#[inline(never)]
pub fn param<'a>(params: &'a [(String, String)], name: &str) -> &'a str {
    params
        .iter()
        .find(|(known, _)| known == name)
        .map_or("", |(_, value)| value)
}

/// The days since 1970 of a date that there is.
#[inline(never)]
pub fn date(year: u32, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || year > 9999 {
        return None;
    }
    let days = days_from_civil(i64::from(year), month, day);
    (civil_from_days(days) == (i64::from(year), month, day)).then_some(days)
}

/// `2024-01-31`, `2024/1/31`, or month first, `1/31/2024`.
pub fn row_date(cell: &str) -> Option<i64> {
    let mut parts = [0; 3];
    let mut count = 0;
    let mut year_first = false;
    let mut year_last = false;
    for part in trim(cell).split(['-', '/']) {
        *parts.get_mut(count)? = digits(part)?;
        year_first |= count == 0 && part.len() == 4;
        year_last = part.len() == 4;
        count += 1;
    }
    let [first, second, third] = parts;
    match (count, year_first, year_last) {
        (3, true, _) => date(first, second, third),
        (3, _, true) => date(third, first, second),
        _ => None,
    }
}
