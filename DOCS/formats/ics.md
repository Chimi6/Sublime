# iCalendar

Calendars (RFC 5545), read into the value tree and written from it by
`src/io/contentline.rs`, the reader and writer vCard shares; `src/io/ical.rs`
names the properties that are text or lists.

## Reading

Components nest as they are written. `SUMMARY`, `DESCRIPTION`, `LOCATION`,
`COMMENT`, `CONTACT`, `UID`, `TZNAME`, `TZID`, `PRODID`, `RELATED-TO` and
`NAME` are unescaped (`\:` and `\"` too, which some apps write), `CATEGORIES` and `RESOURCES` split into lists; every other value,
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

A row an event or to-do. The first columns have the names Google Calendar's
import documents (support.google.com/calendar/answer/37118) and Outlook's
calendar files have (neither tried with an account):

`Subject`, `Start Date`, `Start Time`, `End Date`, `End Time`,
`All Day Event`, `Reminder on/off`, `Reminder Date`, `Reminder Time`,
`Meeting Organizer`, `Required Attendees`, `Optional Attendees`,
`Categories`, `Description`, `Location`, `Priority`, `Private`.

Then come ours, which are not among theirs: `Type` (`Event` or `To-do`),
`Due Date`, `Due Time`, `Time Zone`, `Status`, `URL`, `Recurrence Rule` (as
written), `UID`, and the exceptions to a repeating event: `Exception Dates`
(`EXDATE`: left out of it), `Recurrence Dates` (`RDATE`: added to it) and
`Recurrence ID` (the date of the event with the same `UID` that this row takes
the place of).

Dates are `01/31/2024` and times `1:30 PM`, the only forms Google's page
shows. Attendees are `Name <address>` joined by `; `, categories joined by
`;`. `Private` is `True` for any `CLASS` but `PUBLIC`. An all-day event's
`End Date` is its last day (the file's `DTEND` is the day after). A
`DURATION` becomes an end. The exceptions' dates are joined by `; `, each with
its time where it has one: `02/07/2024 1:30 PM; 02/14/2024 1:30 PM`. They are in
the row's `Time Zone`; one in another has its zone behind it (`02/07/2024 12:30
PM UTC`, `... America/New_York`, or `floating` for local time), and a date alone
is an all-day value. An added period is `02/07/2024 1:30 PM to 02/07/2024 2:30
PM`. `Time Zone` is `UTC`, a `TZID`, or empty for local
time; **both apps read a table's times in the zone they are set to**, so times
that name a zone bring a warning. Recurrence is not something a CSV import
takes: the event arrives once, and a row with a `Recurrence ID` as an event of
its own.

Left out with a warning, since they are the file's own records: time zone
definitions, `DTSTAMP`, `CREATED`, `LAST-MODIFIED`, `SEQUENCE`, `TRANSP`,
`PRODID`. Lost, and reported by name: other components, a second
alarm or one set by the clock, `RANGE=THISANDFUTURE` of a `RECURRENCE-ID`, other
properties, parameters other than `TZID`, `CN` and an
attendee's required or optional `ROLE`, a second zone on one row (its times are
kept as written).

### Importing a table

`csv-to-ics` takes these columns without case; `Title` or `Summary` for
`Subject`. Dates are month first or `2024-01-31`; times `1:30 PM` or `13:30`.
An event needs a `Start Date`; without a `Start Time`, or with `All Day Event`
true, it is all day (an end at midnight, as Outlook writes one, is the day
before's). An end before its start is refused, as is an exception that is no
date. Tables without the exceptions' columns (Google's, Outlook's, ours before
1.11) are read as they were; `EXDATE`, `RDATE` and `RECURRENCE-ID` name the
columns too, and a `Recurrence ID` with no `UID` is reported. `Priority` may be Outlook's
`High`, `Normal` or `Low`. A person with a name and no address, which is how
Outlook exports them, gets the address `invalid:nomail`, as Outlook itself
writes it. A row with no `UID` gets one made from its content, `DTSTAMP` is the
start's date, so the same table gives the same file. A named time zone is
written as `TZID` with no `VTIMEZONE` definition (there is no zone database
here; a warning says so). Other columns are dropped (reported).

## Writing

CRLF, folded at 75 octets. A parameter's value is quoted when it has a colon,
semicolon, comma, equals sign or space.

## Checked against

`icalendar` 7.3 (`scripts/data-check`): 178 of its own test files and 15 made
with it, every text property holding every escape. Of the 184 both read, every
text value is the same but one, which has `\"`; 176 written back by us read the
same there. What differs: `icalendar` reads backslash escapes in parameters,
which RFC 5545 does not have, drops a property whose value it cannot read, and
splits `FREEBUSY` at commas. It also mends files whose `END`s are missing, which
are refused here.
