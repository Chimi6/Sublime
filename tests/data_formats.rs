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
use sublime::value::number::Tally;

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
            msgpack::write_document(
                &parsed.tree,
                parsed.root,
                &mut written,
                &mut Vec::new(),
                &mut Tally::default(),
            );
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
            cbor::write_document(
                &parsed.tree,
                parsed.root,
                &mut written,
                &mut Vec::new(),
                &mut Tally::default(),
            );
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

#[test]
fn plists_from_plistlib_read_to_its_values_and_write_its_bytes() {
    let json = String::from_utf8(fixture("plist/sample.json")).expect("utf-8");
    let xml = fixture("plist/sample.plist");
    let binary = fixture("plist/sample.bplist");
    assert_eq!(text(&hub::PLIST_TO_JSON, &xml), json);
    assert_eq!(text(&hub::PLIST_TO_JSON, &binary), json);
    assert_eq!(text(&hub::BPLIST_TO_JSON, &binary), json);
    // The XML form of a UID is a dictionary, so both make one binary file.
    for source in [&xml, &binary] {
        let (written, losses) = convert(&hub::PLIST_TO_BPLIST, source).expect("writes");
        assert!(losses.is_empty(), "{losses:?}");
        assert_eq!(written, binary);
        let (written, losses) = convert(&hub::BPLIST_TO_PLIST, source).expect("writes");
        assert!(losses.is_empty(), "{losses:?}");
        assert_eq!(
            String::from_utf8_lossy(&written),
            String::from_utf8_lossy(&xml)
        );
    }
}

#[test]
fn plist_keeps_binary_and_dates_through_cbor() {
    let binary = fixture("plist/sample.bplist");
    for converter in [&hub::PLIST_TO_CBOR, &hub::PLIST_TO_MSGPACK] {
        let (_, losses) = convert(converter, &binary).expect("converts");
        assert!(losses.is_empty(), "{losses:?}");
    }
    let (packed, _) = convert(&hub::PLIST_TO_CBOR, &binary).expect("converts");
    let (back, _) = convert(&hub::CBOR_TO_BPLIST, &packed).expect("converts");
    assert_eq!(back, binary);
}

#[test]
fn plist_drops_nulls_and_refuses_a_null_document() {
    let (written, losses) =
        convert(&hub::JSON_TO_PLIST, br#"{"a":null,"b":[null]}"#).expect("writes");
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert_eq!(text(&hub::PLIST_TO_JSON, &written), r#"{"b":[]}"#);
    assert!(convert(&hub::JSON_TO_PLIST, b"null").is_err());
    assert!(convert(&hub::JSON_TO_BPLIST, b"null").is_err());
}

/// A binary plist of these objects, the first on top.
fn bplist(objects: &[&[u8]]) -> Vec<u8> {
    let mut file = b"bplist00".to_vec();
    let mut offsets = Vec::new();
    for object in objects {
        offsets.push(file.len() as u16);
        file.extend_from_slice(object);
    }
    let table = file.len() as u64;
    for offset in offsets {
        file.extend_from_slice(&offset.to_be_bytes());
    }
    file.extend_from_slice(&[0, 0, 0, 0, 0, 0, 2, 1]);
    file.extend_from_slice(&(objects.len() as u64).to_be_bytes());
    file.extend_from_slice(&0u64.to_be_bytes());
    file.extend_from_slice(&table.to_be_bytes());
    file
}

#[test]
fn plist_refuses_hostile_files() {
    let refused = |bytes: &[u8]| convert(&hub::PLIST_TO_JSON, bytes).is_err();
    // An array holding itself, once and twice over.
    assert!(refused(&bplist(&[&[0xa1, 0]])));
    assert!(refused(&bplist(&[&[0xa2, 0, 0]])));
    // Each level holds the next one eight times: 8^40 values.
    let levels: Vec<Vec<u8>> = (1..=40u8)
        .map(|next| [vec![0xa8], vec![next; 8]].concat())
        .chain([vec![0x09]])
        .collect();
    let levels: Vec<&[u8]> = levels.iter().map(Vec::as_slice).collect();
    assert!(refused(&bplist(&levels)));
    // Lengths and references far past the file.
    for object in [
        &[0x4f, 0x13, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff][..],
        &[0x6f, 0x13, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0xaf, 0x13, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0xdf, 0x13, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        &[0xa1, 9],
    ] {
        assert!(refused(&bplist(&[object])), "{object:02x?}");
    }
    // A trailer that lies about everything.
    let mut lying = bplist(&[&[0x09]]);
    let trailer = lying.len() - 32;
    lying[trailer + 8..].fill(0xff);
    assert!(refused(&lying));
    let deep = |open: &str, close: &str| {
        format!(
            "<plist>{}<true/>{}</plist>",
            open.repeat(100_000),
            close.repeat(100_000)
        )
    };
    assert!(refused(deep("<array>", "</array>").as_bytes()));
    assert!(refused(deep("<dict><key>a</key>", "</dict>").as_bytes()));
}

#[test]
fn plist_truncated_anywhere_is_refused() {
    let binary = fixture("plist/sample.bplist");
    for length in 0..binary.len() {
        assert!(convert(&hub::PLIST_TO_JSON, &binary[..length]).is_err());
    }
    let xml = fixture("plist/sample.plist");
    // The last byte is a newline, which the file does without.
    let needed = xml.len() - 1;
    for length in 0..needed {
        assert!(
            convert(&hub::PLIST_TO_JSON, &xml[..length]).is_err(),
            "{length}"
        );
    }
}

#[test]
fn keys_that_are_maps_cannot_expand_without_end() {
    // {{{... {"\"": 1} ...: 1}: 1}: each level quotes the one inside again.
    let nested = |open: u8, depth: usize, inner: &[u8]| {
        let mut file = vec![open; depth];
        file.extend_from_slice(inner);
        file.extend(std::iter::repeat_n(0x01, depth));
        file
    };
    assert!(convert(&hub::MSGPACK_TO_JSON, &nested(0x81, 200, &[0xa1, b'"'])).is_err());
    assert!(convert(&hub::CBOR_TO_JSON, &nested(0xa1, 200, &[0x61, b'"'])).is_err());
}
