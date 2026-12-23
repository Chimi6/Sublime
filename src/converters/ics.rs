//! iCalendar to and from JSON (every component and property) and CSV or TSV
//! (a row an event or to-do, in columns a calendar app's import knows).

use std::collections::BTreeMap;
use std::io::{Read, Write};

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::converters::properties::{self, items, member, text_of, unsupported};
use crate::event::Context;
use crate::format::Format;
use crate::format::formats;
use crate::io::contentline::{Params, add_param, param};
use crate::io::csv::{CsvReader, CsvWriter, Record};
use crate::io::ical::{self, Component, Property, Shape, Value};
use crate::io::json::{self, JsonWriter};
use crate::io::zip::crc32;
use crate::limits::{self, Depth};
use crate::value::time::{civil_from_days, days_from_civil};
use crate::value::{Data, Tree};

#[derive(Clone, Copy)]
enum Target {
    Json,
    Rows(u8),
}

pub struct IcsTo {
    name: &'static str,
    to: &'static Format,
    target: Target,
    note: &'static str,
}

const JSON_NOTE: &str = "every component and property is kept, recurrence rules as written; lines that are not properties are dropped";
const ROWS_NOTE: &str = "a row an event or to-do: subject, dates, times, time zone, location, description, categories, status, priority, organizer, attendees, URL, recurrence rule, one reminder, and UID have columns; time zone definitions, other components, other alarms, exceptions, other properties, and most parameters are dropped";

pub static ICS_TO_JSON: IcsTo = IcsTo {
    name: "ics-to-json",
    to: &formats::JSON,
    target: Target::Json,
    note: JSON_NOTE,
};

pub static ICS_TO_CSV: IcsTo = IcsTo {
    name: "ics-to-csv",
    to: &formats::CSV,
    target: Target::Rows(b','),
    note: ROWS_NOTE,
};

pub static ICS_TO_TSV: IcsTo = IcsTo {
    name: "ics-to-tsv",
    to: &formats::TSV,
    target: Target::Rows(b'\t'),
    note: ROWS_NOTE,
};

impl IcsTo {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: &formats::ICS,
            to: self.to,
            fidelity: Fidelity::Conditional(self.note),
            tier: Tier::Native,
            converter: self,
        }
    }
}

impl Converter for IcsTo {
    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut bytes = Vec::new();
        (&mut input)
            .take(limits::BUDGET + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limits::BUDGET {
            return Err(std::io::Error::from(limits::LimitError::OverBudget).into());
        }
        let parsed = ical::parse(&bytes).map_err(|error| ConvertError::Malformed {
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
                for calendar in &parsed.calendars {
                    write_component(&mut writer, calendar)?;
                }
                writer.end_array()?;
                writer.flush()?;
            }
            Target::Rows(delimiter) => {
                let delimiter = crate::converters::input::written_delimiter(delimiter, context);
                let mut writer = CsvWriter::with_delimiter(output, delimiter);
                writer.write_record(COLUMNS.iter().copied())?;
                let mut lost = Lost::default();
                for calendar in &parsed.calendars {
                    write_rows(&mut writer, calendar, &mut lost)?;
                }
                writer.flush()?;
                lost.report(self.name, context);
            }
        }
        Ok(())
    }
}

/// A component's JSON; components nest only as deep as the reader let them.
fn write_component<W: Write>(
    writer: &mut JsonWriter<W>,
    component: &Component,
) -> std::io::Result<()> {
    writer.begin_object()?;
    writer.key("component")?;
    writer.string(&component.name)?;
    writer.key("properties")?;
    writer.begin_array()?;
    for property in &component.properties {
        writer.begin_object()?;
        writer.key("name")?;
        writer.string(&property.name)?;
        properties::write_params(writer, &property.params)?;
        writer.key("value")?;
        match &property.value {
            Value::Text(text) => writer.string(text)?,
            Value::List(values) => properties::write_strings(writer, values)?,
        }
        writer.end_object()?;
    }
    writer.end_array()?;
    if !component.components.is_empty() {
        writer.key("components")?;
        writer.begin_array()?;
        for inner in &component.components {
            write_component(writer, inner)?;
        }
        writer.end_array()?;
    }
    writer.end_object()
}

