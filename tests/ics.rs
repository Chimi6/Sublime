//! iCalendar: the examples of RFC 5545 and a small calendar
//! (`tests/fixtures/ics`), round trips through JSON and CSV, a bulk import
//! table, every truncation of a file, and folding and nesting without end.
#![cfg(any(feature = "data-extra", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::converter::{ConvertError, ConvertOptions, Converter, Input};
use sublime::converters::{hub, ics};
use sublime::event::{CollectingSink, Context, Event};

fn fixture(name: &str) -> Vec<u8> {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/ics")
        .join(name);
    fs::read(full).expect("fixture")
}

/// The output and the losses reported.
fn convert(converter: &dyn Converter, bytes: &[u8]) -> Result<(String, Vec<String>), ConvertError> {
    let options = ConvertOptions::default();
    let mut sink = CollectingSink::new();
    let mut output = Vec::new();
    {
        let mut context = Context::new(&mut sink, &options);
        let mut cursor = std::io::Cursor::new(bytes);
        converter.convert(Input::Rewindable(&mut cursor), &mut output, &mut context)?;
    }
    let losses = sink
        .into_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::LossDetected { description, .. } => Some(description),
            _ => None,
        })
        .collect();
    Ok((String::from_utf8(output).expect("utf-8"), losses))
}

fn text(converter: &dyn Converter, bytes: &[u8]) -> String {
    let (output, _) = convert(converter, bytes).unwrap_or_else(|error| panic!("{error}"));
    output
}

const FILES: [&str; 2] = ["rfc5545", "small"];

#[test]
fn json_keeps_everything_through_a_round_trip() {
    for name in FILES {
        let json = text(&hub::ICS_TO_JSON, &fixture(&format!("{name}.ics")));
        let written = text(&hub::JSON_TO_ICS, json.as_bytes());
        assert!(written.lines().all(|line| line.len() <= 75), "{written}");
        assert_eq!(text(&hub::ICS_TO_JSON, written.as_bytes()), json, "{name}");
    }
}

#[test]
fn rows_have_the_documented_columns_and_read_back() {
    for name in FILES {
        let rows = text(&ics::ICS_TO_CSV, &fixture(&format!("{name}.ics")));
        let expected = String::from_utf8(fixture(&format!("{name}.csv"))).expect("utf-8");
        assert_eq!(rows, expected, "{name}");
        let (calendar, losses) = convert(&ics::CSV_TO_ICS, rows.as_bytes()).expect("imports");
        assert!(losses.is_empty(), "{losses:?}");
        assert_eq!(text(&ics::ICS_TO_CSV, calendar.as_bytes()), rows, "{name}");
    }
}

/// A calendar of one event a list of its lines.
fn calendar(events: &[&[&str]]) -> String {
    let mut text = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\n".to_string();
    for lines in events {
        text.push_str("BEGIN:VEVENT\r\n");
        for line in *lines {
            text.push_str(line);
            text.push_str("\r\n");
        }
        text.push_str("END:VEVENT\r\n");
    }
    text + "END:VCALENDAR\r\n"
}

/// The last three cells of each row: what is left out, added, replaced.
fn exceptions(rows: &str) -> Vec<[String; 3]> {
    let bytes = &mut rows.as_bytes();
    let mut reader = sublime::io::csv::CsvReader::with_delimiter(bytes, b',');
    let mut record = sublime::io::csv::Record::new();
    let mut found = Vec::new();
    while reader.read_record(&mut record).expect("rows") {
        let cells: Vec<String> = record.fields().map(str::to_string).collect();
        found.push([cells[25].clone(), cells[26].clone(), cells[27].clone()]);
    }
    found.remove(0);
    found
}

