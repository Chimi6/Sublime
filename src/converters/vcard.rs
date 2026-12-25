//! vCard to and from CSV or TSV: a row a contact, under the headers of
//! Google Contacts' own import template. Tables under Outlook's headers
//! and Google's older ones are read too.

use std::io::Write;

use crate::converter::ConvertError;
use crate::converters::properties::{Lost, PropertyRows, Rows, param, params, row_date, write_row};
use crate::format::formats;
use crate::io::contentline::{Property, Writer, joined, property, push_escaped, scalar};
use crate::io::csv::CsvWriter;
use crate::io::vcard::VCARD;
use crate::io::words::{
    add, add_after, cut, digits, lookup, owned, pieces, position, position_first, put, same, trim,
};
use crate::value::Tree;
use crate::value::time::civil_from_days;

const WRITTEN_NOTE: &str = "a row a contact, under Google Contacts' import headers: names, organization, emails, phones, addresses, websites, birthday, one other date, notes, and labels; photos, other properties, and other parameters are dropped";
const READ_NOTE: &str = "a card (3.0) a row, from the columns vcf-to-csv writes, Google Contacts' or Outlook's; other columns are dropped";

const WRITTEN: PropertyRows = PropertyRows {
    name: "vcf-to-csv",
    from: &formats::VCF,
    to: &formats::CSV,
    rows: Rows::Written,
    dialect: &VCARD,
    delimiter: b',',
    note: WRITTEN_NOTE,
};

const READ: PropertyRows = PropertyRows {
    name: "csv-to-vcf",
    from: &formats::CSV,
    to: &formats::VCF,
    rows: Rows::Read,
    dialect: &VCARD,
    delimiter: b',',
    note: READ_NOTE,
};

pub static VCF_TO_CSV: PropertyRows = WRITTEN;

pub static VCF_TO_TSV: PropertyRows = PropertyRows {
    name: "vcf-to-tsv",
    to: &formats::TSV,
    delimiter: b'\t',
    ..WRITTEN
};

pub static CSV_TO_VCF: PropertyRows = READ;

pub static TSV_TO_VCF: PropertyRows = PropertyRows {
    name: "tsv-to-vcf",
    from: &formats::TSV,
    delimiter: b'\t',
    ..READ
};

/// The single columns, in order; the numbered groups follow. All but the
/// first and `Role` are Google Contacts'.
const SINGLE: [&str; 16] = [
    "Full Name",
    "Name Prefix",
    "First Name",
    "Middle Name",
    "Last Name",
    "Name Suffix",
    "Nickname",
    "Organization Name",
    "Organization Title",
    "Organization Department",
    "Role",
    "Birthday",
    "Event 1 - Label",
    "Event 1 - Value",
    "Notes",
    "Labels",
];
const FULL_NAME: usize = 0;
const FIRST_NAME: usize = 2;
const NICKNAME: usize = 6;
const ORGANIZATION: usize = 7;
const TITLE: usize = 8;
const DEPARTMENT: usize = 9;
const ROLE: usize = 10;
const BIRTHDAY: usize = 11;
const EVENT_LABEL: usize = 12;
const EVENT: usize = 13;
const NOTES: usize = 14;
const LABELS: usize = 15;

/// The columns of `N`'s components: family, given, middle, prefix, suffix.
const NAME_PARTS: [usize; 5] = [4, 2, 3, 1, 5];

