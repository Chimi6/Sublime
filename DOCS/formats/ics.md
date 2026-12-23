# iCalendar

Calendars (RFC 5545), read and written by `src/io/ical`, its content lines
shared with vCard (`src/io/contentline.rs`).

## Reading

Components nest as they are written. `SUMMARY`, `DESCRIPTION`, `LOCATION`,
`COMMENT`, `CONTACT`, `UID`, `TZNAME`, `TZID`, `PRODID` and `RELATED-TO` are
unescaped, `CATEGORIES` and `RESOURCES` split into lists; every other value,
dates, durations and recurrence rules among them, is kept as written.
Recurrences are not expanded. A file with no `VCALENDAR`, with `END`s that do
not match, or that ends inside a component is refused.

## JSON

An array of calendars:

    {"component": "VCALENDAR",
     "properties": [{"name": "VERSION", "value": "2.0"}],
     "components": [{"component": "VEVENT", "properties": [
       {"name": "DTSTART", "params": {"TZID": "Europe/Paris"},
        "value": "20240131T133000"}]}]}

Nothing is lost, and `json-to-ics` writes it back.

## CSV and TSV

A row an event or to-do:

`Type` (`Event` or `To-do`), `Subject`, `Start Date`, `Start Time`,
`End Date`, `End Time`, `All Day Event`, `Due Date`, `Due Time`,
`Time Zone`, `Location`, `Description`, `Categories` (joined by `;`),
`Status`, `Priority`, `Organizer`, `Attendees` (`Name <address>`, joined by
`; `), `URL`, `Recurrence Rule` (as written), `Reminder Minutes`, `UID`.

Dates are `2024-01-31`, times `13:30`, the zone `UTC`, a `TZID`, or empty
for local time. An all-day event's `End Date` is its last day (the file's
`DTEND` is the day after). A `DURATION` becomes an end.

Lost, and reported by name: time zone definitions, other components, a second
alarm or one not set before the start, `EXDATE`, `RDATE`, `RECURRENCE-ID`,
other properties (`DTSTAMP` and the like), parameters other than `TZID` and
`CN`, a second zone on one row (its times are kept as written).

### Importing a table

`csv-to-ics` takes these columns, and Google Calendar's CSV headers
(`Private` too), without case; `Title` or `Summary` for `Subject`. Dates are
`2024-01-31` or month first `1/31/2024`; times `13:30` or `1:30 PM`. An
event needs a `Start Date`; without a `Start Time`, or with
`All Day Event` true, it is all day. A row with no `UID` gets one made from
its content, `DTSTAMP` is the start's date, so the same table gives the same
file. A named time zone is written as `TZID` with no `VTIMEZONE` definition
(there is no zone database here; a warning says so). Other columns are
dropped (reported).

## Writing

CRLF, folded at 75 octets.

Tested in `tests/ics.rs` against the examples of RFC 5545; no other
iCalendar library was available to compare with.
