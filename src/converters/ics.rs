//! iCalendar to and from CSV or TSV: a row an event or to-do, under the
//! headers Google Calendar's and Outlook's imports name, then a few of our
//! own for what those have none for.

use std::io::Write;

use crate::converter::{ConvertError, Location};
use crate::converters::properties::{
    Lost, PropertyRows, Rows, date, param, params, row_date, write_row,
};
use crate::event::Context;
use crate::format::formats;
use crate::io::contentline::{
    Property, Writer, joined, property, push_escaped, push_param_value, scalar,
};
use crate::io::csv::CsvWriter;
use crate::io::ical::ICALENDAR;
use crate::io::words::{
    add, add_after, cut, digits, lookup, owned, pieces, position, put, same, trim,
};
use crate::io::zip::crc32;
use crate::value::Tree;
use crate::value::time::civil_from_days;

const WRITTEN_NOTE: &str = "a row an event or to-do, in the columns Google Calendar and Outlook import: subject, dates, times, one reminder, organizer, attendees, categories, description, location, priority, and privacy, then type, due date, time zone, status, URL, recurrence rule, UID, and the dates a repeating event leaves out, adds, or replaces; time zone definitions, other components, other alarms, other properties, and most parameters are dropped";
const READ_NOTE: &str = "an event or to-do a row, from the columns ics-to-csv writes, Google Calendar's or Outlook's; other columns are dropped";

const WRITTEN: PropertyRows = PropertyRows {
    name: "ics-to-csv",
    from: &formats::ICS,
    to: &formats::CSV,
    rows: Rows::Written,
    dialect: &ICALENDAR,
    delimiter: b',',
    note: WRITTEN_NOTE,
};

const READ: PropertyRows = PropertyRows {
    name: "csv-to-ics",
    from: &formats::CSV,
    to: &formats::ICS,
    rows: Rows::Read,
    dialect: &ICALENDAR,
    delimiter: b',',
    note: READ_NOTE,
};

pub static ICS_TO_CSV: PropertyRows = WRITTEN;

pub static ICS_TO_TSV: PropertyRows = PropertyRows {
    name: "ics-to-tsv",
    to: &formats::TSV,
    delimiter: b'\t',
    ..WRITTEN
};

pub static CSV_TO_ICS: PropertyRows = READ;

pub static TSV_TO_ICS: PropertyRows = PropertyRows {
    name: "tsv-to-ics",
    from: &formats::TSV,
    delimiter: b'\t',
    ..READ
};

/// `Subject` to `Private` are Google Calendar's or Outlook's.
const COLUMNS: [&str; 28] = [
    "Subject",
    "Start Date",
    "Start Time",
    "End Date",
    "End Time",
    "All Day Event",
    "Reminder on/off",
    "Reminder Date",
    "Reminder Time",
    "Meeting Organizer",
    "Required Attendees",
    "Optional Attendees",
    "Categories",
    "Description",
    "Location",
    "Priority",
    "Private",
    "Type",
    "Due Date",
    "Due Time",
    "Time Zone",
    "Status",
    "URL",
    "Recurrence Rule",
    "UID",
    "Exception Dates",
    "Recurrence Dates",
    "Recurrence ID",
];
const SUBJECT: usize = 0;
const START: usize = 1;
const END: usize = 3;
const ALL_DAY: usize = 5;
const REMINDER_ON: usize = 6;
const REMINDER: usize = 7;
const ORGANIZER: usize = 9;
const REQUIRED: usize = 10;
const OPTIONAL: usize = 11;
const CATEGORIES: usize = 12;
const DESCRIPTION: usize = 13;
const LOCATION: usize = 14;
const PRIORITY: usize = 15;
const PRIVATE: usize = 16;
const TYPE: usize = 17;
const DUE: usize = 18;
const TIME_ZONE: usize = 20;
const STATUS: usize = 21;
const URL: usize = 22;
const RULE: usize = 23;
const UID: usize = 24;
const LEFT_OUT: usize = 25;
const ADDED: usize = 26;
const REPLACED: usize = 27;