/// The names other tables give the single columns: Outlook's, Google's
/// older ones, and plain words.
const ALIASES: [(&str, u8); 25] = [
    ("name", FULL_NAME as u8),
    ("display name", FULL_NAME as u8),
    ("prefix", 1),
    ("given name", FIRST_NAME as u8),
    ("additional name", 3),
    ("family name", 4),
    ("suffix", 5),
    ("company", ORGANIZATION as u8),
    ("organization", ORGANIZATION as u8),
    ("organization 1 - name", ORGANIZATION as u8),
    ("job title", TITLE as u8),
    ("title", TITLE as u8),
    ("organization 1 - title", TITLE as u8),
    ("department", DEPARTMENT as u8),
    ("organization 1 - department", DEPARTMENT as u8),
    ("anniversary", EVENT as u8),
    ("event 1 - type", EVENT_LABEL as u8),
    ("note", NOTES as u8),
    ("categories", LABELS as u8),
    ("group membership", LABELS as u8),
    ("surname", 4),
    ("forename", FIRST_NAME as u8),
    ("birth date", BIRTHDAY as u8),
    ("organisation", ORGANIZATION as u8),
    ("nick name", NICKNAME as u8),
];

/// The properties that have single columns of their own.
const PROPERTIES: [(&str, u8); 12] = [
    ("FN", FULL_NAME as u8),
    ("N", FIRST_NAME as u8),
    ("NICKNAME", NICKNAME as u8),
    ("ORG", ORGANIZATION as u8),
    ("TITLE", TITLE as u8),
    ("ROLE", ROLE as u8),
    ("BDAY", BIRTHDAY as u8),
    ("ANNIVERSARY", EVENT as u8),
    ("X-ANNIVERSARY", EVENT as u8),
    ("X-ABDATE", EVENT as u8),
    ("NOTE", NOTES as u8),
    ("CATEGORIES", LABELS as u8),
];

/// The numbered groups: `Phone 1 - Label`, `Phone 1 - Value`.
const KIND_NAMES: [(&str, &str); 4] = [
    ("EMAIL", "E-mail"),
    ("TEL", "Phone"),
    ("ADR", "Address"),
    ("URL", "Website"),
];
const PHONES: usize = 1;
const ADDRESSES: usize = 2;

/// The most numbered columns of one kind.
const NUMBERED: usize = 32;

/// An address's parts, as `ADR` orders them.
const ADDRESS: [&str; 7] = [
    "PO Box",
    "Extended Address",
    "Street",
    "City",
    "Region",
    "Postal Code",
    "Country",
];

/// Google's labels and the types they are.
const TYPES: [(&str, &str); 8] = [
    ("Home", "HOME"),
    ("Work", "WORK"),
    ("Mobile", "CELL"),
    ("Home Fax", "HOME,FAX"),
    ("Work Fax", "WORK,FAX"),
    ("Main", "MAIN"),
    ("Pager", "PAGER"),
    ("Other", "OTHER"),
];

/// Outlook's columns for phones and addresses, and the types they are.
const OUTLOOK_PHONES: [(&str, &str); 14] = [
    ("Business Phone", "WORK"),
    ("Business Phone 2", "WORK"),
    ("Home Phone", "HOME"),
    ("Home Phone 2", "HOME"),
    ("Mobile Phone", "CELL"),
    ("Business Fax", "WORK,FAX"),
    ("Home Fax", "HOME,FAX"),
    ("Other Fax", "FAX"),
    ("Company Main Phone", "WORK,MAIN"),
    ("Primary Phone", "PREF"),
    ("Other Phone", "OTHER"),
    ("Car Phone", "CAR"),
    ("Pager", "PAGER"),
    ("ISDN", "ISDN"),
];
const OUTLOOK_PLACES: [(&str, &str); 3] = [
    ("Business ", "WORK"),
    ("Home ", "HOME"),
    ("Other ", "OTHER"),
];
const OUTLOOK_PARTS: [&str; 7] = [
    "Address PO Box",
    "Street 2",
    "Street",
    "City",
    "State",
    "Postal Code",
    "Country/Region",
];

/// What joins labels in one cell, and values under one label.
const JOINER: &str = " ::: ";

