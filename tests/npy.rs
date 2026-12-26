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

/// A 1-D array of the byte `7`, of the dtype and shape given.
fn array(descr: &str, shape: &str) -> Vec<u8> {
    let header = format!("{{'descr': '{descr}', 'fortran_order': False, 'shape': {shape}}}");
    let mut file = b"\x93NUMPY\x01\0".to_vec();
    file.extend((header.len() as u16).to_le_bytes());
    file.extend(header.as_bytes());
    file.extend([7; 8]);
    file
}

fn archive(arrays: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = sublime::io::zip::ZipWriter::new(Vec::new());
    for (name, bytes) in arrays {
        zip.add(&format!("{name}.npy"), bytes).expect("writes");
    }
    zip.finish().expect("writes")
}

const CUBE: &str = "'cube' (a 3-dimensional array of shape (2, 2, 2) is not a table; convert it to JSON, which nests it)";

#[test]
#[cfg(any(feature = "spreadsheets", not(feature = "trimmed")))]
fn an_array_that_is_no_table_is_left_out_of_a_workbook() {
    let cube = ("cube", array("|u1", "(2, 2, 2)"));
    let line = ("line", array("|u1", "(8,)"));
    let table = ("table", array("|u1", "(2, 4)"));
    let whole = archive(&[cube.clone(), line.clone(), table.clone()]);
    let without = archive(&[line.clone(), table.clone()]);
    for converter in [&npy::NPZ_TO_XLSX, &npy::NPZ_TO_ODS] {
        let (book, losses) = convert(converter, &whole, None).expect("converts");
        assert_eq!(losses, [format!("1 of 3 arrays left out: {CUBE}")]);
        // Nothing else of the workbook knows of it.
        let (expected, losses) = convert(converter, &without, None).expect("converts");
        assert_eq!((book == expected, losses.len()), (true, 0));
        // Asked for by name, or with no other, it is refused as it was.
        let archives = [
            (whole.clone(), Some("cube")),
            (archive(std::slice::from_ref(&cube)), None),
            (archive(&[cube.clone(), ("again", cube.1.clone())]), None),
        ];
        for (file, sheet) in archives {
            let refused = convert(converter, &file, sheet).expect_err("no table");
            assert!(refused.to_string().contains("3-dimensional"), "{refused}");
        }
        // A damaged one is the file's fault, whatever the others are.
        let damaged = archive(&[line.clone(), ("bad", b"not one".to_vec())]);
        assert!(convert(converter, &damaged, None).is_err());
    }
}

#[test]
fn an_array_that_is_no_table_is_left_out_of_the_files_of_rows() {
    let whole = archive(&[
        ("line", array("|u1", "(2,)")),
        ("cube", array("|u1", "(2, 2, 2)")),
        ("table", array("|u1", "(1, 2)")),
        ("days", array("<M8[D]", "(1,)")),
    ]);
    let options = ConvertOptions::default();
    let mut sink = CollectingSink::new();
    let mut parts = sublime::converter::MemoryParts::default();
    npy::NPZ_TO_CSV
        .convert_parts(
            Input::Stream(&mut whole.as_slice()),
            &mut parts,
            &mut Context::new(&mut sink, &options),
        )
        .expect("converts");
    let expected = [("line", "7\n7\n"), ("table", "7,7\n")];
    let written = parts
        .parts
        .iter()
        .map(|(name, bytes)| (name.as_str(), &bytes[..]));
    assert!(written.eq(expected.map(|(name, text)| (name, text.as_bytes()))));
    let said: Vec<String> = sink
        .into_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::LossDetected { description, .. } => Some(description),
            _ => None,
        })
        .collect();
    let [said] = said.as_slice() else {
        panic!("{said:?}");
    };
    assert!(
        said.starts_with(&format!("2 of 4 arrays left out: {CUBE}, 'days' (")),
        "{said}"
    );

    // As one file (on the way to Markdown), the first is all there is.
    let (rows, losses) = convert(&npy::NPZ_TO_CSV, &whole, None).expect("converts");
    assert_eq!(rows, b"7\n7\n");
    assert_eq!(
        losses,
        ["the array 'line' is kept and 3 more are dropped (choose with --sheet)"]
    );
    // JSON holds any shape, but not every type.
    let (json, losses) = convert(&npy::NPZ_TO_JSON, &whole, None).expect("converts");
    let json = String::from_utf8(json).expect("utf-8");
    assert!(json.contains("cube") && !json.contains("days"), "{json}");
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert!(
        losses[0].starts_with("1 of 4 arrays left out: 'days' ("),
        "{losses:?}"
    );
}

#[test]
fn arrays_saved_after_the_first_in_one_file() {
    let one = &fixture("c_order.npy")[..];
    let object = b"\x93NUMPY\x01\0\0\0".as_slice();
    for (rest, count) in [
        (vec![one], 1),
        (vec![one, one, one], 3),
        (vec![one, object], 2),
    ] {
        let file = [one, &rest.concat()].concat();
        let (rows, losses) = convert(&npy::NPY_TO_CSV, &file, None).expect("converts");
        assert_eq!(rows, b"1,2,3\n4,5,6\n");
        assert_eq!(
            losses,
            [format!(
                "the first array is kept and {count} more are dropped"
            )]
        );
    }
    let (_, losses) = convert(&npy::NPY_TO_CSV, &[one, b"rest"].concat(), None).expect("reads");
    assert_eq!(losses, [""; 0]);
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