/// The properties that have a column.
const PROPERTIES: [(&str, u8); 18] = [
    ("SUMMARY", SUBJECT as u8),
    ("LOCATION", LOCATION as u8),
    ("DESCRIPTION", DESCRIPTION as u8),
    ("CATEGORIES", CATEGORIES as u8),
    ("STATUS", STATUS as u8),
    ("PRIORITY", PRIORITY as u8),
    ("URL", URL as u8),
    ("RRULE", RULE as u8),
    ("UID", UID as u8),
    ("CLASS", PRIVATE as u8),
    ("ORGANIZER", ORGANIZER as u8),
    ("ATTENDEE", REQUIRED as u8),
    ("DTSTART", START as u8),
    ("DTEND", END as u8),
    ("DUE", DUE as u8),
    ("EXDATE", LEFT_OUT as u8),
    ("RDATE", ADDED as u8),
    ("RECURRENCE-ID", REPLACED as u8),
];

const DAY: i64 = 86_400;
/// The first second after the year 9999, the last a date is read of.
const LAST: i64 = 253_402_300_800;

/// A date, and a time of day when there is one, from `20240131` or
/// `20240131T133000[Z]`.
#[derive(Clone, Copy, PartialEq)]
struct Moment {
    /// Seconds since 1970 where it is; a date's midnight.
    seconds: i64,
    timed: bool,
}

fn clock(hour: u32, minute: u32, second: u32) -> Option<i64> {
    // A leap second is the one before it.
    (hour < 24 && minute < 60 && second <= 60)
        .then(|| i64::from(hour * 3600 + minute * 60 + second.min(59)))
}

/// The moment a value says, and whether it is in UTC.
#[inline(never)]
fn moment(value: &str) -> Option<(Moment, bool)> {
    let value = trim(value);
    if !value.is_ascii() {
        return None;
    }
    let (day, time) = cut(value, "T").unwrap_or((value, ""));
    if day.len() != 8 {
        return None;
    }
    let days = date(digits(&day[..4])?, digits(&day[4..6])?, digits(&day[6..])?)?;
    let (time, utc) = match time.strip_suffix('Z') {
        Some(time) => (time, true),
        None => (time, false),
    };
    let timed = value.len() > 8;
    let mut seconds = days * DAY;
    if timed {
        if time.len() != 6 {
            return None;
        }
        seconds += clock(
            digits(&time[..2])?,
            digits(&time[2..4])?,
            digits(&time[4..])?,
        )?;
    }
    Some((Moment { seconds, timed }, utc))
}

/// Writes `01/31/2024` and `1:30 PM` to `cells`: Google Calendar's forms.
#[inline(never)]
fn show(cells: &mut [String], column: usize, moment: Moment) {
    let (year, month, day) = civil_from_days(moment.seconds.div_euclid(DAY));
    cells[column] = format!("{month:02}/{day:02}/{year:04}");
    if !moment.timed {
        return;
    }
    let time = moment.seconds.rem_euclid(DAY);
    let hour = time / 3600;
    let mut text = format!("{}:{:02}", (hour + 11) % 12 + 1, time / 60 % 60);
    if time % 60 != 0 {
        add(&mut text, &format!(":{:02}", time % 60));
    }
    add(&mut text, if hour < 12 { " AM" } else { " PM" });
    cells[column + 1] = text;
}

/// One time of a repeating event: a date it leaves out or adds, or the one
/// that a row replaces.
struct Occurrence {
    column: usize,
    moment: Moment,
    /// An added one may have an end of its own.
    end: Option<Moment>,
    /// The name of its time zone; empty for local time and for a date.
    zone: String,
}

/// What a cell says for local time where the row's zone is another.
const FLOATING: &str = "floating";

impl Occurrence {
    /// Reads `20240131T133000`, or with an end `20240131T133000/PT1H`.
    fn read(column: usize, value: &str, zone: &str) -> Option<Occurrence> {
        let (start, end) = match cut(value, "/") {
            Some((start, end)) if column == ADDED => (start, Some(end)),
            _ => (value, None),
        };
        let (moment, utc) = moment(start)?;
        let end = match end {
            None => None,
            Some(length) if length.contains('P') => {
                let length = duration(length).filter(|seconds| *seconds >= 0)?;
                Some(after(moment, length)).filter(|end| end.seconds < LAST)
            }
            Some(end) => Some(self::moment(end)?.0),
        };
        if value.contains('/') && !end.is_some_and(|end| end.timed && moment.timed) {
            return None;
        }
        let zone = match (moment.timed, utc) {
            (false, _) => "",
            (true, true) => "UTC",
            (true, false) => zone,
        };
        Some(Occurrence {
            column,
            moment,
            end,
            zone: owned(zone),
        })
    }

