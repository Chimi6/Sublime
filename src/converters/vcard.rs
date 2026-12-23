//! vCard to and from JSON (every property, as it is) and CSV or TSV (a row
//! a contact, the columns an address book's import knows).

use std::collections::BTreeMap;
use std::io::{Read, Write};

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::converters::properties::{self, items, member, text_of, unsupported};
use crate::event::Context;
use crate::format::Format;
use crate::format::formats;
use crate::io::contentline::{self, Params, param};
use crate::io::csv::{CsvReader, CsvWriter, Record};
use crate::io::json::{self, JsonWriter};
use crate::io::vcard::{self, Card, Property, Shape, Value};
use crate::limits::{self, Depth};
use crate::value::{Data, Tree};

/// The most numbered columns of one kind.
const NUMBERED: usize = 32;

#[derive(Clone, Copy)]
enum Target {
    Json,
    Rows(u8),
}

pub struct VcfTo {
    name: &'static str,
    to: &'static Format,
    target: Target,
    note: &'static str,
}

const JSON_NOTE: &str = "every card and property is kept; quoted-printable and charsets are decoded, and lines that are not properties are dropped";
const ROWS_NOTE: &str = "a row a contact: names, organization, titles, emails, phones, addresses, URLs, birthday, note, and categories have columns; photos, other properties, and other parameters are dropped";

pub static VCF_TO_JSON: VcfTo = VcfTo {
    name: "vcf-to-json",
    to: &formats::JSON,
    target: Target::Json,
    note: JSON_NOTE,
};

pub static VCF_TO_CSV: VcfTo = VcfTo {
    name: "vcf-to-csv",
    to: &formats::CSV,
    target: Target::Rows(b','),
    note: ROWS_NOTE,
};

pub static VCF_TO_TSV: VcfTo = VcfTo {
    name: "vcf-to-tsv",
    to: &formats::TSV,
    target: Target::Rows(b'\t'),
    note: ROWS_NOTE,
};

fn read_whole(input: &mut Input<'_>) -> Result<Vec<u8>, ConvertError> {
    let mut bytes = Vec::new();
    input.take(limits::BUDGET + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limits::BUDGET {
        return Err(std::io::Error::from(limits::LimitError::OverBudget).into());
    }
    Ok(bytes)
}

impl VcfTo {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: &formats::VCF,
            to: self.to,
            fidelity: Fidelity::Conditional(self.note),
            tier: Tier::Native,
            converter: self,
        }
    }
}

impl Converter for VcfTo {
    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let parsed =
            vcard::parse(&read_whole(&mut input)?).map_err(|error| ConvertError::Malformed {
                location: Location {
                    line: error.line,
                    column: 0,
                },
                message: error.message,
            })?;
        for note in parsed.notes {
            context.loss(self.name, Location::default(), note);
        }
        match self.target {
            Target::Json => {
                let mut writer = JsonWriter::new(output);
                writer.begin_array()?;
                for card in &parsed.cards {
                    write_card(&mut writer, card)?;
                }
                writer.end_array()?;
                writer.flush()?;
            }
            Target::Rows(delimiter) => {
                let delimiter = crate::converters::input::written_delimiter(delimiter, context);
                let mut lost = Lost::default();
                let rows: Vec<Contact> = parsed
                    .cards
                    .iter()
                    .map(|card| Contact::from_card(card, &mut lost))
                    .collect();
                write_rows(&rows, delimiter, output)?;
                lost.report(self.name, context);
            }
        }
        Ok(())
    }
}