fn component_of(tree: &Tree, node: u32, depth: &mut Depth) -> Result<Component, ConvertError> {
    depth
        .enter()
        .map_err(|error| unsupported(error.to_string()))?;
    let name = properties::token(&text_of(tree, member(tree, node, "component")?)?)?;
    let mut component = Component {
        name,
        ..Component::default()
    };
    for item in items(tree, node, "properties")? {
        let (_, name, params) = properties::head(tree, item)?;
        let value = member(tree, item, "value")?;
        let value = match (tree.data(value), ical::shape(&name, &params)) {
            (Data::Array(_), Shape::List) => Value::List(properties::strings_of(tree, value)?),
            (Data::Array(_), _) => {
                return Err(unsupported(format!("{name} takes one value, not a list")));
            }
            (_, Shape::List) => Value::List(vec![text_of(tree, value)?]),
            _ => Value::Text(text_of(tree, value)?),
        };
        component.properties.push(Property {
            name,
            params,
            value,
        });
    }
    for item in items(tree, node, "components")? {
        component.components.push(component_of(tree, item, depth)?);
    }
    depth.leave();
    Ok(component)
}

const COLUMNS: [&str; 21] = [
    "Type",
    "Subject",
    "Start Date",
    "Start Time",
    "End Date",
    "End Time",
    "All Day Event",
    "Due Date",
    "Due Time",
    "Time Zone",
    "Location",
    "Description",
    "Categories",
    "Status",
    "Priority",
    "Organizer",
    "Attendees",
    "URL",
    "Recurrence Rule",
    "Reminder Minutes",
    "UID",
];
const TYPE: usize = 0;
const SUBJECT: usize = 1;
const START_DATE: usize = 2;
const START_TIME: usize = 3;
const END_DATE: usize = 4;
const END_TIME: usize = 5;
const ALL_DAY: usize = 6;
const DUE_DATE: usize = 7;
const DUE_TIME: usize = 8;
const TIME_ZONE: usize = 9;
const LOCATION: usize = 10;
const DESCRIPTION: usize = 11;
const CATEGORIES: usize = 12;
const STATUS: usize = 13;
const PRIORITY: usize = 14;
const ORGANIZER: usize = 15;
const ATTENDEES: usize = 16;
const URL: usize = 17;
const RULE: usize = 18;
const REMINDER: usize = 19;
const UID: usize = 20;

/// What the rows could not say, and how often.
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

fn write_rows<W: Write>(
    writer: &mut CsvWriter<W>,
    calendar: &Component,
    lost: &mut Lost,
) -> Result<(), ConvertError> {
    if calendar.name == "VEVENT" || calendar.name == "VTODO" {
        let row = row_of(calendar, lost);
        writer.write_record(row.iter().map(String::as_str))?;
        return Ok(());
    }
    if calendar.name != "VCALENDAR" {
        match calendar.name.as_str() {
            "VTIMEZONE" => lost.note("time zone definitions"),
            other => lost.note(format!("{other} components")),
        }
        return Ok(());
    }
    for property in &calendar.properties {
        let plain = match property.name.as_str() {
            "VERSION" | "PRODID" => true,
            "CALSCALE" => {
                matches!(&property.value, Value::Text(text) if text.eq_ignore_ascii_case("gregorian"))
            }
            _ => false,
        };
        if !plain {
            lost.note(format!("calendar {}", property.name));
        }
    }
    for component in &calendar.components {
        write_rows(writer, component, lost)?;
    }
    Ok(())
}

fn text(property: &Property) -> String {
    match &property.value {
        Value::Text(text) => text.clone(),
        Value::List(values) => values.join(";"),
    }
}

/// A date, and a time of day when there is one, from `20240131` or
/// `20240131T133000[Z]`.
#[derive(Clone, Copy, PartialEq)]
struct Moment {
    days: i64,
    seconds: Option<u32>,
    utc: bool,
}