    /// `01/31/2024 1:30 PM`, `... to 01/31/2024 2:30 PM`, and the time zone
    /// when it is not the row's.
    fn show(&self, row_zone: &str, lost: &mut Lost) -> String {
        let mut text = String::new();
        for moment in [Some(self.moment), self.end].into_iter().flatten() {
            let mut cells = [String::new(), String::new()];
            show(&mut cells, 0, moment);
            add_after(&mut text, " to ", &cells[0]);
            if moment.timed {
                put(&mut text, ' ');
                add(&mut text, &cells[1]);
            }
        }
        if self.moment.timed && self.zone != row_zone {
            put(&mut text, ' ');
            // `;` parts the dates of a cell.
            if self.zone.contains(';') {
                lost.note("a ; in a time zone (a comma now)");
            }
            match self.zone.as_str() {
                "" => add(&mut text, FLOATING),
                zone => add(&mut text, &pieces(zone, ";").join(",")),
            }
        }
        text
    }

    /// Reads what `show` writes, and dates and times in the other forms a
    /// row may have them.
    fn from_cell(column: usize, text: &str, row_zone: &str) -> Option<Occurrence> {
        // A zone's name may have a ` to ` of its own: a date follows ours.
        let parted = text.match_indices(" to ").find_map(|(at, word)| {
            let end = dated(&text[at + word.len()..])?;
            Some((&text[..at], end))
        });
        let (start, end) = match parted {
            Some((start, end)) if column == ADDED => (start, Some(end)),
            Some(_) => return None,
            None => (text, None),
        };
        let (moment, start_zone) = dated(start)?;
        let (end, end_zone) = match end {
            Some((end, zone)) if end.timed && moment.timed && end.seconds >= moment.seconds => {
                (Some(end), zone)
            }
            Some(_) => return None,
            None => (None, ""),
        };
        // One zone holds for both.
        let zone = match (start_zone, end_zone) {
            ("", "") if moment.timed => row_zone,
            ("", zone) | (zone, "") => zone,
            (one, other) if same(one, other) => one,
            _ => return None,
        };
        Some(Occurrence {
            column,
            moment,
            end,
            zone: owned(if same(zone, FLOATING) { "" } else { zone }),
        })
    }
}

/// `01/31/2024`, or with a time, or with a time and a zone.
fn dated(text: &str) -> Option<(Moment, &str)> {
    let (day, rest) = cut(trim(text), " ").unwrap_or((trim(text), ""));
    let mut seconds = row_date(day)? * DAY;
    let rest = trim(rest);
    if rest.is_empty() {
        let timed = false;
        return Some((Moment { seconds, timed }, ""));
    }
    let (time, zone) = cut(rest, " ").unwrap_or((rest, ""));
    let (half, after_half) = cut(trim(zone), " ").unwrap_or((trim(zone), ""));
    let (time, zone) = match position(&["am", "pm"], half) {
        Some(_) => (format!("{time} {half}"), after_half),
        None => (owned(time), zone),
    };
    seconds += row_time(&time)?;
    let timed = true;
    Some((Moment { seconds, timed }, trim(zone)))
}

/// The seconds a `DURATION` is, its sign with it: `-P1DT2H`, `P2W`.
fn duration(value: &str) -> Option<i64> {
    let value = trim(value);
    let (sign, rest) = match value.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, value.strip_prefix('+').unwrap_or(value)),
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
    let seconds = match start.timed {
        true => seconds,
        // Whole days after a date.
        false => seconds / DAY * DAY,
    };
    Moment {
        seconds: start.seconds + seconds,
        ..start
    }
}

/// What Outlook writes for a person it has only the name of.
const NO_ADDRESS: &str = "invalid:nomail";

/// `Ann Lee <ann@example.com>` from an organizer or attendee.
fn address(value: &str, name: &str) -> String {
    let value = match value.get(..7) {
        Some(scheme) if same(scheme, "mailto:") => &value[7..],
        _ => value,
    };
    match name {
        name if value == NO_ADDRESS => owned(name),
        "" => owned(value),
        name => format!("{name} <{value}>"),
    }
}