/// The label the `X-ABLabel` of the same group gives (Apple's).
#[inline(never)]
fn group_label<'a>(tree: &'a Tree, properties: u32, group: &str) -> Option<&'a str> {
    if group.is_empty() {
        return None;
    }
    for node in tree.children(properties) {
        let Some(property) = property(tree, node) else {
            continue;
        };
        if property.name == "X-ABLABEL" && same(property.group, group) {
            let label = scalar(tree, property.value);
            let built_in = label
                .strip_prefix("_$!<")
                .and_then(|rest| rest.strip_suffix(">!$_"));
            return Some(built_in.unwrap_or(label));
        }
    }
    None
}

/// A date as the tables write it: `1996-04-15`, `--04-15`. What is not a
/// whole date stays as it is.
fn dashed(value: &str) -> String {
    let day = match cut(value, "T") {
        // Midnight is how some writers say a date.
        Some((day, time)) if time.bytes().all(|byte| matches!(byte, b'0' | b':' | b'Z')) => day,
        _ => value,
    };
    if day.is_ascii() && day.len() == 8 && digits(day).is_some() {
        return format!("{}-{}-{}", &day[..4], &day[4..6], &day[6..]);
    }
    match day.strip_prefix("--") {
        Some(rest) if rest.len() == 4 && digits(rest).is_some() => {
            format!("--{}-{}", &rest[..2], &rest[2..])
        }
        _ => owned(day),
    }
}

/// Reports the parameters a row cannot say; `TYPE` and `PREF` are a
/// label's, `VALUE` is only how the value is spelled.
#[inline(never)]
fn lose_params(params: &[(String, String)], name: &str, typed: bool, lost: &mut Lost) {
    for (param, _) in params {
        let said = param == "VALUE" || (typed && matches!(param.as_str(), "TYPE" | "PREF"));
        if !said {
            lost.note(&format!("the {param} parameter of {name}"));
        }
    }
}

/// The rows of a file's cards.
struct Contacts<'t, 'l> {
    tree: &'t Tree,
    lost: &'l mut Lost,
    /// The numbered groups each kind has columns for.
    counts: [usize; 4],
    /// The row of the card being written.
    cells: Vec<String>,
}

/// The columns of a kind's group: its label and its parts.
fn width(kind: usize) -> usize {
    if kind == ADDRESSES {
        1 + ADDRESS.len()
    } else {
        2
    }
}

/// Whether the types or the `PREF` parameter say to use this one first.
fn is_preferred(params: &[(String, String)]) -> bool {
    !param(params, "PREF").is_empty()
        || position(&pieces(param(params, "TYPE"), ","), "pref").is_some()
}

impl Contacts<'_, '_> {
    /// The group kinds' columns are numbered as they come, but that the
    /// preferred ones are first: apps take the first as the main one.
    fn card(&mut self, properties: u32) {
        let mut taken = [0usize; 4];
        self.cells.clear();
        let groups: usize = (0..4).map(|kind| self.counts[kind] * width(kind)).sum();
        self.cells.resize(SINGLE.len() + groups, String::new());
        for preferred in [true, false] {
            for node in self.tree.children(properties) {
                let Some(property) = property(self.tree, node) else {
                    continue;
                };
                let params = params(self.tree, &property);
                let kind = position_first(&KIND_NAMES, property.name);
                if preferred != (kind.is_some() && is_preferred(&params)) {
                    continue;
                }
                let Some(kind) = kind else {
                    self.single(properties, &property, &params);
                    continue;
                };
                if self.group(properties, &property, kind, taken[kind], &params) {
                    taken[kind] += 1;
                }
                lose_params(&params, property.name, true, self.lost);
            }
        }
        let name = NAME_PARTS.iter().all(|part| self.cells[*part].is_empty());
        // The values of the emails and phones, which stand in for the full
        // name of a card without one (`write_card`).
        let reached = (self.counts[0] + self.counts[PHONES]) * 2;
        let mut values = self.cells[SINGLE.len()..][..reached]
            .iter()
            .skip(1)
            .step_by(2);
        let stands_in = values.any(|value| *value == self.cells[FULL_NAME]);
        if name && !stands_in && self.cells[FULL_NAME] != self.cells[ORGANIZATION] {
            // Google Contacts takes a name from its parts only.
            self.cells[FIRST_NAME] = owned(&self.cells[FULL_NAME]);
        }
    }