fn digits(text: &str) -> Option<u32> {
    text.bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
}

/// The days of a date that there is.
fn date(year: u32, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(i64::from(year), month, day);
    (civil_from_days(days) == (i64::from(year), month, day)).then_some(days)
}

fn clock(hour: u32, minute: u32, second: u32) -> Option<u32> {
    (hour < 24 && minute < 60 && second <= 60).then_some(hour * 3600 + minute * 60 + second)
}

fn moment(value: &str) -> Option<Moment> {
    let value = value.trim();
    if !value.is_ascii() {
        return None;
    }
    let (day, time) = match value.split_once('T') {
        Some((day, time)) => (day, Some(time)),
        None => (value, None),
    };
    if day.len() != 8 {
        return None;
    }
    let days = date(digits(&day[..4])?, digits(&day[4..6])?, digits(&day[6..])?)?;
    let Some(time) = time else {
        return Some(Moment {
            days,
            seconds: None,
            utc: false,
        });
    };
    let (time, utc) = match time.strip_suffix('Z') {
        Some(time) => (time, true),
        None => (time, false),
    };
    if time.len() != 6 {
        return None;
    }
    let seconds = clock(
        digits(&time[..2])?,
        digits(&time[2..4])?,
        digits(&time[4..])?,
    )?;
    Some(Moment {
        days,
        seconds: Some(seconds),
        utc,
    })
}

/// `2024-01-31` and `13:30`.
fn shown(moment: Moment) -> (String, String) {
    let (year, month, day) = civil_from_days(moment.days);
    let day = format!("{year:04}-{month:02}-{day:02}");
    let time = moment.seconds.map_or_else(String::new, |seconds| {
        let mut time = format!("{:02}:{:02}", seconds / 3600, seconds / 60 % 60);
        if seconds % 60 != 0 {
            time.push_str(&format!(":{:02}", seconds % 60));
        }
        time
    });
    (day, time)
}

/// The seconds a `DURATION` is, its sign with it: `-P1DT2H`, `P2W`.
fn duration(value: &str) -> Option<i64> {
    let (sign, rest) = match value.trim().as_bytes().first()? {
        b'-' => (-1, &value.trim()[1..]),
        b'+' => (1, &value.trim()[1..]),
        _ => (1, value.trim()),
    };
    let rest = rest.strip_prefix('P')?;
    let mut total = 0i64;
    let mut number: Option<i64> = None;
    let mut in_time = false;
    let mut any = false;
    for character in rest.chars() {
        if let Some(digit) = character.to_digit(10) {
            let value = number.unwrap_or(0).checked_mul(10)?;
            number = Some(value.checked_add(i64::from(digit))?);
            continue;
        }
        if character == 'T' && number.is_none() && !in_time {
            in_time = true;
            continue;
        }
        let each = match (character, in_time) {
            ('W', false) => 604_800,
            ('D', false) => 86_400,
            ('H', true) => 3600,
            ('M', true) => 60,
            ('S', true) => 1,
            _ => return None,
        };
        total = total.checked_add(number.take()?.checked_mul(each)?)?;
        any = true;
    }
    // No calendar reaches a hundred thousand years.
    (any && number.is_none() && total < 3_200_000_000_000).then_some(sign * total)
}

fn after(start: Moment, seconds: i64) -> Moment {
    match start.seconds {
        None => Moment {
            days: start.days + seconds / 86_400,
            ..start
        },
        Some(time) => {
            let total = start.days * 86_400 + i64::from(time) + seconds;
            Moment {
                days: total.div_euclid(86_400),
                seconds: Some(total.rem_euclid(86_400) as u32),
                utc: start.utc,
            }
        }
    }
}

/// The zone a date-time property is in: `UTC`, its `TZID`, or none.
fn zone(property: &Property, moment: Moment) -> String {
    if moment.utc {
        return "UTC".to_string();
    }
    param(&property.params, "TZID")
        .unwrap_or_default()
        .to_string()
}