/// Writes the rows of the calendars, and says once that a table's times are
/// read where the calendar app is.
pub fn write_rows(
    tree: &Tree,
    writer: &mut CsvWriter<&mut dyn Write>,
    lost: &mut Lost,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let mut cells: Vec<String> = COLUMNS.iter().map(|name| name.to_string()).collect();
    write_row(writer, &cells)?;
    let mut zoned = false;
    for calendar in tree.children(tree.root) {
        let kind = component_name(tree, calendar);
        if kind != "VCALENDAR" {
            zoned |= write_component(tree, calendar, &mut cells, writer, lost)?;
            continue;
        }
        for node in children(tree, calendar, "properties") {
            let Some(property) = property(tree, node) else {
                continue;
            };
            let value = scalar(tree, property.value);
            let plain = matches!(property.name, "VERSION" | "PRODID")
                || (property.name == "CALSCALE" && same(value, "gregorian"));
            if !plain {
                lost.note_of("calendar", property.name);
            }
        }
        for component in children(tree, calendar, "components") {
            zoned |= write_component(tree, component, &mut cells, writer, lost)?;
        }
    }
    if zoned {
        context.warning(
            "times are as each event's Time Zone has them; Google Calendar and Outlook read a table's times in their own zone",
        );
    }
    Ok(())
}

#[inline(never)]
fn component_name(tree: &Tree, node: u32) -> &str {
    tree.find_member(node, "component")
        .map_or("", |name| scalar(tree, name))
}

fn children<'a>(tree: &'a Tree, node: u32, name: &str) -> impl Iterator<Item = u32> + 'a {
    let array = tree.find_member(node, name);
    array.into_iter().flat_map(|array| tree.children(array))
}

/// Writes an event's or to-do's row; whether it names a time zone.
#[inline(never)]
fn write_component(
    tree: &Tree,
    component: u32,
    cells: &mut [String],
    writer: &mut CsvWriter<&mut dyn Write>,
    lost: &mut Lost,
) -> Result<bool, ConvertError> {
    let kind = component_name(tree, component);
    let task = kind == "VTODO";
    if !task && kind != "VEVENT" {
        match kind {
            "VTIMEZONE" => lost.note("time zone definitions"),
            other => lost.note(&format!("{other} components")),
        }
        return Ok(false);
    }
    for cell in cells.iter_mut() {
        cell.clear();
    }
    // The start, the end, and when a to-do is due.
    let mut moments: [Option<Moment>; 3] = [None; 3];
    let mut length: Option<i64> = None;
    let mut occurrences = Vec::new();
    for node in children(tree, component, "properties") {
        if let Some(property) = property(tree, node) {
            if let Some(column) = occurrence_column(property.name) {
                read_occurrences(tree, &property, column, &mut occurrences, lost);
                continue;
            }
            read_property(tree, &property, cells, &mut moments, &mut length, lost);
        }
    }
    let [start, mut end, mut due] = moments;
    let whole = start.is_some_and(|start| !start.timed);
    let last = start
        .zip(length)
        .map(|(start, length)| after(start, length));
    if task {
        due = due.or(last);
    } else {
        // An all-day event with no end is its one day.
        end = end
            .or(last)
            .or(start.filter(|_| whole).map(|start| after(start, DAY)));
        add(&mut cells[ALL_DAY], if whole { "True" } else { "False" });
        if cells[PRIVATE].is_empty() {
            add(&mut cells[PRIVATE], "False");
        }
    }
    add(&mut cells[TYPE], if task { "To-do" } else { "Event" });
    for alarm in children(tree, component, "components") {
        let kind = component_name(tree, alarm);
        if kind != "VALARM" {
            lost.note(&format!("{kind} components"));
            continue;
        }
        match reminder(tree, alarm, start, end.or(due)) {
            Some(moment) if cells[REMINDER].is_empty() => show(cells, REMINDER, moment),
            _ => lost.note("an alarm"),
        }
    }
    if !task {
        let on = !cells[REMINDER].is_empty();
        add(&mut cells[REMINDER_ON], if on { "True" } else { "False" });
    }
    // An all-day end is the day after the last; a row names the last.
    if let (Some(start), Some(end)) = (start, &mut end) {
        if !end.timed && end.seconds > start.seconds {
            end.seconds -= DAY;
        }
    }
    for (column, moment) in [(START, start), (END, end), (DUE, due)] {
        if let Some(moment) = moment {
            show(cells, column, moment);
        }
    }
    // Once the row's zone is known, whatever the properties' order.
    for occurrence in &occurrences {
        let text = occurrence.show(&cells[TIME_ZONE], lost);
        add_after(&mut cells[occurrence.column], "; ", &text);
    }
    write_row(writer, cells)?;
    Ok(!cells[TIME_ZONE].is_empty())
}

fn occurrence_column(name: &str) -> Option<usize> {
    let column = usize::from(lookup(&PROPERTIES, name)?);
    (column >= LEFT_OUT).then_some(column)
}

