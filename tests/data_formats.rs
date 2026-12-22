//! INI, MessagePack, CBOR, and plist through the value hub: fixtures held
//! to independent readers' answers (Python's `configparser` and
//! `plistlib`, the MessagePack and CBOR specifications' examples), round
//! trips, and every truncation of a small file.
#![cfg(any(feature = "data", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::converter::{ConvertError, ConvertOptions, Converter, Input};
use sublime::converters::hub;
use sublime::event::{CollectingSink, Context, Event};

fn fixture(path: &str) -> Vec<u8> {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path);
    fs::read(full).expect("fixture")
}

/// The output and the losses reported.
fn convert(
    converter: &dyn Converter,
    bytes: &[u8],
) -> Result<(Vec<u8>, Vec<String>), ConvertError> {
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
    Ok((output, losses))
}

fn text(converter: &dyn Converter, bytes: &[u8]) -> String {
    let (output, _) = convert(converter, bytes).unwrap_or_else(|error| panic!("{error}"));
    String::from_utf8(output).expect("utf-8")
}

#[test]
fn ini_reads_as_configparser_does_and_survives_a_round_trip() {
    let json = text(&hub::INI_TO_JSON, &fixture("ini/python.ini"));
    let expected = String::from_utf8(fixture("ini/python.json")).expect("utf-8");
    assert_eq!(json, expected);
    let (ini, losses) = convert(&hub::JSON_TO_INI, json.as_bytes()).expect("writes");
    assert!(losses.is_empty(), "{losses:?}");
    assert_eq!(text(&hub::INI_TO_JSON, &ini), expected);
}

/// Every prefix of a file converts or is refused; none panics.
fn survives_truncation(converter: &dyn Converter, bytes: &[u8]) {
    for length in 0..bytes.len() {
        let _ = convert(converter, &bytes[..length]);
    }
}

#[test]
fn ini_truncated_anywhere_ends_cleanly() {
    survives_truncation(&hub::INI_TO_JSON, &fixture("ini/python.ini"));
}
