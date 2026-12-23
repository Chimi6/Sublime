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