/// Reads an `EXDATE`, `RDATE` or `RECURRENCE-ID`.
#[inline(never)]
fn read_occurrences(
    tree: &Tree,
    property: &Property<'_>,
    column: usize,
    occurrences: &mut Vec<Occurrence>,
    lost: &mut Lost,
) {
    let name = property.name;
    let value = joined(tree, property.value, &[","]);
    let params = params(tree, property);
    let zone = param(&params, "TZID");
    for piece in pieces(&value, ",") {
        if trim(piece).is_empty() {
            continue;
        }
        if column == REPLACED && occurrences.iter().any(|known| known.column == column) {
            return lost.note_of("a further", name);
        }
        match Occurrence::read(column, trim(piece), zone) {
            Some(occurrence) => occurrences.push(occurrence),
            None => lost.note(&format!("a date of {name} that is not one")),
        }
    }
    report_params(&params, &["TZID", "VALUE"], name, lost);
}

fn report_params(params: &[(String, String)], held: &[&str], name: &str, lost: &mut Lost) {
    for (param, _) in params {
        if !held.contains(&param.as_str()) {
            lost.note(&format!("the {param} parameter of {name}"));
        }
    }
}

/// When an alarm goes off, if it says so by the start or the end.
#[inline(never)]
fn reminder(tree: &Tree, alarm: u32, start: Option<Moment>, end: Option<Moment>) -> Option<Moment> {
    let trigger = children(tree, alarm, "properties")
        .filter_map(|node| property(tree, node))
        .find(|property| property.name == "TRIGGER")?;
    let params = params(tree, &trigger);
    let base = match same(param(&params, "RELATED"), "end") {
        true => end,
        false => start,
    }?;
    let seconds = duration(scalar(tree, trigger.value))?;
    Some(Moment {
        seconds: base.seconds + seconds,
        timed: true,
    })
}

#[inline(never)]
fn read_property(
    tree: &Tree,
    property: &Property<'_>,
    cells: &mut [String],
    moments: &mut [Option<Moment>; 3],
    length: &mut Option<i64>,
    lost: &mut Lost,
) {
    let name = property.name;
    let value = joined(tree, property.value, &[";"]);
    let params = params(tree, property);
    let mut held: &[&str] = &["VALUE"];
    let column = match name {
        "ATTENDEE" if same(param(&params, "ROLE"), "opt-participant") => OPTIONAL,
        "DURATION" => {
            *length = duration(&value).filter(|seconds| *seconds >= 0);
            if length.is_none() {
                lost.note("a DURATION that is not one");
            }
            return;
        }
        name => match lookup(&PROPERTIES, name) {
            Some(column) => usize::from(column),
            None => return lost.note(name),
        },
    };
    match column {
        START | END | DUE => {
            let Some((moment, utc)) = moment(&value) else {
                return lost.note(&format!("a {name} that is not a date"));
            };
            let slot = &mut moments[match column {
                START => 0,
                END => 1,
                _ => 2,
            }];
            if slot.is_some() {
                return lost.note_of("a further", name);
            }
            *slot = Some(moment);
            held = &["TZID", "VALUE"];
            let zone = if utc { "UTC" } else { param(&params, "TZID") };
            let named = moments.iter().flatten().filter(|moment| moment.timed);
            if moment.timed && named.count() == 1 {
                cells[TIME_ZONE] = owned(zone);
            } else if moment.timed && cells[TIME_ZONE] != zone {
                lost.note("a second time zone (the time is kept as written)");
            }
        }
        ORGANIZER | REQUIRED | OPTIONAL => {
            held = &["CN", "ROLE"];
            let role = param(&params, "ROLE");
            if !role.is_empty() && position(&["req-participant", "opt-participant"], role).is_none()
            {
                lost.note(&format!("the role {role}"));
            }
            // `;` parts the people of a cell.
            let mut common = param(&params, "CN").to_string();
            if pieces(&common, ";").len() > 1 {
                lost.note("a ; in a name (a comma now)");
                common = pieces(&common, ";").join(",");
            }
            if column == ORGANIZER && !cells[column].is_empty() {
                return lost.note_of("a further", name);
            }
            add_after(&mut cells[column], "; ", &address(&value, &common));
        }
        PRIVATE => {
            let secret = !same(&value, "public");
            if secret && !same(&value, "private") {
                lost.note_of("the CLASS", &value);
            }
            cells[column] = owned(if secret { "True" } else { "False" });
        }
        _ if value.is_empty() => {}
        CATEGORIES => add_after(&mut cells[column], ";", &value),
        _ if !cells[column].is_empty() => return lost.note_of("a further", name),
        _ => cells[column] = value,
    }
    report_params(&params, held, name, lost);
}