/// A property's parameters, but those a column holds, are lost.
fn lose_params(property: &Property, held: &[&str], lost: &mut Lost) {
    for (name, _) in &property.params {
        if !held.contains(&name.as_str()) {
            lost.note(format!("the {name} parameter of {}", property.name));
        }
    }
}

/// `Ann Lee <ann@example.com>` from an organizer or attendee.
fn address(property: &Property) -> String {
    let value = text(property);
    let value = match value.get(..7) {
        Some(scheme) if scheme.eq_ignore_ascii_case("mailto:") => value[7..].to_string(),
        _ => value,
    };
    match param(&property.params, "CN") {
        Some(name) => format!("{name} <{value}>"),
        None => value,
    }
}

/// The minutes before the start an alarm goes off, when that is what it
/// says.
fn reminder(alarm: &Component) -> Option<i64> {
    let trigger = alarm.property("TRIGGER")?;
    let from_end = param(&trigger.params, "RELATED")
        .is_some_and(|related| related.eq_ignore_ascii_case("END"));
    if from_end {
        return None;
    }
    let seconds = duration(&text(trigger))?;
    (seconds <= 0 && seconds % 60 == 0).then_some(-seconds / 60)
}

fn row_of(component: &Component, lost: &mut Lost) -> [String; COLUMNS.len()] {
    let mut row: [String; COLUMNS.len()] = std::array::from_fn(|_| String::new());
    let task = component.name == "VTODO";
    row[TYPE] = if task { "To-do" } else { "Event" }.to_string();
    let mut start: Option<(Moment, String)> = None;
    let mut end: Option<(Moment, String)> = None;
    let mut due: Option<(Moment, String)> = None;
    let mut length: Option<i64> = None;
    let mut attendees: Vec<String> = Vec::new();
    for property in &component.properties {
        let name = property.name.as_str();
        let column = match name {
            "SUMMARY" => SUBJECT,
            "LOCATION" => LOCATION,
            "DESCRIPTION" => DESCRIPTION,
            "CATEGORIES" => CATEGORIES,
            "STATUS" => STATUS,
            "PRIORITY" => PRIORITY,
            "URL" => URL,
            "RRULE" => RULE,
            "UID" => UID,
            "DTSTART" | "DTEND" | "DUE" => {
                let value = text(property);
                let Some(read) = moment(&value) else {
                    lost.note(format!("a {name} that is not a date"));
                    continue;
                };
                let slot = match name {
                    "DTSTART" => &mut start,
                    "DTEND" => &mut end,
                    _ => &mut due,
                };
                if slot.is_some() {
                    lost.note(format!("a further {name}"));
                    continue;
                }
                *slot = Some((read, zone(property, read)));
                lose_params(property, &["TZID", "VALUE"], lost);
                continue;
            }
            "DURATION" => {
                length = duration(&text(property)).filter(|seconds| *seconds >= 0);
                if length.is_none() {
                    lost.note("a DURATION that is not one");
                }
                continue;
            }
            "ORGANIZER" => {
                row[ORGANIZER] = address(property);
                lose_params(property, &["CN"], lost);
                continue;
            }
            "ATTENDEE" => {
                attendees.push(address(property));
                lose_params(property, &["CN"], lost);
                continue;
            }
            other => {
                lost.note(other);
                continue;
            }
        };
        let value = text(property);
        if value.is_empty() {
            continue;
        }
        if row[column].is_empty() {
            row[column] = value;
        } else if column == CATEGORIES {
            row[column].push(';');
            row[column].push_str(&value);
        } else {
            lost.note(format!("a further {name}"));
            continue;
        }
        lose_params(property, &["VALUE"], lost);
    }
    row[ATTENDEES] = attendees.join("; ");
    let mut zone_named = String::new();
    let mut place = |moment: Moment, zone: &str, lost: &mut Lost| {
        if moment.seconds.is_some() {
            if zone_named.is_empty() {
                zone_named = zone.to_string();
            } else if zone_named != zone {
                lost.note("a second time zone (the time is kept as written)");
            }
        }
        shown(moment)
    };
    let mut all_day = false;
    if let Some((moment, zone)) = &start {
        (row[START_DATE], row[START_TIME]) = place(*moment, zone, lost);
        all_day = moment.seconds.is_none();
    }
    if !task {
        row[ALL_DAY] = if all_day { "True" } else { "False" }.to_string();
        if end.is_none() {
            end = start
                .as_ref()
                .zip(length)
                .map(|((moment, zone), length)| (after(*moment, length), zone.clone()));
            // An all-day event with no end is its one day.
            if end.is_none() && all_day {
                end = start
                    .as_ref()
                    .map(|(moment, zone)| (after(*moment, 86_400), zone.clone()));
            }
        }
    } else if due.is_none() {
        due = start
            .as_ref()
            .zip(length)
            .map(|((moment, zone), length)| (after(*moment, length), zone.clone()));
    }
    if let Some((mut moment, zone)) = end {
        // An all-day end is the day after the last; a row names the last.
        if moment.seconds.is_none()
            && start
                .as_ref()
                .is_some_and(|(start, _)| moment.days > start.days)
        {
            moment.days -= 1;
        }
        (row[END_DATE], row[END_TIME]) = place(moment, &zone, lost);
    }
    if let Some((moment, zone)) = due {
        (row[DUE_DATE], row[DUE_TIME]) = place(moment, &zone, lost);
    }
    row[TIME_ZONE] = zone_named;
    for alarm in &component.components {
        if alarm.name != "VALARM" {
            lost.note(format!("{} components", alarm.name));
            continue;
        }
        match reminder(alarm) {
            Some(minutes) if row[REMINDER].is_empty() => row[REMINDER] = minutes.to_string(),
            _ => lost.note("an alarm"),
        }
    }
    row
}