    fn single(&mut self, properties: u32, property: &Property<'_>, params: &[(String, String)]) {
        let name = property.name;
        // The label of its group's other property.
        if name == "X-ABLABEL" && !property.group.is_empty() {
            return;
        }
        if self.tree.data(property.value).is_table() {
            return self.lost.note("a card inside the card");
        }
        let column = lookup(&PROPERTIES, name).map(usize::from);
        let joiner = if column == Some(LABELS) { JOINER } else { ";" };
        let mut value = joined(self.tree, property.value, &[joiner, ","]);
        if pieces(&value, ";").iter().all(|part| part.is_empty()) {
            return;
        }
        let Some(column) = column else {
            return self.lost.note(name);
        };
        lose_params(params, name, false, self.lost);
        if matches!(column, NICKNAME | LABELS) {
            return add_after(&mut self.cells[column], joiner, &value);
        }
        let named = NAME_PARTS.iter().any(|part| !self.cells[*part].is_empty());
        if !self.cells[column].is_empty() || (column == FIRST_NAME && named) {
            return self.lost.note_of("a further", name);
        }
        if column == EVENT {
            let label = group_label(self.tree, properties, property.group);
            self.cells[EVENT_LABEL] = owned(label.unwrap_or("Anniversary"));
        }
        if column == BIRTHDAY || column == EVENT {
            value = dashed(&value);
        }
        if column != FIRST_NAME && column != ORGANIZATION {
            self.cells[column] = value;
            return;
        }
        for (index, part) in self.tree.children(property.value).enumerate() {
            let part = joined(self.tree, part, &[","]);
            let column = match (column, NAME_PARTS.get(index)) {
                (FIRST_NAME, Some(column)) => *column,
                (ORGANIZATION, _) if index == 0 => ORGANIZATION,
                (ORGANIZATION, _) => DEPARTMENT,
                _ if part.is_empty() => continue,
                _ => {
                    self.lost.note("name parts past the fifth");
                    continue;
                }
            };
            if !part.is_empty() {
                add_after(&mut self.cells[column], "; ", &part);
            }
        }
    }

    /// Writes an email, phone, address or website to the columns of the
    /// group `number` counts; whether it says anything.
    fn group(
        &mut self,
        properties: u32,
        property: &Property<'_>,
        kind: usize,
        number: usize,
        params: &[(String, String)],
    ) -> bool {
        let value = joined(self.tree, property.value, &["", ""]);
        if value.is_empty() {
            return false;
        }
        if number >= self.counts[kind] {
            self.lost.note_of("more than 32 of", property.name);
            return false;
        }
        let mut at = SINGLE.len() + number * width(kind);
        for (before, count) in self.counts.iter().enumerate().take(kind) {
            at += count * width(before);
        }
        self.cells[at] = match group_label(self.tree, properties, property.group) {
            Some(label) => owned(label),
            None => label_of(param(params, "TYPE")),
        };
        if kind != ADDRESSES {
            let bare = ["mailto:", "tel:"]
                .iter()
                .find_map(|scheme| value.strip_prefix(*scheme));
            // Google writes a URL as `http\://`.
            self.cells[at + 1] = pieces(bare.unwrap_or(&value), "\\:").join(":");
            return true;
        }
        for (index, part) in self.tree.children(property.value).enumerate() {
            let part = joined(self.tree, part, &[","]);
            if index < ADDRESS.len() {
                self.cells[at + 1 + index] = part;
            } else if !part.is_empty() {
                self.lost.note("address parts past the seventh");
            }
        }
        true
    }
}