/// The column a header names, in any case; plain words for some too.
pub fn column_of(header: &str) -> Option<u16> {
    if let Some(column) = position(&COLUMNS, header) {
        return Some(column as u16);
    }
    let alias = lookup(
        &[
            ("title", SUBJECT as u8),
            ("summary", SUBJECT as u8),
            ("all day", ALL_DAY as u8),
            ("timezone", TIME_ZONE as u8),
            ("notes", DESCRIPTION as u8),
            ("organizer", ORGANIZER as u8),
            ("attendees", REQUIRED as u8),
            ("exdate", LEFT_OUT as u8),
            ("rdate", ADDED as u8),
            ("recurrence-id", REPLACED as u8),
        ],
        header,
    );
    alias.map(u16::from)
}

/// `13:30`, `13:30:05`, `1:30 PM`.
fn row_time(cell: &str) -> Option<i64> {
    let cell = trim(cell).to_ascii_uppercase();
    let (cell, half) = match (cell.strip_suffix("AM"), cell.strip_suffix("PM")) {
        (Some(rest), _) => (rest.trim_end(), Some(0)),
        (_, Some(rest)) => (rest.trim_end(), Some(12)),
        _ => (cell.as_str(), None),
    };
    let (hour, minute, second) = match pieces(cell, ":").as_slice() {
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
        let shown: String = self.cells[column].chars().take(40).collect();
        ConvertError::Malformed {
            location: Location {
                line: self.line,
                column: 0,
            },
            message: format!("'{shown}' in {} is not {what}", COLUMNS[column]),
        }
    }

    fn yes(&self, column: usize) -> bool {
        position(&["true", "yes", "1", "on"], self.cells[column]).is_some()
    }

    /// The date and time of the columns from `column`, the date `fallback`'s
    /// when only the time is given.
    fn moment(
        &self,
        column: usize,
        fallback: Option<Moment>,
    ) -> Result<Option<Moment>, ConvertError> {
        let day = self.cells[column];
        let time = self.cells[column + 1];
        let mut start = match (day, fallback) {
            ("", Some(start)) if !time.is_empty() => start.seconds - start.seconds.rem_euclid(DAY),
            ("", _) => return Ok(None),
            _ => row_date(day).ok_or_else(|| self.bad(column, "a date"))? * DAY,
        };
        if !time.is_empty() {
            start += row_time(time).ok_or_else(|| self.bad(column + 1, "a time"))?;
        }
        Ok(Some(Moment {
            seconds: start,
            timed: !time.is_empty(),
        }))
    }
}

impl Row<'_> {
    /// The dates of a cell, parted by `;`.
    #[inline(never)]
    fn occurrences(&self, column: usize) -> Result<Vec<Occurrence>, ConvertError> {
        let mut occurrences = Vec::new();
        for text in pieces(self.cells[column], ";") {
            if trim(text).is_empty() {
                continue;
            }
            let read = Occurrence::from_cell(column, trim(text), self.cells[TIME_ZONE]);
            occurrences.push(read.ok_or_else(|| {
                self.bad(column, "dates, each with or without a time, parted by ;")
            })?);
        }
        if column == REPLACED && occurrences.len() > 1 {
            return Err(self.bad(column, "one date"));
        }
        Ok(occurrences)
    }
}

/// Writes dates as few properties: a run of one kind and zone is one.
#[inline(never)]
fn write_occurrences(writer: &mut Writer, name: &str, occurrences: &[Occurrence]) {
    let mut line = (String::new(), String::new());
    let mut zone = "";
    for occurrence in occurrences {
        let (params, mut value) = moment_parts(occurrence.moment, &occurrence.zone);
        let mut head = format!("{name}{params}");
        if let Some(end) = occurrence.end {
            head = format!("{name};VALUE=PERIOD{params}");
            put(&mut value, '/');
            add(&mut value, &moment_parts(end, &occurrence.zone).1);
        }
        // UTC and local time have one head, and are kept apart all the same.
        if line.0 == head && zone == occurrence.zone {
            put(&mut line.1, ',');
            add(&mut line.1, &value);
            continue;
        }
        if !line.0.is_empty() {
            writer.raw(&line.0, &line.1);
        }
        line = (head, value);
        zone = &occurrence.zone;
    }
    if !line.0.is_empty() {
        writer.raw(&line.0, &line.1);
    }
}

fn write_moment(writer: &mut Writer, name: &str, moment: Moment, zone: &str) {
    let (params, value) = moment_parts(moment, zone);
    writer.raw(&format!("{name}{params}"), &value);
}