/// A card's JSON; cards nest only as deep as the reader let them.
fn write_card<W: Write>(writer: &mut JsonWriter<W>, card: &Card) -> std::io::Result<()> {
    writer.begin_object()?;
    writer.key("version")?;
    writer.string(&card.version)?;
    writer.key("properties")?;
    writer.begin_array()?;
    for property in &card.properties {
        writer.begin_object()?;
        if !property.group.is_empty() {
            writer.key("group")?;
            writer.string(&property.group)?;
        }
        writer.key("name")?;
        writer.string(&property.name)?;
        properties::write_params(writer, &property.params)?;
        writer.key("value")?;
        match &property.value {
            Value::Text(text) => writer.string(text)?,
            Value::Structured(components) => {
                writer.begin_array()?;
                for values in components {
                    properties::write_one_or_many(writer, values)?;
                }
                writer.end_array()?;
            }
            Value::List(values) => properties::write_strings(writer, values)?,
            Value::Card(inner) => write_card(writer, inner)?,
        }
        writer.end_object()?;
    }
    writer.end_array()?;
    writer.end_object()
}

/// A card from its JSON.
fn card_of(tree: &Tree, node: u32, depth: &mut Depth) -> Result<Card, ConvertError> {
    depth
        .enter()
        .map_err(|error| unsupported(error.to_string()))?;
    member(tree, node, "properties")?;
    let version = match tree.find_member(node, "version") {
        Some(version) => text_of(tree, version)?,
        None => String::new(),
    };
    let mut card = Card {
        version,
        properties: Vec::new(),
    };
    for item in items(tree, node, "properties")? {
        let (group, name, params) = properties::head(tree, item)?;
        if name == "VERSION" {
            continue;
        }
        let value = member(tree, item, "value")?;
        let shape = vcard::shape(&name, &params);
        let value = match tree.data(value) {
            Data::Table(_) => Value::Card(Box::new(card_of(tree, value, depth)?)),
            Data::Array(_) if shape == Shape::List => {
                Value::List(properties::strings_of(tree, value)?)
            }
            Data::Array(_) if shape == Shape::Structured => Value::Structured(
                tree.children(value)
                    .map(|component| properties::strings_of(tree, component))
                    .collect::<Result<_, _>>()?,
            ),
            Data::Array(_) => {
                return Err(unsupported(format!("{name} takes one value, not a list")));
            }
            _ => match shape {
                Shape::Structured => Value::Structured(vec![vec![text_of(tree, value)?]]),
                Shape::List => Value::List(vec![text_of(tree, value)?]),
                Shape::Text | Shape::Raw => Value::Text(text_of(tree, value)?),
            },
        };
        card.properties.push(Property {
            group,
            name,
            params,
            value,
        });
    }
    depth.leave();
    Ok(card)
}

/// Something a contact has that a row has no column for, and in how many.
#[derive(Default)]
struct Lost(BTreeMap<String, usize>);

impl Lost {
    fn note(&mut self, what: impl Into<String>) {
        *self.0.entry(what.into()).or_default() += 1;
    }

    fn report(self, name: &'static str, context: &mut Context<'_>) {
        if self.0.is_empty() {
            return;
        }
        let shown = 40;
        let more = self.0.len().saturating_sub(shown);
        let mut list: Vec<String> = self
            .0
            .into_iter()
            .take(shown)
            .map(|(what, count)| format!("{what} ({count})"))
            .collect();
        if more > 0 {
            list.push(format!("and {more} more"));
        }
        let description = format!("no column for: {}", list.join(", "));
        context.loss(name, Location::default(), description);
    }
}

/// The single columns, in order; the numbered groups follow.
const SINGLE: [&str; 15] = [
    "Full Name",
    "Family Name",
    "Given Name",
    "Middle Name",
    "Prefix",
    "Suffix",
    "Nickname",
    "Organization",
    "Department",
    "Title",
    "Role",
    "Birthday",
    "Anniversary",
    "Note",
    "Categories",
];
const FULL_NAME: usize = 0;
const FAMILY: usize = 1;
const NICKNAME: usize = 6;
const ORGANIZATION: usize = 7;
const DEPARTMENT: usize = 8;
const TITLE: usize = 9;
const ROLE: usize = 10;
const BIRTHDAY: usize = 11;
const ANNIVERSARY: usize = 12;
const NOTE: usize = 13;
const CATEGORIES: usize = 14;

