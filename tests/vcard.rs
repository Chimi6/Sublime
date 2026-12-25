//! vCard: the examples of RFC 6350 and RFC 2426 and a 2.1 card
//! (`tests/fixtures/vcard`), round trips through JSON and CSV, every
//! truncation of a file, and folding and nesting without end.
#![cfg(any(feature = "data-extra", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::converter::{ConvertError, ConvertOptions, Converter, Input};
use sublime::converters::{hub, vcard};
use sublime::event::{CollectingSink, Context, Event};

fn fixture(name: &str) -> Vec<u8> {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/vcard")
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

const FILES: [&str; 3] = ["rfc6350.vcf", "rfc2426.vcf", "old.vcf"];

#[test]
fn json_keeps_everything_through_a_round_trip() {
    for name in FILES {
        let json = text(&hub::VCF_TO_JSON, &fixture(name));
        let written = text(&hub::JSON_TO_VCF, json.as_bytes());
        assert!(written.lines().all(|line| line.len() <= 76), "{written}");
        assert_eq!(text(&hub::VCF_TO_JSON, written.as_bytes()), json, "{name}");
    }
}

#[test]
fn rows_have_the_documented_columns_and_read_back() {
    let (csv, losses) = convert(&vcard::VCF_TO_CSV, &fixture("rfc6350.vcf")).expect("rows");
    assert_eq!(
        csv,
        String::from_utf8(fixture("rfc6350.csv")).expect("utf-8")
    );
    assert_eq!(
        losses,
        [
            "no column for: GENDER (1), LANG (2), the TYPE parameter of ORG (1), GEO (1), KEY (1), TZ (1)"
        ]
    );
    for name in FILES {
        let rows = text(&vcard::VCF_TO_CSV, &fixture(name));
        let (cards, losses) = convert(&vcard::CSV_TO_VCF, rows.as_bytes()).expect("cards");
        assert!(losses.is_empty(), "{losses:?}");
        assert_eq!(text(&vcard::VCF_TO_CSV, cards.as_bytes()), rows, "{name}");
    }
}

#[test]
fn rows_are_under_google_contacts_own_headers() {
    // The import template of support.google.com/contacts/answer/15147365,
    // but for the phonetic names, relations and custom fields.
    let template = [
        "Name Prefix,First Name,Middle Name,Last Name,Name Suffix,Nickname",
        "E-mail 1 - Label,E-mail 1 - Value,Phone 1 - Label,Phone 1 - Value",
        "Address 1 - Label,Address 1 - Country,Address 1 - Street,Address 1 - Extended Address",
        "Address 1 - City,Address 1 - Region,Address 1 - Postal Code,Address 1 - PO Box",
        "Organization Name,Organization Title,Organization Department,Birthday",
        "Event 1 - Label,Event 1 - Value,Website 1 - Label,Website 1 - Value,Notes,Labels",
    ]
    .join(",");
    let csv = text(&vcard::VCF_TO_CSV, &fixture("rfc6350.vcf"));
    let header: Vec<&str> = csv.lines().next().expect("a header").split(',').collect();
    for name in template.split(',') {
        assert!(header.contains(&name), "{name}");
    }
    let row = "Ann,* Work,a@x.org ::: b@x.org,Reading room,1,--04-15,First met,2020-01-01,Friends ::: * myContacts";
    let table = format!(
        "First Name,E-mail 1 - Label,E-mail 1 - Value,Phone 1 - Label,Phone 1 - Value,Birthday,Event 1 - Label,Event 1 - Value,Labels\n{row}\n"
    );
    let (cards, losses) = convert(&vcard::CSV_TO_VCF, table.as_bytes()).expect("cards");
    assert!(losses.is_empty(), "{losses:?}");
    assert_eq!(
        cards.replace("\r\n", "\n"),
        "BEGIN:VCARD\nVERSION:3.0\nFN:Ann\nN:;Ann;;;\nCATEGORIES:Friends,myContacts\n\
         BDAY:--04-15\nitem1.X-ABDATE:2020-01-01\nitem1.X-ABLabel:First met\n\
         EMAIL;TYPE=WORK;TYPE=PREF:a@x.org\nEMAIL;TYPE=WORK;TYPE=PREF:b@x.org\n\
         item2.TEL:1\nitem2.X-ABLabel:Reading room\nEND:VCARD\n"
    );
}

#[test]
fn outlooks_headers_are_understood() {
    // Names of Microsoft's sample file for importing contacts.
    let rows = "Title,First Name,Last Name,Suffix,Company,Job Title,Business Street,Business City,\
                Business Country/Region,Business Phone,Home Phone 2,Mobile Phone,E-mail Address,\
                E-mail 2 Address,E-mail Type,Birthday,Web Page,Categories\n\
                Dr.,Ann,Lee,Jr.,Acme,Boss,1 Main St,Town,USA,1,2,3,a@x.org,b@x.org,SMTP,1/20/1981,http://x.y,Red;Blue\n";
    let (cards, losses) = convert(&vcard::CSV_TO_VCF, rows.as_bytes()).expect("cards");
    assert_eq!(
        losses,
        ["the column 'E-mail Type' is left out: it is not one this reads, or repeats another"]
    );
    for line in [
        "N:Lee;Ann;;Dr.;Jr.",
        "FN:Dr. Ann Lee Jr.",
        "ORG:Acme",
        "TITLE:Boss",
        "ADR;TYPE=WORK:;;1 Main St;Town;;;USA",
        "TEL;TYPE=WORK:1",
        "TEL;TYPE=HOME:2",
        "TEL;TYPE=CELL:3",
        "EMAIL:a@x.org",
        "EMAIL:b@x.org",
        "BDAY:1981-01-20",
        "URL:http://x.y",
        "CATEGORIES:Red,Blue",
    ] {
        assert!(cards.contains(&format!("{line}\r\n")), "{line} in {cards}");
    }
    let plain = "Name,Title,Email,Phone\nAnn Lee,Boss,a@x.org,1\n";
    let cards = text(&vcard::CSV_TO_VCF, plain.as_bytes());
    assert!(cards.contains("TITLE:Boss\r\n"), "{cards}");
    assert!(convert(&vcard::CSV_TO_VCF, b"a,b\n1,2\n").is_err());
}

/// vCard 3.0 requires `N`, and some address books show and sort by it
/// alone: a full name without parts goes there whole, as the given name.
#[test]
fn a_name_without_parts_is_the_given_name_whole() {
    let table = "Name,Phone\nYamada Taro,1\n\"Lee, Ann\",2\nAcme;Sons,3\n,4\n";
    let cards = text(&vcard::CSV_TO_VCF, table.as_bytes());
    let names: Vec<&str> = cards.lines().filter(|line| line.starts_with('N')).collect();
    assert_eq!(
        names,
        [
            "N:;Yamada Taro;;;",
            "N:;Lee\\, Ann;;;",
            "N:;Acme\\;Sons;;;",
            // No name: the number stands in for `FN` alone.
            "N:;;;;"
        ]
    );
    // There and back, the same card.
    let rows = text(&vcard::VCF_TO_CSV, cards.as_bytes());
    assert_eq!(text(&vcard::CSV_TO_VCF, rows.as_bytes()), cards);
    let again = text(&vcard::VCF_TO_CSV, cards.as_bytes());
    assert_eq!(again, rows);
    // The organization's name is no person's, and parts are kept as given.
    for (table, name) in [
        ("Name,Company\nAcme,Acme\n", "N:;;;;"),
        ("Name,Company\nAnn,Acme\n", "N:;Ann;;;"),
        ("Name,Last Name\nAnn Lee,Lee\n", "N:Lee;;;;"),
        ("Name,First Name\nAnn Lee,Ann\n", "N:;Ann;;;"),
        ("First Name\n\"Ann,Mary\"\n", "N:;Ann,Mary;;;"),
    ] {
        let card = text(&vcard::CSV_TO_VCF, table.as_bytes());
        assert!(card.contains(&format!("{name}\r\n")), "{table}: {card}");
    }
}

#[test]
fn escapes_as_address_books_write_them() {
    // Apple's and Google's exports escape the colon and the quote too.
    let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:A\\, B\r\nNOTE:\\\"x\\\" Color\\: Blue\\nC\\\\n\r\nURL:http\\://x.y\r\nEND:VCARD\r\n";
    let json = text(&hub::VCF_TO_JSON, card.as_bytes());
    assert!(json.contains(r#""\"x\" Color: Blue\nC\\n""#), "{json}");
    let csv = text(&vcard::VCF_TO_CSV, card.as_bytes());
    assert!(csv.contains(",http://x.y"), "{csv}");
}

#[test]
fn utf16_and_latin1_are_decoded() {
    let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Zoë\r\nEND:VCARD\r\n";
    let mut wide = vec![0xFF, 0xFE];
    wide.extend(card.encode_utf16().flat_map(u16::to_le_bytes));
    let latin: Vec<u8> = card.chars().map(|character| character as u8).collect();
    for bytes in [wide, latin] {
        assert!(text(&hub::VCF_TO_JSON, &bytes).contains("\"Zoë\""));
    }
}

#[test]
fn truncated_anywhere_ends_cleanly() {
    for name in FILES {
        let bytes = fixture(name);
        for length in 0..bytes.len() {
            let _ = convert(&hub::VCF_TO_JSON, &bytes[..length]);
            let _ = convert(&vcard::VCF_TO_CSV, &bytes[..length]);
        }
    }
    let whole = fixture("rfc6350.vcf");
    // Short of its END, a card is refused, not cut.
    assert!(convert(&hub::VCF_TO_JSON, &whole[..whole.len() - 6]).is_err());
}

#[test]
fn folding_and_nesting_without_end_stay_bounded() {
    let mut folded = b"BEGIN:VCARD\r\nVERSION:3.0\r\nNOTE:".to_vec();
    folded.extend(b"a\r\n ".repeat(500_000));
    assert!(convert(&hub::VCF_TO_JSON, &folded).is_err());
    folded.extend(b"\r\nEND:VCARD\r\n");
    assert!(text(&hub::VCF_TO_JSON, &folded).len() > 500_000);
    let mut soft = b"BEGIN:VCARD\nNOTE;ENCODING=QUOTED-PRINTABLE:".to_vec();
    soft.extend(b"a=\n".repeat(500_000));
    assert!(convert(&hub::VCF_TO_JSON, &soft).is_err());
    let nested = "BEGIN:VCARD\nAGENT:\n".repeat(100_000);
    assert!(convert(&hub::VCF_TO_JSON, nested.as_bytes()).is_err());
}