/// A moment's parameters, each after a `;`, and its value.
#[inline(never)]
fn moment_parts(moment: Moment, zone: &str) -> (String, String) {
    let (year, month, day) = civil_from_days(moment.seconds.div_euclid(DAY));
    let mut value = format!("{year:04}{month:02}{day:02}");
    let mut head = String::new();
    if !moment.timed {
        add(&mut head, ";VALUE=DATE");
    } else {
        let time = moment.seconds.rem_euclid(DAY);
        add(
            &mut value,
            &format!("T{:02}{:02}{:02}", time / 3600, time / 60 % 60, time % 60),
        );
        if same(zone, "UTC") {
            put(&mut value, 'Z');
        } else if !zone.is_empty() {
            add(&mut head, ";TZID=");
            push_param_value(&mut head, zone);
        }
    }
    (head, value)
}

/// `Ann Lee <ann@example.com>`, or an address or a name alone.
#[inline(never)]
fn write_person(writer: &mut Writer, head: &str, text: &str) {
    let named = text.strip_suffix('>').and_then(|rest| cut(rest, "<"));
    let (common, mail) = match named {
        Some(parts) => parts,
        None if text.contains(['@', ':']) => ("", text),
        None => (text, NO_ADDRESS),
    };
    let mut head = owned(head);
    if !trim(common).is_empty() {
        add(&mut head, ";CN=");
        push_param_value(&mut head, trim(common));
    }
    let mail = trim(mail);
    match mail.contains(':') {
        true => writer.raw(&head, mail),
        false => writer.raw(&head, &format!("mailto:{mail}")),
    }
}