pub struct ToIcs {
    name: &'static str,
    from: &'static Format,
    /// The delimiter of rows; `None` for JSON.
    delimiter: Option<u8>,
    note: &'static str,
}

const FROM_JSON_NOTE: &str = "the JSON must be calendars as ics-to-json writes them";
const FROM_ROWS_NOTE: &str = "an event or to-do a row, from the columns ics-to-csv writes (and Google Calendar's); other columns are dropped";

pub static JSON_TO_ICS: ToIcs = ToIcs {
    name: "json-to-ics",
    from: &formats::JSON,
    delimiter: None,
    note: FROM_JSON_NOTE,
};

pub static CSV_TO_ICS: ToIcs = ToIcs {
    name: "csv-to-ics",
    from: &formats::CSV,
    delimiter: Some(b','),
    note: FROM_ROWS_NOTE,
};

pub static TSV_TO_ICS: ToIcs = ToIcs {
    name: "tsv-to-ics",
    from: &formats::TSV,
    delimiter: Some(b'\t'),
    note: FROM_ROWS_NOTE,
};

/// The column a header names, in any case; other apps' names too.
fn column_of(header: &str) -> Option<usize> {
    let header = header.trim();
    let header = [
        ("title", "Subject"),
        ("summary", "Subject"),
        ("all day", "All Day Event"),
        ("timezone", "Time Zone"),
        ("notes", "Description"),
    ]
    .iter()
    .find(|(alias, _)| header.eq_ignore_ascii_case(alias))
    .map_or(header, |(_, name)| name);
    COLUMNS
        .iter()
        .position(|name| header.eq_ignore_ascii_case(name))
}

/// `2024-01-31`, `2024/1/31`, or month first, `1/31/2024`.
fn row_date(cell: &str) -> Option<i64> {
    let parts: Vec<&str> = cell.trim().split(['-', '/']).collect();
    let [first, second, third] = parts.as_slice() else {
        return None;
    };
    let number = |text: &str| digits(text);
    if first.len() == 4 {
        return date(number(first)?, number(second)?, number(third)?);
    }
    if third.len() != 4 {
        return None;
    }
    date(number(third)?, number(first)?, number(second)?)
}