#[test]
fn exceptions_to_repeating_events_go_both_ways() {
    let zoned = "DTSTART;TZID=Europe/Paris:20240131T133000";
    let rule = "RRULE:FREQ=WEEKLY";
    // The event's lines, its three cells, and the lines written back.
    let cases: [(&[&str], [&str; 3], &[&str]); 7] = [
        (
            &[
                "EXDATE;TZID=Europe/Paris:20240207T133000,20240214T133000",
                zoned,
                rule,
            ],
            ["02/07/2024 1:30 PM; 02/14/2024 1:30 PM", "", ""],
            &["EXDATE;TZID=Europe/Paris:20240207T133000,20240214T133000"],
        ),
        // The zone is said where it is not the row's.
        (
            &[
                zoned,
                rule,
                "EXDATE:20240207T123000Z",
                "EXDATE:20240214T133000",
                "EXDATE;TZID=\"(UTC+01:00) Rome, Bern\":20240221T133005",
            ],
            [
                "02/07/2024 12:30 PM UTC; 02/14/2024 1:30 PM floating; 02/21/2024 1:30:05 PM (UTC+01:00) Rome, Bern",
                "",
                "",
            ],
            &[
                "EXDATE:20240207T123000Z",
                "EXDATE:20240214T133000",
                "EXDATE;TZID=\"(UTC+01:00) Rome, Bern\":20240221T133005",
            ],
        ),
        (
            &[
                "DTSTART;VALUE=DATE:20240131",
                rule,
                "EXDATE;VALUE=DATE:20240207",
                "EXDATE;VALUE=DATE:20240214",
            ],
            ["02/07/2024; 02/14/2024", "", ""],
            &["EXDATE;VALUE=DATE:20240207,20240214"],
        ),
        (
            &[
                "DTSTART:20240131T000000Z",
                "RDATE:20240202T000000Z",
                "RDATE;VALUE=DATE:20240203",
            ],
            ["", "02/02/2024 12:00 AM; 02/03/2024", ""],
            &["RDATE:20240202T000000Z", "RDATE;VALUE=DATE:20240203"],
        ),
        (
            &[
                zoned,
                "RDATE;VALUE=PERIOD;TZID=Europe/Paris:20240202T230000/PT2H,20240203T100000/20240203T110000",
                "RDATE;VALUE=PERIOD:20240204T100000Z/P1D",
            ],
            [
                "",
                "02/02/2024 11:00 PM to 02/03/2024 1:00 AM; 02/03/2024 10:00 AM to 02/03/2024 11:00 AM; 02/04/2024 10:00 AM to 02/05/2024 10:00 AM UTC",
                "",
            ],
            &[
                "RDATE;VALUE=PERIOD;TZID=Europe/Paris:20240202T230000/20240203T010000,20240203T100000/20240203T110000",
                "RDATE;VALUE=PERIOD:20240204T100000Z/20240205T100000Z",
            ],
        ),
        (
            &[zoned, "RECURRENCE-ID;TZID=Europe/Paris:20240221T133000"],
            ["", "", "02/21/2024 1:30 PM"],
            &["RECURRENCE-ID;TZID=Europe/Paris:20240221T133000"],
        ),
        (
            &[
                "DTSTART;VALUE=DATE:20240131",
                "RECURRENCE-ID;VALUE=DATE:20240221",
            ],
            ["", "", "02/21/2024"],
            &["RECURRENCE-ID;VALUE=DATE:20240221"],
        ),
    ];
    let with_uid: Vec<Vec<&str>> = cases
        .iter()
        .map(|(lines, _, _)| [&["UID:a"], *lines].concat())
        .collect();
    let events: Vec<&[&str]> = with_uid.iter().map(Vec::as_slice).collect();
    let (rows, losses) = convert(&ics::ICS_TO_CSV, calendar(&events).as_bytes()).expect("reads");
    assert!(losses.is_empty(), "{losses:?}");
    let (back, losses) = convert(&ics::CSV_TO_ICS, rows.as_bytes()).expect("imports");
    assert!(losses.is_empty(), "{losses:?}");
    let unfolded = back.replace("\r\n ", "");
    let mut written = unfolded.split("BEGIN:VEVENT").skip(1);
    for ((_, cells, lines), found) in cases.iter().zip(exceptions(&rows)) {
        assert_eq!(found, *cells);
        let event = written.next().expect("an event");
        let kept: Vec<&str> = event
            .lines()
            .filter(|line| line.starts_with(['E', 'R']) && !line.starts_with("RRULE"))
            .filter(|line| !line.starts_with("END"))
            .collect();
        assert_eq!(kept, *lines);
    }
    assert_eq!(text(&ics::ICS_TO_CSV, back.as_bytes()), rows);
}

#[test]
fn exceptions_that_are_none_are_reported_or_refused() {
    let odd = calendar(&[&[
        "UID:a",
        "DTSTART:20240131T133000",
        "EXDATE:20240207T133000,tomorrow,20240230",
        "RDATE;VALUE=PERIOD:20240207T133000/PT",
        "RDATE;VALUE=PERIOD:99991231T133000/P900D",
        "RECURRENCE-ID;RANGE=THISANDFUTURE:20240207T133000",
        "RECURRENCE-ID:20240208T133000",
    ]]);
    let (rows, losses) = convert(&ics::ICS_TO_CSV, odd.as_bytes()).expect("reads");
    assert_eq!(
        losses,
        [
            "no column for: a date of EXDATE that is not one (2), a date of RDATE that is not one (2), the RANGE parameter of RECURRENCE-ID (1), a further RECURRENCE-ID (1)"
        ]
    );
    let day = "02/07/2024 1:30 PM";
    assert_eq!(
        exceptions(&rows),
        [[day.to_string(), String::new(), day.to_string()]]
    );

    let import = |header: &str, cell: &str| {
        let table =
            format!("Subject,Start Date,Start Time,UID,{header}\nx,2024-01-31,13:30,a,{cell}\n");
        convert(&ics::CSV_TO_ICS, table.as_bytes())
    };
    for (header, cell, line) in [
        (
            "exception dates",
            "2024-02-07 13:30;2/14/2024 1:30 pm;",
            "EXDATE:20240207T133000,20240214T133000",
        ),
        (
            "EXDATE",
            "2024-02-07 13:30 Asia/Tokyo",
            "EXDATE;TZID=Asia/Tokyo:20240207T133000",
        ),
        (
            "Recurrence Dates",
            "2024-02-07 13:30 UTC to 2024-02-07 14:00",
            "RDATE;VALUE=PERIOD:20240207T133000Z/20240207T140000Z",
        ),
    ] {
        let (calendar, losses) = import(header, cell).expect("imports");
        assert!(losses.is_empty(), "{losses:?}");
        assert!(
            calendar.contains(&format!("{line}\r\n")),
            "{line} in {calendar}"
        );
    }
    for (header, cell) in [
        ("Exception Dates", "soon"),
        ("Exception Dates", "2024-02-07 25:00"),
        ("Exception Dates", "2024-02-07 13:30 to 2024-02-07 14:00"),
        ("Recurrence Dates", "2024-02-07 13:30 to 2024-02-07 13:00"),
        ("Recurrence ID", "2024-02-07; 2024-02-08"),
    ] {
        assert!(import(header, cell).is_err(), "{header}: {cell}");
    }
    let orphan = "Subject,Start Date,Recurrence ID\nx,2024-01-31,2024-02-07\n";
    let (_, losses) = convert(&ics::CSV_TO_ICS, orphan.as_bytes()).expect("imports");
    assert_eq!(
        losses,
        ["line 2: a Recurrence ID with no UID names no event to replace a date of"]
    );
}