/// Writes the event or to-do a row is, `number` counting the rows from 1;
/// whether its times name a zone.
pub fn write_event(
    cells: &[(u16, &str)],
    line: u64,
    number: u64,
    writer: &mut Writer,
) -> Result<bool, ConvertError> {
    let mut row = Row {
        cells: [""; COLUMNS.len()],
        line,
    };
    let mut whole = String::new();
    for (column, cell) in cells {
        let column = usize::from(*column);
        let text = matches!(column, SUBJECT | DESCRIPTION | LOCATION | UID);
        row.cells[column] = if text { cell } else { trim(cell) };
        add(&mut whole, cell);
        put(&mut whole, '\u{1f}');
    }
    let kinds = ["", "event", "vevent", "to-do", "todo", "task", "vtodo"];
    let kind = position(&kinds, row.cells[TYPE]);
    let task = kind.ok_or_else(|| row.bad(TYPE, "Event or To-do"))? > 2;
    let mut start = row.moment(START, None)?;
    if row.yes(ALL_DAY) {
        if let Some(start) = &mut start {
            start.seconds -= start.seconds.rem_euclid(DAY);
            start.timed = false;
        }
    }
    if start.is_none() && !task {
        return Err(row.bad(START, "a date (every event needs one)"));
    }
    let due = row.moment(DUE, start)?;
    let mut end = row.moment(END, start)?;
    if let Some(start) = start {
        if !start.timed {
            let mut last = end.map_or(start.seconds, |end| end.seconds);
            // Outlook's end is the midnight after the last day.
            if end.is_some_and(|end| end.timed) && last > start.seconds && last % DAY == 0 {
                last -= DAY;
            }
            end = Some(Moment {
                seconds: last - last.rem_euclid(DAY) + DAY,
                timed: false,
            });
        } else if let Some(end) = end.as_mut().filter(|end| !end.timed) {
            // An end date alone ends at the start's time of day.
            end.seconds += start.seconds.rem_euclid(DAY);
            end.timed = true;
        }
        if end.is_some_and(|end| end.seconds < start.seconds + i64::from(!start.timed)) {
            return Err(row.bad(END, "on or after the start"));
        }
    }
    let zone = row.cells[TIME_ZONE];
    let name = if task { "VTODO" } else { "VEVENT" };
    writer.plain(&format!("BEGIN:{name}"));
    match row.cells[UID] {
        "" => {
            let uid = format!("{number}-{:08x}@sublime", crc32(whole.as_bytes()));
            writer.text("UID", &uid);
        }
        uid => writer.text("UID", uid),
    }
    // No clock is read: the same table gives the same file.
    let stamp = start.or(due).map_or(0, |moment| moment.seconds);
    let stamp = Moment {
        seconds: stamp - stamp.rem_euclid(DAY),
        timed: true,
    };
    write_moment(writer, "DTSTAMP", stamp, "UTC");
    let end = if task { None } else { end };
    let due = if task { due } else { None };
    for (name, moment) in [("DTSTART", start), ("DTEND", end), ("DUE", due)] {
        if let Some(moment) = moment {
            write_moment(writer, name, moment, zone);
        }
    }
    for (column, name) in [
        (SUBJECT, "SUMMARY"),
        (LOCATION, "LOCATION"),
        (DESCRIPTION, "DESCRIPTION"),
    ] {
        if !row.cells[column].is_empty() {
            writer.text(name, row.cells[column]);
        }
    }
    for (column, name) in [(URL, "URL"), (RULE, "RRULE")] {
        if !row.cells[column].is_empty() {
            writer.raw(name, row.cells[column]);
        }
    }
    let mut names_zone = false;
    for (column, name) in [
        (REPLACED, "RECURRENCE-ID"),
        (LEFT_OUT, "EXDATE"),
        (ADDED, "RDATE"),
    ] {
        let occurrences = row.occurrences(column)?;
        write_occurrences(writer, name, &occurrences);
        names_zone |= occurrences.iter().any(|occurrence| {
            let zone = &occurrence.zone;
            occurrence.moment.timed && !zone.is_empty() && !same(zone, "UTC")
        });
    }
    if !row.cells[REPLACED].is_empty() && row.cells[UID].is_empty() {
        writer.notes.push(format!(
            "line {line}: a Recurrence ID with no UID names no event to replace a date of"
        ));
    }
    let mut categories = String::new();
    for category in pieces(row.cells[CATEGORIES], ";") {
        if !trim(category).is_empty() {
            add_after(&mut categories, ",", "");
            push_escaped(&mut categories, trim(category));
        }
    }
    if !categories.is_empty() {
        writer.raw("CATEGORIES", &categories);
    }
    if !row.cells[STATUS].is_empty() {
        let status = pieces(&row.cells[STATUS].to_ascii_uppercase(), " ").join("-");
        writer.raw("STATUS", &status);
    }
    let priority = row.cells[PRIORITY];
    if !priority.is_empty() {
        // Outlook's words, by RFC 5545's reading of them.
        let words = position(&["high", "normal", "low"], priority);
        let level = match words {
            Some(word) => word as u32 * 4 + 1,
            None => digits(priority)
                .filter(|level| *level <= 9)
                .ok_or_else(|| row.bad(PRIORITY, "a priority from 0 to 9"))?,
        };
        writer.raw("PRIORITY", &level.to_string());
    }
    if row.yes(PRIVATE) {
        writer.raw("CLASS", "PRIVATE");
    }
    for (column, head) in [
        (ORGANIZER, "ORGANIZER"),
        (REQUIRED, "ATTENDEE"),
        (OPTIONAL, "ATTENDEE;ROLE=OPT-PARTICIPANT"),
    ] {
        for person in pieces(row.cells[column], ";") {
            if !trim(person).is_empty() {
                write_person(writer, head, trim(person));
            }
        }
    }
    let off = position(&["false", "no", "0", "off"], row.cells[REMINDER_ON]).is_some();
    let base = start.or(due);
    let reminder = row.moment(REMINDER, base)?;
    if !off {
        match (reminder, base) {
            (Some(reminder), Some(base)) => {
                let before = base.seconds - reminder.seconds;
                let sign = if before < 0 { "" } else { "-" };
                let related = if start.is_none() { ";RELATED=END" } else { "" };
                let (unit, length) = match before.unsigned_abs() {
                    seconds if seconds % 60 == 0 => ('M', seconds / 60),
                    seconds => ('S', seconds),
                };
                writer.plain("BEGIN:VALARM");
                writer.plain("ACTION:DISPLAY");
                let subject = row.cells[SUBJECT];
                let subject = if subject.is_empty() {
                    "Reminder"
                } else {
                    subject
                };
                writer.text("DESCRIPTION", subject);
                writer.raw(
                    &format!("TRIGGER{related}"),
                    &format!("{sign}PT{length}{unit}"),
                );
                writer.plain("END:VALARM");
            }
            _ if row.yes(REMINDER_ON) => writer
                .notes
                .push(format!("line {line}: a reminder with no date was dropped")),
            _ => {}
        }
    }
    writer.plain(&format!("END:{name}"));
    let timed = [start, end, due]
        .iter()
        .flatten()
        .any(|moment| moment.timed);
    Ok(names_zone || (timed && !zone.is_empty() && !same(zone, "UTC")))
}
