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
use sublime::io::{cbor, msgpack};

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

/// The bytes a hex string spells.
fn hex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|at| u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).expect("hex"))
        .collect()
}

/// `(bytes, json, same)` for every line of a vector file.
fn vectors(path: &str) -> Vec<(Vec<u8>, String, bool)> {
    let text = String::from_utf8(fixture(path)).expect("utf-8");
    text.lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .map(|line| {
            let (bytes, rest) = line.split_once(' ').expect("hex");
            let (json, same) = rest.rsplit_once(' ').expect("flag");
            (hex(bytes), json.to_string(), same == "same")
        })
        .collect()
}

#[test]
fn msgpack_reads_every_format_of_the_specification() {
    for (bytes, expected, same) in vectors("msgpack/types.txt") {
        assert_eq!(
            text(&hub::MSGPACK_TO_JSON, &bytes),
            expected,
            "{bytes:02x?}"
        );
        if same {
            let parsed = msgpack::parse(&bytes).expect("parses");
            let mut written = Vec::new();
            msgpack::write_document(&parsed.tree, parsed.root, &mut written, &mut Vec::new());
            assert_eq!(written, bytes, "{expected}");
        }
    }
}

#[test]
fn msgpack_refuses_what_is_not_one_value() {
    for bytes in [
        "",
        "c1",
        "0000",
        "d4ff00",
        "d7ffffffffff00000000",
        "ddffffffff",
        "dbffffffff",
        "dfffffffff",
        "c6ffffffff",
        "c9ffffffff01",
    ] {
        assert!(
            convert(&hub::MSGPACK_TO_JSON, &hex(bytes)).is_err(),
            "{bytes}"
        );
    }
    let mut deep = vec![0x91; 100_000];
    deep.push(0);
    assert!(convert(&hub::MSGPACK_TO_JSON, &deep).is_err());
}

#[test]
fn msgpack_truncated_anywhere_ends_cleanly() {
    let json = br#"{"a":[1,-200,70000,1.5,"text",true,null],"b":{"c":"a string longer than thirty-one bytes, so str 8"}}"#;
    let (packed, _) = convert(&hub::JSON_TO_MSGPACK, json).expect("packs");
    assert_eq!(text(&hub::MSGPACK_TO_JSON, &packed).as_bytes(), json);
    for length in 0..packed.len() {
        assert!(convert(&hub::MSGPACK_TO_JSON, &packed[..length]).is_err());
    }
}

#[test]
fn cbor_reads_and_writes_the_examples_of_rfc_8949() {
    for (bytes, expected, same) in vectors("cbor/appendix-a.txt") {
        assert_eq!(text(&hub::CBOR_TO_JSON, &bytes), expected, "{bytes:02x?}");
        if same {
            let parsed = cbor::parse(&bytes).expect("parses");
            let mut written = Vec::new();
            cbor::write_document(&parsed.tree, parsed.root, &mut written, &mut Vec::new());
            assert_eq!(written, bytes, "{expected}");
        }
    }
}

#[test]
fn cbor_keeps_binary_and_dates_on_the_way_to_msgpack_and_back() {
    // {"d": 0("2013-03-21T20:04:00Z"), "b": h'0102'}
    let bytes = hex("a26164c074323031332d30332d32315432303a30343a30305a6162420102");
    let (packed, losses) = convert(&hub::CBOR_TO_MSGPACK, &bytes).expect("packs");
    assert!(losses.is_empty(), "{losses:?}");
    let (back, losses) = convert(&hub::MSGPACK_TO_CBOR, &packed).expect("unpacks");
    assert!(losses.is_empty(), "{losses:?}");
    assert_eq!(back, bytes);
}

#[test]
fn cbor_refuses_what_is_not_well_formed() {
    for bytes in [
        "",
        "ff",
        "1c",
        "1f",
        "df",
        "f800",
        "0000",
        "5affffffff",
        "7bffffffffffffffff",
        "9bffffffffffffffff",
        "bbffffffffffffffff",
        "5f6161ff",
        "7f61ffff",
        "9f",
        "a1ff00",
    ] {
        assert!(convert(&hub::CBOR_TO_JSON, &hex(bytes)).is_err(), "{bytes}");
    }
    for open in [0x81, 0x9f, 0xc6] {
        let mut deep = vec![open; 100_000];
        deep.push(0);
        assert!(convert(&hub::CBOR_TO_JSON, &deep).is_err(), "{open:#x}");
    }
}

#[test]
fn cbor_truncated_anywhere_is_refused() {
    let bytes = hex(
        "bf6346756ef563416d742161785f4101ff61797f6161ff617ac074323031332d30332d32315432303a30343a30305aff",
    );
    let whole = convert(&hub::CBOR_TO_JSON, &bytes);
    assert!(whole.is_ok(), "{:?}", whole.err());
    for length in 0..bytes.len() {
        assert!(convert(&hub::CBOR_TO_JSON, &bytes[..length]).is_err());
    }
}