/// An address's parts, as `ADR` orders them.
const ADDRESS: [&str; 7] = [
    "PO Box",
    "Extended",
    "Street",
    "City",
    "Region",
    "Postal Code",
    "Country",
];

/// The numbered groups: `Email 1`, `Email 1 Type`.
const KINDS: [(&str, &str); 4] = [
    ("Email", "EMAIL"),
    ("Phone", "TEL"),
    ("Address", "ADR"),
    ("URL", "URL"),
];
const ADDRESSES: usize = 2;

/// An email, phone or URL (one part) or an address (seven), and its types.
#[derive(Default)]
struct Numbered {
    types: String,
    parts: Vec<String>,
}

/// One row.
#[derive(Default)]
struct Contact {
    single: [String; SINGLE.len()],
    numbered: [Vec<Numbered>; KINDS.len()],
}

/// The label an Apple `X-ABLabel` of the same group gives.
fn label<'a>(card: &'a Card, group: &str) -> Option<&'a str> {
    if group.is_empty() {
        return None;
    }
    card.properties.iter().find_map(|property| {
        let labels = property.name == "X-ABLABEL" && property.group.eq_ignore_ascii_case(group);
        match &property.value {
            Value::Text(text) if labels => Some(
                text.strip_prefix("_$!<")
                    .and_then(|rest| rest.strip_suffix(">!$_"))
                    .unwrap_or(text),
            ),
            _ => None,
        }
    })
}

/// A value as a list of components.
fn components(value: &Value) -> Vec<String> {
    match value {
        Value::Structured(components) => components.iter().map(|values| values.join(",")).collect(),
        Value::List(values) => values.clone(),
        Value::Text(text) => vec![text.clone()],
        Value::Card(_) => Vec::new(),
    }
}

impl Contact {
    fn set(&mut self, column: usize, value: String, name: &str, lost: &mut Lost) {
        if value.is_empty() {
            return;
        }
        if self.single[column].is_empty() {
            self.single[column] = value;
        } else {
            lost.note(format!("a further {name}"));
        }
    }

    fn from_card(card: &Card, lost: &mut Lost) -> Contact {
        let mut contact = Contact::default();
        for property in &card.properties {
            let name = property.name.as_str();
            if let Value::Card(_) = property.value {
                lost.note("a card inside the card");
                continue;
            }
            // A label is kept as its property's type.
            if name == "X-ABLABEL" && label(card, &property.group).is_some() {
                continue;
            }
            if let Some(kind) = KINDS.iter().position(|(_, property)| *property == name) {
                contact.add_numbered(card, property, kind, lost);
                continue;
            }
            let values = components(&property.value);
            let first = values.first().cloned().unwrap_or_default();
            let column = match name {
                "FN" => FULL_NAME,
                "TITLE" => TITLE,
                "ROLE" => ROLE,
                "BDAY" => BIRTHDAY,
                "ANNIVERSARY" => ANNIVERSARY,
                "NOTE" => NOTE,
                "N" => {
                    if contact.single[FAMILY..FAMILY + 5]
                        .iter()
                        .all(String::is_empty)
                    {
                        for (offset, part) in values.iter().take(5).enumerate() {
                            contact.single[FAMILY + offset] = part.clone();
                        }
                        if values.iter().skip(5).any(|part| !part.is_empty()) {
                            lost.note("name parts past the fifth");
                        }
                    } else {
                        lost.note("a further N");
                    }
                    lose_params(property, lost);
                    continue;
                }
                "ORG" => {
                    contact.set(ORGANIZATION, first, name, lost);
                    let units: Vec<&str> = values
                        .iter()
                        .skip(1)
                        .map(String::as_str)
                        .filter(|unit| !unit.is_empty())
                        .collect();
                    contact.set(DEPARTMENT, units.join("; "), name, lost);
                    lose_params(property, lost);
                    continue;
                }
                "NICKNAME" | "CATEGORIES" => {
                    let column = if name == "NICKNAME" {
                        NICKNAME
                    } else {
                        CATEGORIES
                    };
                    if !contact.single[column].is_empty() && !first.is_empty() {
                        contact.single[column].push(';');
                        contact.single[column].push_str(&values.join(";"));
                    } else {
                        contact.single[column] = values.join(";");
                    }
                    lose_params(property, lost);
                    continue;
                }
                _ => {
                    let empty = values.iter().all(String::is_empty);
                    if !empty {
                        lost.note(name);
                    }
                    continue;
                }
            };
            let text = match &property.value {
                Value::Text(text) => text.clone(),
                _ => values.join(";"),
            };
            contact.set(column, text, name, lost);
            lose_params(property, lost);
        }
        contact
    }

