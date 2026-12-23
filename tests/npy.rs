//! NumPy arrays: files made from the published format description without
//! NumPy (`tests/fixtures/npy/make.py`), round trips through CSV, and every
//! truncation of a small file.
#![cfg(any(feature = "data-extra", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::converter::{ConvertError, ConvertOptions, Converter, Input};
use sublime::converters::npy;
use sublime::event::{CollectingSink, Context, Event};

fn fixture(path: &str) -> Vec<u8> {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/npy")
        .join(path);
    fs::read(full).expect("fixture")
}

/// The output and the losses reported.
fn convert(
    converter: &dyn Converter,
    bytes: &[u8],
    sheet: Option<&str>,
) -> Result<(Vec<u8>, Vec<String>), ConvertError> {
    let options = ConvertOptions {
        sheet: sheet.map(str::to_string),
        ..ConvertOptions::default()
    };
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

fn text(converter: &dyn Converter, bytes: &[u8], sheet: Option<&str>) -> String {
    let (output, _) =
        convert(converter, bytes, sheet).unwrap_or_else(|error| panic!("{sheet:?}: {error}"));
    String::from_utf8(output).expect("utf-8")
}

#[test]
fn every_dtype_in_both_orders_reads_to_json() {
    let (json, losses) = convert(&npy::NPZ_TO_JSON, &fixture("types.npz"), None).expect("reads");
    assert_eq!(
        String::from_utf8(json).expect("utf-8"),
        String::from_utf8(fixture("types.json")).expect("utf-8")
    );
    assert_eq!(losses.len(), 2, "{losses:?}");
}

#[test]
fn records_become_named_columns_and_orders_agree() {
    let record = fixture("record.npy");
    assert_eq!(
        text(&npy::NPY_TO_CSV, &record, None),
        "name,pos.x,pos.y,w[0],w[1]\nann,0.5,-3,1.0,2.0\n\"b,\"\"c\"\"\",2.25,4,-1.5,0.0\n"
    );
    for name in ["c_order.npy", "fortran.npy"] {
        assert_eq!(
            text(&npy::NPY_TO_TSV, &fixture(name), None),
            "1\t2\t3\n4\t5\t6\n"
        );
    }
}

#[test]
fn an_archive_picks_arrays_as_sheets() {
    let archive = fixture("types.npz");
    assert_eq!(text(&npy::NPZ_TO_CSV, &archive, Some("u1_le")), "0\n255\n");
    assert_eq!(text(&npy::NPZ_TO_CSV, &archive, Some("1")), "True\nFalse\n");
    let missing = convert(&npy::NPZ_TO_CSV, &archive, Some("nothing"));
    assert!(matches!(missing, Err(ConvertError::Unsupported(_))));
    let cube = convert(&npy::NPZ_TO_CSV, &archive, Some("cube_f"));
    let message = cube.expect_err("three dimensions").to_string();
    assert!(message.contains("3-dimensional"), "{message}");
}

#[test]
fn a_numeric_table_round_trips() {
    for table in [
        "1,2\n3,4\n",
        "1.5\n-2.0\n1e300\n",
        "x,y,flag\n1,2.5,True\n-3,0.5,False\n",
        "big\n18446744073709551615\n",
    ] {
        let (array, losses) = convert(&npy::CSV_TO_NPY, table.as_bytes(), None).expect("writes");
        assert!(losses.is_empty(), "{table}: {losses:?}");
        assert_eq!(text(&npy::NPY_TO_CSV, &array, None), table);
    }
    let (_, losses) = convert(&npy::CSV_TO_NPY, b"007,\n1,2\n", None).expect("writes");
    assert_eq!(losses.len(), 2, "{losses:?}");
    for bad in ["a,b\n1,x\n", "1,2\n3\n"] {
        assert!(convert(&npy::CSV_TO_NPY, bad.as_bytes(), None).is_err());
    }
}

#[test]
fn what_a_float_cannot_hold_is_reported() {
    for cell in ["1e400", "1e-400", "0.12345678901234567890"] {
        let table = format!("{cell}\n1.5\n");
        let (_, losses) = convert(&npy::CSV_TO_NPY, table.as_bytes(), None).expect("writes");
        assert_eq!(losses.len(), 1, "{cell}: {losses:?}");
    }
    // Repeated names stay apart.
    let (array, _) = convert(&npy::CSV_TO_NPY, b"a,a,,a_2\n1,2,3,4\n", None).expect("writes");
    assert_eq!(
        text(&npy::NPY_TO_CSV, &array, None),
        "a,a_2,column_3,a_2_4\n1,2,3,4\n"
    );
}

#[test]
fn truncated_anywhere_is_refused_and_damage_never_panics() {
    let record = fixture("record.npy");
    for length in 0..record.len() {
        assert!(convert(&npy::NPY_TO_JSON, &record[..length], None).is_err());
    }
    for at in 0..record.len() {
        for byte in [0x00, 0x27, 0x28, 0x39, 0x5B, 0xFF] {
            let mut damaged = record.clone();
            damaged[at] = byte;
            let _ = convert(&npy::NPY_TO_JSON, &damaged, None);
        }
    }
    let archive = fixture("types.npz");
    for length in (0..archive.len()).step_by(7) {
        assert!(convert(&npy::NPZ_TO_JSON, &archive[..length], None).is_err());
    }
}