/// The label of a property's types: Google's word where it has one. The
/// types every email and phone is by default say nothing.
#[inline(never)]
fn label_of(types: &str) -> String {
    let mut kept = String::new();
    for kind in pieces(types, ",") {
        if position(&["internet", "voice", "pref", ""], kind).is_some() {
            continue;
        }
        add_after(&mut kept, ",", kind);
    }
    let swapped = cut(&kept, ",")
        .map(|(first, second)| format!("{second},{first}"))
        .unwrap_or_default();
    TYPES
        .iter()
        .find(|(_, types)| same(types, &kept) || same(types, &swapped))
        .map_or(kept, |(label, _)| owned(label))
}

pub fn write_rows(
    tree: &Tree,
    writer: &mut CsvWriter<&mut dyn Write>,
    lost: &mut Lost,
) -> Result<(), ConvertError> {
    let mut contacts = Contacts {
        tree,
        lost,
        // There is always a column for an email, a phone and an address.
        counts: [1, 1, 1, 0],
        cells: Vec::new(),
    };
    for card in tree.children(tree.root) {
        let mut held = [0usize; 4];
        let properties = tree.find_member(card, "properties");
        for node in properties.into_iter().flat_map(|node| tree.children(node)) {
            let name = property(tree, node).map_or("", |property| property.name);
            if let Some(kind) = position_first(&KIND_NAMES, name) {
                held[kind] += 1;
                contacts.counts[kind] = contacts.counts[kind].max(held[kind].min(NUMBERED));
            }
        }
    }
    let mut header: Vec<String> = SINGLE.iter().map(|name| owned(name)).collect();
    for (kind, (_, title)) in KIND_NAMES.iter().enumerate() {
        let parts: &[&str] = match kind {
            ADDRESSES => &ADDRESS,
            _ => &["Value"],
        };
        for number in 1..=contacts.counts[kind] {
            header.push(format!("{title} {number} - Label"));
            for part in parts {
                header.push(format!("{title} {number} - {part}"));
            }
        }
    }
    write_row(writer, &header)?;
    for card in tree.children(tree.root) {
        if let Some(properties) = tree.find_member(card, "properties") {
            contacts.card(properties);
            write_row(writer, &contacts.cells)?;
        }
    }
    Ok(())
}

/// A group's column: which group it is of, and the part of it, `LABEL` for
/// its label. Numbered groups are slots 1 to 32, Outlook's named ones the
/// slots from `NAMED`.
const GROUPED: u16 = 0x8000;
const LABEL: usize = 7;
const NAMED: usize = 64;

fn group_column(kind: usize, slot: usize, part: usize) -> Option<u16> {
    Some(GROUPED | (kind << 12 | slot << 4 | part) as u16)
}

#[inline(never)]
fn strip<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    same(head, prefix).then(|| &text[prefix.len()..])
}

/// The column a header names, in any case. `outlook`: the table is
/// Outlook's, whose `Title` is the honorific.
pub fn column_of(header: &str, outlook: bool) -> Option<u16> {
    if let Some(at) = position(&SINGLE, header) {
        return Some(at as u16);
    }
    if let Some(column) = lookup(&ALIASES, header) {
        let honorific = outlook && header.len() == 5;
        return Some(if honorific { 1 } else { column.into() });
    }
    if let Some(slot) = position_first(&OUTLOOK_PHONES, header) {
        return group_column(PHONES, NAMED + slot, 0);
    }
    for (slot, (place, _)) in OUTLOOK_PLACES.iter().enumerate() {
        if let Some(part) = strip(header, place).and_then(|rest| position(&OUTLOOK_PARTS, rest)) {
            return group_column(ADDRESSES, NAMED + slot, part);
        }
    }
    for (title, kind) in [
        ("e-mail", 0),
        ("email", 0),
        ("phone", PHONES),
        ("address", ADDRESSES),
        ("website", 3),
        ("web page", 3),
        ("url", 3),
    ] {
        let Some(rest) = strip(header, title) else {
            continue;
        };
        let (number, part) = match cut(rest, " - ") {
            Some((number, part)) => (number, part),
            // Outlook's `E-mail 2 Address`.
            None => match strip(rest, " address") {
                Some(_) => ("", "value"),
                None => match rest.split_at_checked(2) {
                    Some((number, part)) if kind == 0 && !trim(part).is_empty() => {
                        (number, trim(part))
                    }
                    _ => (rest, "value"),
                },
            },
        };
        let slot = match trim(number) {
            "" => 1,
            number => digits(number)? as usize,
        };
        if !(1..=NUMBERED).contains(&slot) {
            return None;
        }
        let part = match position(&["label", "type"], part) {
            Some(_) => LABEL,
            None if kind == ADDRESSES => position(&ADDRESS, part)?,
            None => position(&["value", "address"], part).map(|_| 0)?,
        };
        return group_column(kind, slot, part);
    }
    None
}

