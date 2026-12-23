//! vCard: the examples of RFC 6350 and RFC 2426 and a 2.1 card
//! (`tests/fixtures/vcard`), round trips through JSON and CSV, every
//! truncation of a file, and folding and nesting without end.
#![cfg(any(feature = "data", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::converter::{ConvertError, ConvertOptions, Converter, Input};
use sublime::converters::vcard;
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
        let json = text(&vcard::VCF_TO_JSON, &fixture(name));
        let written = text(&vcard::JSON_TO_VCF, json.as_bytes());
        assert!(written.lines().all(|line| line.len() <= 76), "{written}");
        assert_eq!(
            text(&vcard::VCF_TO_JSON, written.as_bytes()),
            json,
            "{name}"
        );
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
            "no column for: GENDER (1), GEO (1), KEY (1), LANG (2), TZ (1), the TYPE parameter of ORG (1)"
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
fn other_address_books_headers_are_understood() {
    let rows =
        "First Name,Last Name,Company,Email,Phone,Shoe Size\nAnn,Lee,Acme,a@x.org,1,38\n,,,,,\n";
    let (cards, losses) = convert(&vcard::CSV_TO_VCF, rows.as_bytes()).expect("cards");
    assert_eq!(losses, ["the column 'Shoe Size' has no vCard property"]);
    assert_eq!(
        cards,
        "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann Lee\r\nN:Lee;Ann;;;\r\nORG:Acme\r\nEMAIL:a@x.org\r\nTEL:1\r\nEND:VCARD\r\n"
    );
    assert!(convert(&vcard::CSV_TO_VCF, b"a,b\n1,2\n").is_err());
}

#[test]
fn utf16_and_latin1_are_decoded() {
    let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Zoë\r\nEND:VCARD\r\n";
    let mut wide = vec![0xFF, 0xFE];
    wide.extend(card.encode_utf16().flat_map(u16::to_le_bytes));
    let latin: Vec<u8> = card.chars().map(|character| character as u8).collect();
    for bytes in [wide, latin] {
        assert!(text(&vcard::VCF_TO_JSON, &bytes).contains("\"Zoë\""));
    }
}

#[test]
fn truncated_anywhere_ends_cleanly() {
    for name in FILES {
        let bytes = fixture(name);
        for length in 0..bytes.len() {
            let _ = convert(&vcard::VCF_TO_JSON, &bytes[..length]);
            let _ = convert(&vcard::VCF_TO_CSV, &bytes[..length]);
        }
    }
    let whole = fixture("rfc6350.vcf");
    // Short of its END, a card is refused, not cut.
    assert!(convert(&vcard::VCF_TO_JSON, &whole[..whole.len() - 6]).is_err());
}

#[test]
fn folding_and_nesting_without_end_stay_bounded() {
    let mut folded = b"BEGIN:VCARD\r\nVERSION:3.0\r\nNOTE:".to_vec();
    folded.extend(b"a\r\n ".repeat(500_000));
    assert!(convert(&vcard::VCF_TO_JSON, &folded).is_err());
    folded.extend(b"\r\nEND:VCARD\r\n");
    assert!(text(&vcard::VCF_TO_JSON, &folded).len() > 500_000);
    let mut soft = b"BEGIN:VCARD\nNOTE;ENCODING=QUOTED-PRINTABLE:".to_vec();
    soft.extend(b"a=\n".repeat(500_000));
    assert!(convert(&vcard::VCF_TO_JSON, &soft).is_err());
    let nested = "BEGIN:VCARD\nAGENT:\n".repeat(100_000);
    assert!(convert(&vcard::VCF_TO_JSON, nested.as_bytes()).is_err());
}