    fn add_numbered(&mut self, card: &Card, property: &Property, kind: usize, lost: &mut Lost) {
        let mut parts = match &property.value {
            Value::Text(text) => vec![text.clone()],
            value => components(value),
        };
        if parts.iter().all(String::is_empty) {
            return;
        }
        if kind == ADDRESSES {
            if parts
                .iter()
                .skip(ADDRESS.len())
                .any(|part| !part.is_empty())
            {
                lost.note("address parts past the seventh");
            }
            parts.resize(ADDRESS.len(), String::new());
        }
        let mut types: Vec<&str> = Vec::new();
        match label(card, &property.group) {
            Some(label) => types.push(label),
            None => {
                for (name, values) in &property.params {
                    if name == "TYPE" {
                        types.extend(values.iter().map(String::as_str));
                    }
                }
            }
        }
        let preferred = types.iter().any(|kind| kind.eq_ignore_ascii_case("pref"));
        if param(&property.params, "PREF").is_some() && !preferred {
            types.push("pref");
        }
        let types = types.join(",");
        lose_params(property, lost);
        if self.numbered[kind].len() >= NUMBERED {
            lost.note(format!("{} past the {NUMBERED}th", property.name));
            return;
        }
        self.numbered[kind].push(Numbered { types, parts });
    }
}

/// The parameters a row cannot say; `TYPE` and `PREF` are the type column,
/// `VALUE` only how the value is spelled.
fn lose_params(property: &Property, lost: &mut Lost) {
    let typed = matches!(property.name.as_str(), "EMAIL" | "TEL" | "ADR" | "URL");
    for (name, values) in &property.params {
        let said = match name.as_str() {
            "VALUE" => true,
            "TYPE" => {
                typed
                    || values
                        .iter()
                        .all(|value| value.eq_ignore_ascii_case("internet"))
            }
            "PREF" => typed && values.iter().all(|value| value == "1"),
            _ => false,
        };
        if !said {
            lost.note(format!("the {name} parameter of {}", property.name));
        }
    }
}