#[test]
fn a_google_calendar_table_imports() {
    let table = "Subject,Start Date,Start Time,End Date,End Time,All Day Event,Private\n\
                 Meeting,12/31/2026,1:30 PM,,2:00 PM,FALSE,TRUE\n\
                 Trip,1/2/2027,,1/4/2027,,TRUE,\n";
    let calendar = text(&ics::CSV_TO_ICS, table.as_bytes());
    for line in [
        "DTSTART:20261231T133000\r\n",
        "DTEND:20261231T140000\r\n",
        "CLASS:PRIVATE\r\n",
        "DTSTART;VALUE=DATE:20270102\r\n",
        "DTEND;VALUE=DATE:20270105\r\n",
    ] {
        assert!(calendar.contains(line), "{line} in {calendar}");
    }
    for bad in [
        "Subject\nno date\n",
        "Subject,Start Date\nx,31/12/2026\n",
        "Subject,Start Date,Start Time\nx,2026-12-31,25:00\n",
        "a,b\n1,2\n",
    ] {
        assert!(convert(&ics::CSV_TO_ICS, bad.as_bytes()).is_err(), "{bad}");
    }
}

#[test]
fn an_outlook_table_imports() {
    let table = "Subject,Start Date,Start Time,End Date,End Time,All day event,Reminder on/off,Reminder Date,Reminder Time,Meeting Organizer,Required Attendees,Optional Attendees,Priority,Private\n\
                 Review,1/31/2024,1:30:00 PM,1/31/2024,2:30:00 PM,False,True,1/31/2024,1:15:00 PM,Ann Lee,Bob <b@x.org>;c@x.org,d@x.org,High,False\n\
                 Trip,2/1/2024,12:00:00 AM,2/3/2024,12:00:00 AM,True,False,,,,,,Normal,True\n";
    let (calendar, losses) = convert(&ics::CSV_TO_ICS, table.as_bytes()).expect("imports");
    assert!(losses.is_empty(), "{losses:?}");
    for line in [
        "TRIGGER:-PT15M",
        "ORGANIZER;CN=\"Ann Lee\":invalid:nomail",
        "ATTENDEE;CN=Bob:mailto:b@x.org",
        "ATTENDEE;ROLE=OPT-PARTICIPANT:mailto:d@x.org",
        "PRIORITY:1",
        // Outlook ends a day at the next one's midnight.
        "DTEND;VALUE=DATE:20240203",
        "CLASS:PRIVATE",
    ] {
        assert!(
            calendar.contains(&format!("{line}\r\n")),
            "{line} in {calendar}"
        );
    }
    let backwards = "Subject,Start Date,Start Time,End Time\nx,2024-01-31,14:00,13:00\n";
    assert!(convert(&ics::CSV_TO_ICS, backwards.as_bytes()).is_err());
}

#[test]
fn truncated_anywhere_ends_cleanly() {
    let bytes = fixture("small.ics");
    for length in 0..bytes.len() - 2 {
        assert!(
            convert(&hub::ICS_TO_JSON, &bytes[..length]).is_err(),
            "{length}"
        );
    }
    let examples = fixture("rfc5545.ics");
    for length in 0..examples.len() {
        let _ = convert(&ics::ICS_TO_CSV, &examples[..length]);
    }
}

#[test]
fn folding_without_end_stays_bounded() {
    let mut folded = b"BEGIN:VCALENDAR\r\nCOMMENT:".to_vec();
    folded.extend(b"a\r\n ".repeat(500_000));
    assert!(convert(&hub::ICS_TO_JSON, &folded).is_err());
    folded.extend(b"\r\nEND:VCALENDAR\r\n");
    assert!(text(&hub::ICS_TO_JSON, &folded).len() > 500_000);
}