/// `13:30`, `13:30:05`, `1:30 PM`.
fn row_time(cell: &str) -> Option<u32> {
    let cell = cell.trim().to_ascii_uppercase();
    let (cell, half) = match (cell.strip_suffix("AM"), cell.strip_suffix("PM")) {
        (Some(rest), _) => (rest.trim_end(), Some(0)),
        (_, Some(rest)) => (rest.trim_end(), Some(12)),
        _ => (cell.as_str(), None),
    };
    let parts: Vec<&str> = cell.split(':').collect();
    let (hour, minute, second) = match parts.as_slice() {
        [hour, minute] => (digits(hour)?, digits(minute)?, 0),
        [hour, minute, second] => (digits(hour)?, digits(minute)?, digits(second)?),
        _ => return None,
    };
    let hour = match half {
        Some(half) if (1..=12).contains(&hour) => hour % 12 + half,
        Some(_) => return None,
        None => hour,
    };
    clock(hour, minute, second)
}

/// A row's cells by column, and the line it is on.
struct Row<'a> {
    cells: [&'a str; COLUMNS.len()],
    line: u64,
}

impl Row<'_> {
    fn bad(&self, column: usize, what: &str) -> ConvertError {
        ConvertError::Malformed {
            location: Location {
                line: self.line,
                column: 0,
            },
            message: format!(
                "'{}' in {} is not {what}",
                self.cells[column].chars().take(40).collect::<String>(),
                COLUMNS[column]
            ),
        }
    }

    /// The date and time of two columns, the date `fallback` when only the
    /// time is given.
    fn moment(
        &self,
        day: usize,
        time: usize,
        fallback: Option<i64>,
        all_day: bool,
    ) -> Result<Option<Moment>, ConvertError> {
        let days = match self.cells[day].trim() {
            "" => None,
            cell => Some(row_date(cell).ok_or_else(|| self.bad(day, "a date"))?),
        };
        let seconds = match self.cells[time].trim() {
            "" => None,
            _ if all_day => None,
            cell => Some(row_time(cell).ok_or_else(|| self.bad(time, "a time"))?),
        };
        let days = days.or(seconds.and(fallback));
        Ok(days.map(|days| Moment {
            days,
            seconds,
            utc: false,
        }))
    }
}

fn property(name: &str, value: impl Into<String>) -> Property {
    Property {
        name: name.to_string(),
        params: Params::new(),
        value: Value::Text(value.into()),
    }
}

fn date_property(name: &str, moment: Moment, zone: &str) -> Property {
    let (year, month, day) = civil_from_days(moment.days);
    let mut value = format!("{year:04}{month:02}{day:02}");
    let mut params = Params::new();
    match moment.seconds {
        None => add_param(&mut params, "VALUE", ["DATE".to_string()]),
        Some(seconds) => {
            value.push_str(&format!(
                "T{:02}{:02}{:02}",
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60
            ));
            if zone.eq_ignore_ascii_case("UTC") {
                value.push('Z');
            } else if !zone.is_empty() {
                add_param(&mut params, "TZID", [zone.to_string()]);
            }
        }
    }
    Property {
        name: name.to_string(),
        params,
        value: Value::Text(value),
    }
}

/// `Ann Lee <ann@example.com>`, or an address alone.
fn person(name: &str, text: &str) -> Property {
    let text = text.trim();
    let named = text.strip_suffix('>').and_then(|rest| rest.split_once('<'));
    let (common, mail) = match named {
        Some((common, mail)) => (common.trim(), mail.trim()),
        None => ("", text),
    };
    let mail = match mail.contains(':') {
        true => mail.to_string(),
        false => format!("mailto:{mail}"),
    };
    let mut property = property(name, mail);
    if !common.is_empty() {
        add_param(&mut property.params, "CN", [common.to_string()]);
    }
    property
}