fn write_rows(
    contacts: &[Contact],
    delimiter: u8,
    output: &mut dyn Write,
) -> Result<(), ConvertError> {
    let mut counts = [0usize; KINDS.len()];
    for (kind, count) in counts.iter_mut().enumerate() {
        let most = contacts
            .iter()
            .map(|contact| contact.numbered[kind].len())
            .max()
            .unwrap_or(0);
        // There is always a column for an email, a phone and an address.
        *count = most.max(usize::from(kind <= ADDRESSES));
    }
    let mut header: Vec<String> = SINGLE.iter().map(|name| name.to_string()).collect();
    for (kind, (title, _)) in KINDS.iter().enumerate() {
        for number in 1..=counts[kind] {
            if kind == ADDRESSES {
                header.push(format!("{title} {number} Type"));
                header.extend(
                    ADDRESS
                        .iter()
                        .map(|part| format!("{title} {number} {part}")),
                );
            } else {
                header.push(format!("{title} {number}"));
                header.push(format!("{title} {number} Type"));
            }
        }
    }
    let mut writer = CsvWriter::with_delimiter(output, delimiter);
    writer.write_record(header.iter().map(String::as_str))?;
    for contact in contacts {
        let mut row: Vec<&str> = contact.single.iter().map(String::as_str).collect();
        for (kind, count) in counts.iter().enumerate() {
            for number in 0..*count {
                let entry = contact.numbered[kind].get(number);
                let types = entry.map_or("", |entry| entry.types.as_str());
                let part = |at: usize| {
                    entry
                        .and_then(|entry| entry.parts.get(at))
                        .map_or("", String::as_str)
                };
                if kind == ADDRESSES {
                    row.push(types);
                    row.extend((0..ADDRESS.len()).map(part));
                } else {
                    row.push(part(0));
                    row.push(types);
                }
            }
        }
        writer.write_record(row)?;
    }
    writer.flush()?;
    Ok(())
}

/// Where a CSV column's cells go.
#[derive(Clone, Copy)]
enum Column {
    Single(usize),
    Value {
        kind: usize,
        number: usize,
        part: usize,
    },
    Type {
        kind: usize,
        number: usize,
    },
    Unknown,
}

/// The column a header names, in any case; a few other apps' names too.
fn column_of(header: &str) -> Column {
    let header = header.trim();
    let header = [
        ("name", "Full Name"),
        ("first name", "Given Name"),
        ("last name", "Family Name"),
        ("company", "Organization"),
        ("job title", "Title"),
        ("notes", "Note"),
        ("email", "Email 1"),
        ("e-mail address", "Email 1"),
        ("phone", "Phone 1"),
    ]
    .iter()
    .find(|(alias, _)| header.eq_ignore_ascii_case(alias))
    .map_or(header, |(_, name)| name);
    if let Some(at) = SINGLE
        .iter()
        .position(|name| header.eq_ignore_ascii_case(name))
    {
        return Column::Single(at);
    }
    let mut words = header.splitn(3, ' ');
    let title = words.next().unwrap_or_default();
    let Some(kind) = KINDS
        .iter()
        .position(|(name, _)| title.eq_ignore_ascii_case(name))
    else {
        return Column::Unknown;
    };
    let number = words.next().and_then(|word| word.parse::<usize>().ok());
    let Some(number) = number.filter(|number| (1..=NUMBERED).contains(number)) else {
        return Column::Unknown;
    };
    let number = number - 1;
    let rest = words.next();
    match rest {
        Some(rest) if rest.eq_ignore_ascii_case("type") => Column::Type { kind, number },
        None if kind != ADDRESSES => Column::Value {
            kind,
            number,
            part: 0,
        },
        Some(rest) if kind == ADDRESSES => ADDRESS
            .iter()
            .position(|part| rest.eq_ignore_ascii_case(part))
            .map_or(Column::Unknown, |part| Column::Value { kind, number, part }),
        _ => Column::Unknown,
    }
}

/// The card a row is; `None` for a row with nothing in it.
fn card_of_row(columns: &[Column], record: &Record) -> Option<Card> {
    let mut contact = Contact::default();
    for (at, column) in columns.iter().enumerate() {
        let cell = record.field(at).unwrap_or_default();
        if cell.is_empty() {
            continue;
        }
        let (kind, number) = match *column {
            Column::Single(single) => {
                contact.single[single] = cell.to_string();
                continue;
            }
            Column::Value { kind, number, .. } | Column::Type { kind, number } => (kind, number),
            Column::Unknown => continue,
        };
        let entries = &mut contact.numbered[kind];
        if entries.len() <= number {
            entries.resize_with(number + 1, Numbered::default);
        }
        let entry = &mut entries[number];
        match *column {
            Column::Value { part, .. } => {
                if entry.parts.len() <= part {
                    entry.parts.resize(part + 1, String::new());
                }
                entry.parts[part] = cell.to_string();
            }
            _ => entry.types = cell.to_string(),
        }
    }
    let empty =
        contact.single.iter().all(String::is_empty) && contact.numbered.iter().all(Vec::is_empty);
    (!empty).then(|| contact.into_card())
}