/// Appends `text`'s `,` values with the rest of it escaped.
#[inline(never)]
fn push_list(out: &mut String, text: &str) {
    for (index, value) in pieces(text, ",").into_iter().enumerate() {
        if index > 0 {
            put(out, ',');
        }
        push_escaped(out, value);
    }
}

/// Whether `N` takes the full name whole, as its given name: the row has
/// it and no parts of it, or has it as its first name too, as `vcf-to-csv`
/// writes such a card. Address books that take names from `N` alone would
/// show none otherwise. Where a name parts, and which part comes first, no
/// table says ("Yamada Taro"), and one given part shows and sorts as
/// written. A full name that is the organization's is no person's.
fn is_whole_name(single: &[&str; SINGLE.len()]) -> bool {
    let full = single[FULL_NAME];
    let given = single[FIRST_NAME];
    let others = [1, 3, 4, 5];
    !trim(full).is_empty()
        && full != single[ORGANIZATION]
        && (given.is_empty() || given == full)
        && others.iter().all(|part| single[*part].is_empty())
}

/// Writes a row as a 3.0 card, the version every address book reads.
pub fn write_card(cells: &[(u16, &str)], writer: &mut Writer) {
    let mut single = [""; SINGLE.len()];
    let mut groups: Vec<(u16, &str, [&str; 7])> = Vec::new();
    for (column, cell) in cells {
        if let Some(slot) = single.get_mut(usize::from(*column)) {
            *slot = cell;
            continue;
        }
        let key = column & 0xFFF0;
        let at = match groups.iter().position(|(known, ..)| *known == key) {
            Some(at) => at,
            None => {
                groups.push((key, "", [""; 7]));
                groups.len() - 1
            }
        };
        match groups[at].2.get_mut(usize::from(column & 0xF)) {
            Some(part) => *part = cell,
            None => groups[at].1 = cell,
        }
    }
    writer.plain("BEGIN:VCARD");
    writer.plain("VERSION:3.0");
    let mut full = owned(single[FULL_NAME]);
    if full.is_empty() {
        for part in &single[1..=5] {
            if !part.is_empty() {
                add_after(&mut full, " ", part);
            }
        }
    }
    if full.is_empty() {
        add(&mut full, single[ORGANIZATION]);
    }
    if full.is_empty() {
        let first = groups.iter().find(|(_, _, parts)| !parts[0].is_empty());
        add(&mut full, first.map_or("", |(_, _, parts)| parts[0]));
    }
    writer.text("FN", &full);
    let mut value = String::new();
    // An email or phone that stood in for a name is none.
    let stands_in = groups.iter().any(|(key, _, parts)| {
        usize::from(key >> 12 & 7) <= PHONES && parts[0] == single[FULL_NAME]
    });
    if is_whole_name(&single) && !stands_in {
        put(&mut value, ';');
        push_escaped(&mut value, single[FULL_NAME]);
        add(&mut value, ";;;");
    } else {
        for (index, part) in NAME_PARTS.iter().enumerate() {
            if index > 0 {
                put(&mut value, ';');
            }
            push_list(&mut value, single[*part]);
        }
    }
    writer.raw("N", &value);
    for (column, name) in [(NICKNAME, "NICKNAME"), (LABELS, "CATEGORIES")] {
        value.clear();
        let separator = match cut(single[column], ":::").is_some() {
            true => ":::",
            false => ";",
        };
        for item in pieces(single[column], separator) {
            // Google marks its own labels so.
            let item = trim(item);
            let item = item.strip_prefix("* ").unwrap_or(item);
            if !item.is_empty() {
                add_after(&mut value, ",", "");
                push_escaped(&mut value, item);
            }
        }
        if !value.is_empty() {
            writer.raw(name, &value);
        }
    }
    if !single[ORGANIZATION].is_empty() || !single[DEPARTMENT].is_empty() {
        value.clear();
        push_escaped(&mut value, single[ORGANIZATION]);
        for unit in pieces(single[DEPARTMENT], "; ") {
            if !unit.is_empty() {
                put(&mut value, ';');
                push_escaped(&mut value, unit);
            }
        }
        writer.raw("ORG", &value);
    }
    for (column, name) in [(TITLE, "TITLE"), (ROLE, "ROLE"), (NOTES, "NOTE")] {
        if !single[column].is_empty() {
            writer.text(name, single[column]);
        }
    }
    let mut items = 0;
    let label = single[EVENT_LABEL];
    for (column, name) in [(BIRTHDAY, "BDAY"), (EVENT, "ANNIVERSARY")] {
        let cell = trim(single[column]);
        if cell.is_empty() {
            continue;
        }
        // Outlook writes `1/20/1981`.
        let day = match row_date(cell) {
            Some(days) => {
                let (year, month, day) = civil_from_days(days);
                format!("{year:04}-{month:02}-{day:02}")
            }
            None => owned(cell),
        };
        if column == BIRTHDAY || label.is_empty() || same(label, name) {
            writer.raw(name, &day);
        } else {
            items += 1;
            writer.raw(&format!("item{items}.X-ABDATE"), &day);
            writer.text(&format!("item{items}.X-ABLabel"), label);
        }
    }
    for (key, label, parts) in groups {
        let kind = usize::from(key >> 12 & 7);
        let slot = usize::from(key >> 4 & 0xFF);
        let name = KIND_NAMES[kind].0;
        if parts.iter().all(|part| part.is_empty()) {
            continue;
        }
        // Google marks the main one so.
        let (label, main) = match label.strip_prefix("* ") {
            Some(label) => (trim(label), true),
            None => (trim(label), false),
        };
        let named = match kind {
            ADDRESSES => OUTLOOK_PLACES.get(slot.wrapping_sub(NAMED)),
            _ => OUTLOOK_PHONES.get(slot.wrapping_sub(NAMED)),
        };
        let known = TYPES.iter().find(|(known, _)| same(known, label));
        let types = named.or(known).map_or(label, |(_, types)| *types);
        let word = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b',');
        let custom = !types.bytes().all(word);
        let mut head = String::new();
        if custom {
            items += 1;
            head = format!("item{items}.");
        }
        add(&mut head, name);
        if !custom && !types.is_empty() {
            add(&mut head, ";TYPE=");
            add(&mut head, types);
        }
        if main {
            add(&mut head, ";TYPE=PREF");
        }
        if kind == ADDRESSES {
            value.clear();
            for (index, part) in parts.iter().enumerate() {
                if index > 0 {
                    put(&mut value, ';');
                }
                push_escaped(&mut value, part);
            }
            writer.raw(&head, &value);
        } else {
            // Google puts the values of one label in one cell.
            for item in pieces(parts[0], JOINER) {
                match name {
                    "URL" => writer.raw(&head, trim(item)),
                    _ => writer.text(&head, trim(item)),
                }
            }
        }
        if custom {
            writer.text(&format!("item{items}.X-ABLabel"), label);
        }
    }
    writer.plain("END:VCARD");
}