/// The component a row is; `number` counts the rows from 1.
fn component_of_row(row: &Row<'_>, number: u64) -> Result<Component, ConvertError> {
    let cell = |column: usize| row.cells[column];
    let task = match cell(TYPE).trim().to_ascii_lowercase().as_str() {
        "" | "event" | "vevent" => false,
        "to-do" | "todo" | "task" | "vtodo" => true,
        _ => return Err(row.bad(TYPE, "Event or To-do")),
    };
    let all_day = matches!(
        cell(ALL_DAY).trim().to_ascii_lowercase().as_str(),
        "true" | "yes" | "1"
    );
    let start = row.moment(START_DATE, START_TIME, None, all_day)?;
    let zone = cell(TIME_ZONE).trim();
    let mut properties = Vec::new();
    let uid = match cell(UID) {
        "" => {
            let all: Vec<u8> = row.cells.join("\u{1f}").into_bytes();
            format!("{number}-{:08x}@sublime", crc32(&all))
        }
        uid => uid.to_string(),
    };
    properties.push(property("UID", uid));
    let due = row.moment(DUE_DATE, DUE_TIME, start.map(|start| start.days), false)?;
    let stamp = start.or(due).map_or(0, |moment| moment.days);
    properties.push(date_property(
        "DTSTAMP",
        Moment {
            days: stamp,
            seconds: Some(0),
            utc: true,
        },
        "UTC",
    ));
    // `DTSTAMP` is a date-time, never `VALUE=DATE`.
    if let Some(start) = start {
        properties.push(date_property("DTSTART", start, zone));
    } else if !task {
        return Err(row.bad(START_DATE, "a date (every event needs one)"));
    }
    if task {
        if let Some(due) = due {
            properties.push(date_property("DUE", due, zone));
        }
    } else if let Some(start) = start {
        let mut end = row.moment(
            END_DATE,
            END_TIME,
            Some(start.days),
            start.seconds.is_none(),
        )?;
        if start.seconds.is_none() {
            let last = end.map_or(start.days, |end| end.days.max(start.days));
            end = Some(Moment {
                days: last + 1,
                ..start
            });
        } else if let Some(end) = &mut end {
            // An end date alone ends at the start's time of day.
            end.seconds = end.seconds.or(start.seconds);
        }
        if let Some(end) = end {
            properties.push(date_property("DTEND", end, zone));
        }
    }
    for (column, name) in [
        (SUBJECT, "SUMMARY"),
        (LOCATION, "LOCATION"),
        (DESCRIPTION, "DESCRIPTION"),
        (URL, "URL"),
        (RULE, "RRULE"),
    ] {
        if !cell(column).is_empty() {
            properties.push(property(name, cell(column)));
        }
    }
    if !cell(CATEGORIES).is_empty() {
        properties.push(Property {
            name: "CATEGORIES".to_string(),
            params: Params::new(),
            value: Value::List(cell(CATEGORIES).split(';').map(str::to_string).collect()),
        });
    }
    if !cell(STATUS).trim().is_empty() {
        let status = cell(STATUS).trim().to_ascii_uppercase().replace(' ', "-");
        properties.push(property("STATUS", status));
    }
    if !cell(PRIORITY).trim().is_empty() {
        let priority = digits(cell(PRIORITY).trim())
            .filter(|priority| *priority <= 9)
            .ok_or_else(|| row.bad(PRIORITY, "a priority from 0 to 9"))?;
        properties.push(property("PRIORITY", priority.to_string()));
    }
    if !cell(ORGANIZER).trim().is_empty() {
        properties.push(person("ORGANIZER", cell(ORGANIZER)));
    }
    for attendee in cell(ATTENDEES).split(';') {
        if !attendee.trim().is_empty() {
            properties.push(person("ATTENDEE", attendee));
        }
    }
    let mut components = Vec::new();
    if !cell(REMINDER).trim().is_empty() {
        let minutes = digits(cell(REMINDER).trim())
            .ok_or_else(|| row.bad(REMINDER, "a number of minutes"))?;
        let subject = match cell(SUBJECT) {
            "" => "Reminder",
            subject => subject,
        };
        components.push(Component {
            name: "VALARM".to_string(),
            properties: vec![
                property("ACTION", "DISPLAY"),
                property("DESCRIPTION", subject),
                property("TRIGGER", format!("-PT{minutes}M")),
            ],
            components: Vec::new(),
        });
    }
    let name = if task { "VTODO" } else { "VEVENT" };
    Ok(Component {
        name: name.to_string(),
        properties,
        components,
    })
}