fn property(name: &str, params: Params, value: Value) -> Property {
    Property {
        group: String::new(),
        name: name.to_string(),
        params,
        value,
    }
}

impl Contact {
    /// The row as a 3.0 card, the version every address book reads.
    fn into_card(self) -> Card {
        let mut properties = Vec::new();
        // Each part may list several names or honorifics.
        let name: Vec<Vec<String>> = self.single[FAMILY..FAMILY + 5]
            .iter()
            .map(|part| part.split(',').map(str::to_string).collect())
            .collect();
        let mut full = self.single[FULL_NAME].clone();
        if full.is_empty() {
            // Prefix, given, middle, family, suffix.
            let parts: Vec<&str> = [4, 2, 3, 1, 5]
                .iter()
                .map(|column| self.single[*column].as_str())
                .filter(|part| !part.is_empty())
                .collect();
            full = parts.join(" ");
        }
        if full.is_empty() {
            full = self.single[ORGANIZATION].clone();
        }
        if full.is_empty() {
            full = self.numbered[..2]
                .iter()
                .flatten()
                .find_map(|entry| entry.parts.first().cloned())
                .unwrap_or_default();
        }
        properties.push(property("FN", Params::new(), Value::Text(full)));
        properties.push(property("N", Params::new(), Value::Structured(name)));
        for (column, name) in [(NICKNAME, "NICKNAME"), (CATEGORIES, "CATEGORIES")] {
            if !self.single[column].is_empty() {
                let values = self.single[column].split(';').map(str::to_string).collect();
                properties.push(property(name, Params::new(), Value::List(values)));
            }
        }
        if !self.single[ORGANIZATION].is_empty() || !self.single[DEPARTMENT].is_empty() {
            let mut units = vec![vec![self.single[ORGANIZATION].clone()]];
            if !self.single[DEPARTMENT].is_empty() {
                units.extend(
                    self.single[DEPARTMENT]
                        .split("; ")
                        .map(|unit| vec![unit.to_string()]),
                );
            }
            properties.push(property("ORG", Params::new(), Value::Structured(units)));
        }
        for (column, name) in [
            (TITLE, "TITLE"),
            (ROLE, "ROLE"),
            (BIRTHDAY, "BDAY"),
            (ANNIVERSARY, "ANNIVERSARY"),
            (NOTE, "NOTE"),
        ] {
            if !self.single[column].is_empty() {
                let value = Value::Text(self.single[column].clone());
                properties.push(property(name, Params::new(), value));
            }
        }
        for (kind, entries) in self.numbered.into_iter().enumerate() {
            for mut entry in entries {
                if entry.parts.iter().all(String::is_empty) {
                    continue;
                }
                let mut params = Params::new();
                if !entry.types.is_empty() {
                    let types = entry.types.split(',').map(|kind| kind.trim().to_string());
                    contentline::add_param(&mut params, "TYPE", types);
                }
                let value = if kind == ADDRESSES {
                    entry.parts.resize(ADDRESS.len(), String::new());
                    Value::Structured(entry.parts.into_iter().map(|part| vec![part]).collect())
                } else {
                    Value::Text(entry.parts.swap_remove(0))
                };
                properties.push(property(KINDS[kind].1, params, value));
            }
        }
        Card {
            version: "3.0".to_string(),
            properties,
        }
    }
}

pub struct ToVcf {
    name: &'static str,
    from: &'static Format,
    /// The delimiter of rows; `None` for JSON.
    delimiter: Option<u8>,
    note: &'static str,
}