impl ToIcs {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: self.from,
            to: &formats::ICS,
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
    ) -> Result<Component, ConvertError> {
        let mut rest = None;
        let (delimiter, input) =
            crate::converters::input::delimited_input(input, delimiter, context, &mut rest)?;
        let mut input = input;
        let mut reader = CsvReader::with_delimiter(&mut input as &mut dyn std::io::Read, delimiter);
        let mut record = Record::new();
        let mut calendar = Component {
            name: "VCALENDAR".to_string(),
            properties: vec![
                property("VERSION", "2.0"),
                property("PRODID", "-//Sublime//sublime//EN"),
            ],
            components: Vec::new(),
        };
        if !reader.read_record(&mut record)? {
            return Ok(calendar);
        }
        let names: Vec<String> = record.fields().map(str::to_string).collect();
        let columns: Vec<Option<usize>> = record.fields().map(column_of).collect();
        let private = names
            .iter()
            .position(|name| name.trim().eq_ignore_ascii_case("private"));
        let needed = [SUBJECT, START_DATE, DUE_DATE];
        if !needed.iter().any(|column| columns.contains(&Some(*column))) {
            return Err(unsupported(
                "the header names no calendar column (Subject, Start Date, ...)",
            ));
        }
        let mut used = vec![false; columns.len()];
        let mut budget = limits::Budget::default();
        let mut number = 0;
        let mut zoned = false;
        while reader.read_record(&mut record)? {
            if record.fields().all(str::is_empty) {
                continue;
            }
            number += 1;
            let size: usize = record.fields().map(str::len).sum();
            budget
                .take(size as u64 + 1024)
                .map_err(std::io::Error::from)?;
            let mut row = Row {
                cells: [""; COLUMNS.len()],
                line: record.line(),
            };
            for (at, value) in record.fields().enumerate() {
                if let Some(used) = used.get_mut(at) {
                    *used |= !value.is_empty();
                }
                if let Some(Some(column)) = columns.get(at) {
                    row.cells[*column] = value;
                }
            }
            let mut component = component_of_row(&row, number)?;
            let is_private = private
                .and_then(|at| record.field(at))
                .is_some_and(|value| value.eq_ignore_ascii_case("true"));
            if is_private {
                component.properties.push(property("CLASS", "PRIVATE"));
            }
            zoned |= component
                .properties
                .iter()
                .any(|property| param(&property.params, "TZID").is_some());
            calendar.components.push(component);
        }
        if zoned {
            context.warning(
                "times name their zone by TZID with no VTIMEZONE definition; calendar apps know the IANA names (Europe/Paris)",
            );
        }
        for (at, (column, used)) in columns.iter().zip(used).enumerate() {
            if used && column.is_none() && Some(at) != private {
                let description = format!("the column '{}' has no iCalendar property", names[at]);
                context.loss(self.name, Location::default(), description);
            }
        }
        Ok(calendar)
    }
}

impl Converter for ToIcs {
    fn convert(
        &self,
        input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let calendars = match self.delimiter {
            Some(delimiter) => vec![self.read_rows(input, delimiter, context)?],
            None => {
                let tree = json::parse(input)?;
                let mut depth = Depth::default();
                match tree.data(tree.root) {
                    Data::Array(_) => tree
                        .children(tree.root)
                        .map(|node| component_of(&tree, node, &mut depth))
                        .collect::<Result<_, _>>()?,
                    _ => vec![component_of(&tree, tree.root, &mut depth)?],
                }
            }
        };
        let mut notes = Vec::new();
        for calendar in &calendars {
            let mut text = String::new();
            ical::write(&mut text, calendar, &mut notes);
            output.write_all(text.as_bytes())?;
        }
        output.flush()?;
        for note in notes {
            context.loss(self.name, Location::default(), note);
        }
        Ok(())
    }
}