const FROM_JSON_NOTE: &str = "the JSON must be cards as vcf-to-json writes them";
const FROM_ROWS_NOTE: &str =
    "a card (3.0) a row, from the columns vcf-to-csv writes; other columns are dropped";

pub static JSON_TO_VCF: ToVcf = ToVcf {
    name: "json-to-vcf",
    from: &formats::JSON,
    delimiter: None,
    note: FROM_JSON_NOTE,
};

pub static CSV_TO_VCF: ToVcf = ToVcf {
    name: "csv-to-vcf",
    from: &formats::CSV,
    delimiter: Some(b','),
    note: FROM_ROWS_NOTE,
};

pub static TSV_TO_VCF: ToVcf = ToVcf {
    name: "tsv-to-vcf",
    from: &formats::TSV,
    delimiter: Some(b'\t'),
    note: FROM_ROWS_NOTE,
};

impl ToVcf {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: &formats::VCF,
            fidelity: Fidelity::Conditional(self.note),
            tier: Tier::Native,
            converter: self,
        }
    }

    fn read_rows(
        &self,
        input: Input<'_>,
        delimiter: u8,
        context: &mut Context<'_>,
    ) -> Result<Vec<Card>, ConvertError> {
        let mut rest = None;
        let (delimiter, input) =
            crate::converters::input::delimited_input(input, delimiter, context, &mut rest)?;
        let mut input = input;
        let mut reader = CsvReader::with_delimiter(&mut input as &mut dyn std::io::Read, delimiter);
        let mut record = Record::new();
        if !reader.read_record(&mut record)? {
            return Ok(Vec::new());
        }
        let columns: Vec<Column> = record.fields().map(column_of).collect();
        let names: Vec<String> = record.fields().map(str::to_string).collect();
        if !columns
            .iter()
            .any(|column| !matches!(column, Column::Unknown))
        {
            return Err(unsupported(
                "the header names no contact column (Full Name, Email 1, Phone 1, ...)",
            ));
        }
        let mut used = vec![false; columns.len()];
        let mut cards = Vec::new();
        let mut budget = limits::Budget::default();
        while reader.read_record(&mut record)? {
            let size: usize = record.fields().map(str::len).sum();
            budget
                .take(size as u64 + 512)
                .map_err(std::io::Error::from)?;
            for (at, cell) in record.fields().enumerate() {
                match used.get_mut(at) {
                    Some(used) => *used |= !cell.is_empty(),
                    None if !cell.is_empty() => {
                        context.loss(
                            self.name,
                            Location {
                                line: record.line(),
                                column: at as u64 + 1,
                            },
                            "a cell past the header was dropped",
                        );
                    }
                    None => {}
                }
            }
            cards.extend(card_of_row(&columns, &record));
        }
        for ((column, name), used) in columns.iter().zip(&names).zip(used) {
            if used && matches!(column, Column::Unknown) {
                let description = format!("the column '{name}' has no vCard property");
                context.loss(self.name, Location::default(), description);
            }
        }
        Ok(cards)
    }
}

impl Converter for ToVcf {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let cards = match self.delimiter {
            Some(delimiter) => self.read_rows(input, delimiter, context)?,
            None => {
                let tree = json::parse(input)?;
                let mut depth = Depth::default();
                match tree.data(tree.root) {
                    Data::Array(_) => tree
                        .children(tree.root)
                        .map(|card| card_of(&tree, card, &mut depth))
                        .collect::<Result<_, _>>()?,
                    _ => vec![card_of(&tree, tree.root, &mut depth)?],
                }
            }
        };
        let mut notes = Vec::new();
        let mut text = String::new();
        for card in &cards {
            vcard::write(&mut text, card, &mut notes);
            if text.len() >= 1 << 16 {
                output.write_all(text.as_bytes())?;
                text.clear();
            }
        }
        output.write_all(text.as_bytes())?;
        output.flush()?;
        for note in notes {
            context.loss(self.name, Location::default(), note);
        }
        Ok(())
    }
}
