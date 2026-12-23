//! SQLite databases: every fixture reads to what Python's `sqlite3` module
//! reads from it, value for value (`scripts/sqlite-check/make.py
//! --fixtures` makes both); a table is picked as a sheet is; a write-ahead
//! log is read as far as it is sound; what is left out is reported; and no
//! damage does more than fail.
#![cfg(any(feature = "data-extra", not(feature = "trimmed")))]

use std::io::Cursor;
use std::path::PathBuf;

use sublime::converter::{ConvertError, ConvertOptions, Converter, Input, MemoryParts};
use sublime::converters::sqlite::{SQLITE_TO_CSV, SQLITE_TO_JSON, SQLITE_TO_JSONL};
use sublime::event::{CollectingSink, Context, Event};

fn path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/sqlite")
        .join(name)
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(path(name)).expect("fixture readable")
}

struct Converted {
    parts: Vec<(String, String)>,
    losses: Vec<String>,
    warnings: Vec<String>,
}

fn convert_with(
    converter: &dyn Converter,
    bytes: &[u8],
    options: &ConvertOptions,
) -> Result<Converted, ConvertError> {
    let mut sink = CollectingSink::new();
    let mut parts = MemoryParts::default();
    let mut context = Context::new(&mut sink, options);
    let mut source = Cursor::new(bytes);
    converter.convert_parts(Input::Rewindable(&mut source), &mut parts, &mut context)?;
    let mut converted = Converted {
        parts: parts
            .parts
            .into_iter()
            .map(|(name, bytes)| (name, String::from_utf8_lossy(&bytes).into_owned()))
            .collect(),
        losses: Vec::new(),
        warnings: Vec::new(),
    };
    for event in sink.into_events() {
        match event {
            Event::LossDetected { description, .. } => converted.losses.push(description),
            Event::Warning { message } => converted.warnings.push(message),
            _ => {}
        }
    }
    Ok(converted)
}

fn convert(converter: &dyn Converter, name: &str) -> Converted {
    convert_with(converter, &fixture(name), &ConvertOptions::default()).expect("converts")
}

fn sheet(name: &str) -> ConvertOptions {
    ConvertOptions {
        sheet: Some(name.to_string()),
        ..ConvertOptions::default()
    }
}

fn message(result: Result<Converted, ConvertError>) -> String {
    match result {
        Ok(_) => panic!("converted"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn every_fixture_reads_as_sqlite_reads_it() {
    for name in [
        "kinds",
        "utf-16le",
        "utf-16be",
        "virtual",
        "one-table",
        "logged",
    ] {
        let database = format!("{name}.db");
        // The input's own path: where a log beside it is found.
        let options = ConvertOptions {
            file: Some(path(&database)),
            ..ConvertOptions::default()
        };
        let converted = convert_with(&SQLITE_TO_JSON, &fixture(&database), &options).unwrap();
        let expected = String::from_utf8(fixture(&format!("{name}.json"))).unwrap();
        assert!(
            converted.parts[0].1 == expected,
            "{name}: {}",
            converted.parts[0].1
        );
        // Nothing is wrong with the file or its log: views and triggers
        // are named, no more.
        let named = |warning: &String| warning.contains(", left out: ");
        assert!(
            converted.warnings.iter().all(named),
            "{:?}",
            converted.warnings
        );
    }
}

#[test]
fn each_table_is_a_part_or_the_one_picked() {
    let converted = convert(&SQLITE_TO_CSV, "kinds.db");
    let names: Vec<&str> = converted
        .parts
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "numbers",
            "odd \"name\"; --",
            "long_rows",
            "keyed",
            "keyed_long",
            "keyed_twice",
            "counted",
            "desc",
            "no_key",
            "empty",
            "made",
            "exact",
            "exact_keyed",
            "copied",
            "was altered",
            "keyed_altered",
            "bad_text"
        ]
    );
    let of = |name: &str| {
        let found = converted.parts.iter().find(|(part, _)| part == name);
        found.map(|(_, text)| text.as_str()).unwrap()
    };
    assert_eq!(of("empty"), "a,b,c\n");
    assert_eq!(of("copied"), "one two,b,c\n1,2.5,x\n");
    assert_eq!(
        of("was altered"),
        "a,\"b, renamed\",c,d,e,f,g,h,i,j,k,l,m,n,p\n\
         1,old,5,-1.50,1.0,AP8=,\"it's, (here)\",,1,-7,word,16,1000,12.5,quoted\n\
         2,,5,-1.50,1.0,AP8=,\"it's, (here)\",,1,-7,word,16,1000,12.5,quoted\n\
         3,new,5,-1.5,1.0,AP8=,\"it's, (here)\",,1,-7,word,16,1000,12.5,quoted\n"
    );
    let bytes = fixture("kinds.db");
    // By name, by the name in another case, by number, and SQLite's own.
    for (wanted, name) in [
        ("copied", "copied"),
        ("COPIED", "copied"),
        ("14", "copied"),
        ("sqlite_sequence", "sqlite_sequence"),
    ] {
        let one = convert_with(&SQLITE_TO_JSONL, &bytes, &sheet(wanted)).unwrap();
        assert_eq!(one.parts.len(), 1);
        assert_eq!(one.parts[0].0, name);
        assert!(one.losses.is_empty(), "{:?}", one.losses);
    }
    let lines = convert_with(&SQLITE_TO_JSONL, &bytes, &sheet("copied")).unwrap();
    assert_eq!(lines.parts[0].1, "{\"one two\":1,\"b\":2.5,\"c\":\"x\"}\n");
    let missing = message(convert_with(&SQLITE_TO_CSV, &bytes, &sheet("99")));
    assert!(
        missing.starts_with("no table '99' (the tables are: numbers, "),
        "{missing}"
    );
    let view = message(convert_with(&SQLITE_TO_CSV, &bytes, &sheet("odd view")));
    assert!(view.starts_with("'odd view' is a view"), "{view}");
    let virtual_table = message(convert_with(
        &SQLITE_TO_CSV,
        &fixture("virtual.db"),
        &sheet("notes"),
    ));
    assert!(
        virtual_table.starts_with("'notes' is a virtual table"),
        "{virtual_table}"
    );
}

#[test]
fn one_output_holds_the_first_table_and_says_what_it_leaves() {
    let options = ConvertOptions::default();
    let mut sink = CollectingSink::new();
    let mut output = Vec::new();
    let bytes = fixture("utf-16le.db");
    let mut source = Cursor::new(bytes.as_slice());
    SQLITE_TO_CSV
        .convert(
            Input::Rewindable(&mut source),
            &mut output,
            &mut Context::new(&mut sink, &options),
        )
        .unwrap();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "id,été,n,木\n1,æble 🌲,1.0,œuf\n2,,,œuf\n3,,AQ==,œuf\n"
    );
    let two = fixture("kinds.db");
    // Through a stream too, which is held whole.
    let mut source: &[u8] = &two;
    let mut output = Vec::new();
    SQLITE_TO_CSV
        .convert(
            Input::Stream(&mut source),
            &mut output,
            &mut Context::new(&mut sink, &options),
        )
        .unwrap();
    assert!(output.starts_with(b"id,whole,real,any_kind,dec\n"));
    let report = sink.report();
    assert!(
        report
            .losses
            .iter()
            .any(|loss| loss.description.contains("left out 16 more"))
    );
}

#[test]
fn losses_are_named() {
    let converted = convert(&SQLITE_TO_JSON, "kinds.db");
    let has = |wanted: &str| {
        assert!(
            converted.losses.iter().any(|loss| loss == wanted),
            "{wanted}: {:#?}",
            converted.losses
        );
    };
    // No row is lost with these.
    for wanted in [
        "2 view(s) hold no rows of their own, left out: v, odd view",
        "1 trigger(s) are SQL, left out: t1",
    ] {
        assert!(
            converted.warnings.iter().any(|warning| warning == wanted),
            "{wanted}: {:#?}",
            converted.warnings
        );
    }
    has("table 'numbers': infinity written as text (whole, real, any_kind, dec)");
    has(
        "table 'made': virtual generated columns are not stored and not worked out, left out (twice)",
    );
    has(
        "table 'bad_text': text with bytes that are none in the database's encoding, replaced by U+FFFD (t)",
    );
    let rows = convert(&SQLITE_TO_CSV, "utf-16le.db");
    assert_eq!(
        rows.losses,
        [
            "table 'größe': NULL and empty text are both written as an empty cell (été)",
            "table 'größe': binary data written as base64 text (n)"
        ]
    );
    let converted = convert(&SQLITE_TO_JSON, "virtual.db");
    assert!(
        converted.losses.contains(
            &"2 virtual table(s) keep their rows in a module's own form, left out: notes, boxes"
                .to_string()
        )
    );
}

/// A database in a folder of its own, with a log and a journal beside it.
struct Beside {
    folder: PathBuf,
}

impl Beside {
    fn new(name: &str, database: &[u8], beside: &[(&str, &[u8])]) -> Beside {
        let folder =
            std::env::temp_dir().join(format!("sublime-sqlite-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("x.db"), database).unwrap();
        for (suffix, bytes) in beside {
            std::fs::write(folder.join(format!("x.db{suffix}")), bytes).unwrap();
        }
        Beside { folder }
    }

    fn convert(&self) -> Converted {
        let file = self.folder.join("x.db");
        let bytes = std::fs::read(&file).unwrap();
        let options = ConvertOptions {
            file: Some(file),
            sheet: Some("t".to_string()),
            ..ConvertOptions::default()
        };
        convert_with(&SQLITE_TO_CSV, &bytes, &options).unwrap()
    }
}

impl Drop for Beside {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

#[test]
fn a_log_counts_as_far_as_it_is_sound() {
    let database = fixture("logged.db");
    let log = fixture("logged.db-wal");
    let whole = Beside::new("whole", &database, &[("-wal", &log)]).convert();
    assert!(whole.parts[0].1.contains("changed"));
    assert!(!whole.parts[0].1.contains("never committed"));
    assert!(whole.warnings.is_empty());

    // Cut or damaged at any frame, what was committed before it is read:
    // the file alone, then the second round, then the change.
    let frame = 24 + 512;
    let mut seen = std::collections::BTreeSet::new();
    for frames in 0..=(log.len() - 32) / frame {
        let end = 32 + frames * frame;
        let cut = Beside::new("cut", &database, &[("-wal", &log[..end])]).convert();
        let mut spoilt = log.clone();
        if let Some(byte) = spoilt.get_mut(end + 30) {
            *byte ^= 1;
        }
        let damaged = Beside::new("damaged", &database, &[("-wal", &spoilt)]).convert();
        assert_eq!(cut.parts[0].1, damaged.parts[0].1, "{frames}");
        seen.insert(cut.parts[0].1.clone());
    }
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().any(|rows| rows.contains("second round")));

    let mut other = log.clone();
    other[24] ^= 1;
    let invalid = Beside::new("invalid", &database, &[("-wal", &other)]).convert();
    assert!(!invalid.parts[0].1.contains("changed"));
    assert!(invalid.warnings[0].contains("was not read"));

    // Given alone, the file says a log may hold more.
    let alone = convert_with(&SQLITE_TO_CSV, &database, &sheet("t")).unwrap();
    assert!(alone.warnings[0].contains("write-ahead log mode"));
    // From its folder without a log, everything is in it.
    let settled = Beside::new("settled", &database, &[("-wal", b"")]).convert();
    assert!(settled.warnings.is_empty(), "{:?}", settled.warnings);
}

#[test]
fn a_journal_to_roll_back_is_warned_of() {
    let database = fixture("logged.db");
    let hot = b"\xD9\xD5\x05\xF9\x20\xA1\x63\xD7 and more";
    let warned = Beside::new("hot", &database, &[("-journal", hot)]).convert();
    assert!(warned.warnings[0].contains("-journal"));
    let done = Beside::new("done", &database, &[("-journal", &[0; 512])]).convert();
    assert!(done.warnings.is_empty());
}

#[test]
fn files_that_are_no_database_are_refused() {
    for (bytes, wanted) in [
        (&b""[..], "the database is empty"),
        (&[7u8; 5000][..], "not a SQLite 3 database"),
        (&b"SQLite format 3\0"[..], "not a SQLite 3 database"),
    ] {
        let refused = message(convert_with(
            &SQLITE_TO_CSV,
            bytes,
            &ConvertOptions::default(),
        ));
        assert!(refused.starts_with(wanted), "{refused}");
    }
}

/// Converts damaged bytes; only that it ends matters.
fn survives(bytes: &[u8]) -> bool {
    convert_with(&SQLITE_TO_CSV, bytes, &ConvertOptions::default()).is_ok()
}

#[test]
fn cut_anywhere_a_database_ends_cleanly() {
    let bytes = fixture("kinds.db");
    // At every page, and a little to each side of it.
    for page in 0..bytes.len() / 512 {
        for end in [page * 512, page * 512 + 1, page * 512 + 511] {
            assert!(!survives(&bytes[..end]), "cut at {end}");
        }
    }
}

#[test]
fn damage_anywhere_ends_cleanly() {
    for name in ["one-table.db", "utf-16be.db", "virtual.db"] {
        let bytes = fixture(name);
        for at in (0..bytes.len()).step_by(3) {
            for value in [0, 1, 0x7F, 0xFF] {
                let mut damaged = bytes.clone();
                damaged[at] = value;
                survives(&damaged);
            }
        }
    }
}

#[test]
fn pages_in_a_circle_are_refused() {
    // The table's root made an inner page whose children are itself, then
    // page 1, then a page past the file.
    let bytes = fixture("one-table.db");
    for child in [2u32, 1, 3, u32::MAX, 0] {
        let mut damaged = bytes.clone();
        let page = &mut damaged[512..];
        page[0] = 5;
        page[3..5].copy_from_slice(&0u16.to_be_bytes());
        page[8..12].copy_from_slice(&child.to_be_bytes());
        let refused = message(convert_with(
            &SQLITE_TO_CSV,
            &damaged,
            &ConvertOptions::default(),
        ));
        assert!(
            refused.starts_with("table 'only': the database is damaged: "),
            "{refused}"
        );
    }
}

#[cfg(any(
    all(feature = "data-extra", feature = "spreadsheets"),
    not(feature = "trimmed")
))]
mod spreadsheets {
    use super::*;
    use sublime::converters::ods::ODS_TO_CSV;
    use sublime::converters::sqlite::{SQLITE_TO_ODS, SQLITE_TO_XLSX};
    use sublime::converters::xlsx_to_csv::XLSX_TO_CSV;

    fn bytes(converter: &dyn Converter, input: &[u8], options: &ConvertOptions) -> Vec<u8> {
        let mut sink = CollectingSink::new();
        let mut output = Vec::new();
        let mut source = Cursor::new(input);
        converter
            .convert(
                Input::Rewindable(&mut source),
                &mut output,
                &mut Context::new(&mut sink, options),
            )
            .unwrap();
        output
    }

    fn part(package: &[u8], name: &str) -> String {
        let archive = sublime::io::zip::ZipArchive::parse(package).unwrap();
        let mut bytes = Vec::new();
        archive
            .read(archive.find(name).unwrap(), &mut bytes)
            .unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn a_workbook_types_cells_by_their_value_not_their_look() {
        let database = fixture("kinds.db");
        let workbook = bytes(&SQLITE_TO_XLSX, &database, &sheet("numbers"));
        let sheet_xml = part(&workbook, "xl/worksheets/sheet1.xml");
        // Row by row as `make.py` inserts them, after the negative key.
        for wanted in [
            "<c r=\"B25\"><v>999999999999999</v></c>",
            "<c r=\"B26\" t=\"inlineStr\"><is><t xml:space=\"preserve\">1000000000000000</t></is></c>",
            "<c r=\"D37\" t=\"inlineStr\"><is><t xml:space=\"preserve\">007</t></is></c>",
            "<c r=\"D38\" t=\"inlineStr\"><is><t xml:space=\"preserve\">2024-01-05</t></is></c>",
            "<c r=\"D39\" t=\"inlineStr\"><is><t xml:space=\"preserve\">TRUE</t></is></c>",
            "<c r=\"B27\"/>",
        ] {
            assert!(sheet_xml.contains(wanted), "{wanted}");
        }
        let spreadsheet = bytes(&SQLITE_TO_ODS, &database, &sheet("numbers"));
        let content = part(&spreadsheet, "content.xml");
        assert!(content.contains("office:value-type=\"string\"><text:p>2024-01-05</text:p>"));
        assert!(content.contains("office:value-type=\"string\"><text:p>1000000000000000</text:p>"));
        assert!(content.contains("office:value-type=\"float\" office:value=\"999999999999999\""));
    }

    #[test]
    fn every_table_is_a_sheet() {
        let database = fixture("virtual.db");
        let options = ConvertOptions::default();
        let tables = convert(&SQLITE_TO_CSV, "virtual.db").parts;
        let named = |parts: &[(String, String)]| {
            let names: Vec<String> = parts.iter().map(|(name, _)| name.clone()).collect();
            names
        };
        let xlsx = bytes(&SQLITE_TO_XLSX, &database, &options);
        let back = convert_with(&XLSX_TO_CSV, &xlsx, &options).unwrap();
        assert_eq!(named(&back.parts), named(&tables));
        let ods = bytes(&SQLITE_TO_ODS, &database, &options);
        let back = convert_with(&ODS_TO_CSV, &ods, &options).unwrap();
        assert_eq!(named(&back.parts), named(&tables));
        // A name no sheet can have is reported.
        let kinds = convert_with(&SQLITE_TO_XLSX, &fixture("one-table.db"), &options).unwrap();
        assert!(kinds.losses.is_empty(), "{:?}", kinds.losses);
        let mut renamed = fixture("one-table.db");
        let at = |bytes: &[u8]| {
            let mut windows = bytes.windows(4);
            windows.position(|window| window == b"only")
        };
        while let Some(at) = at(&renamed) {
            renamed[at..at + 4].copy_from_slice(b"a:b?");
        }
        // The definition names no such table bare, and need not: only the
        // columns are read from it.
        let renamed = convert_with(&SQLITE_TO_XLSX, &renamed, &options).unwrap();
        assert_eq!(
            renamed.losses,
            ["table 'a:b?': its sheet is named 'a_b_', since a sheet cannot have that name"]
        );
    }
}

#[cfg(not(feature = "trimmed"))]
#[test]
fn numbers_types_cells_by_their_value() {
    use sublime::converters::numbers::NUMBERS_TO_XLSX;
    use sublime::converters::sqlite::{SQLITE_TO_MARKDOWN, SQLITE_TO_NUMBERS};
    let options = sheet("numbers");
    let run = |converter: &dyn Converter, input: &[u8], options: &ConvertOptions| {
        let mut sink = CollectingSink::new();
        let mut output = Vec::new();
        let mut source = Cursor::new(input);
        converter
            .convert(
                Input::Rewindable(&mut source),
                &mut output,
                &mut Context::new(&mut sink, options),
            )
            .unwrap();
        output
    };
    let numbers = run(&SQLITE_TO_NUMBERS, &fixture("kinds.db"), &options);
    let workbook = run(&NUMBERS_TO_XLSX, &numbers, &ConvertOptions::default());
    let archive = sublime::io::zip::ZipArchive::parse(&workbook).unwrap();
    let mut sheet_xml = Vec::new();
    let entry = archive.find("xl/worksheets/sheet1.xml").unwrap();
    archive.read(entry, &mut sheet_xml).unwrap();
    let sheet_xml = String::from_utf8(sheet_xml).unwrap();
    let cell = |reference: &str| {
        let start = sheet_xml.find(&format!("<c r=\"{reference}\"")).unwrap();
        let rest = &sheet_xml[start..];
        rest[..rest.find("</c>").unwrap_or(0)].to_string()
    };
    assert!(cell("B26").contains(">1000000000000000<"));
    assert!(cell("B26").contains("inlineStr"));
    assert!(cell("D38").contains("inlineStr") && cell("D38").contains("2024-01-05"));
    assert!(cell("D39").contains("inlineStr"));
    // 123456789012345.67 has more digits than text is typed with.
    assert!(
        cell("D34").contains("<v>123456789012345.67</v>"),
        "{}",
        cell("D34")
    );

    let markdown = run(
        &SQLITE_TO_MARKDOWN,
        &fixture("one-table.db"),
        &ConvertOptions::default(),
    );
    assert_eq!(
        String::from_utf8(markdown).unwrap(),
        "| a | b |\n| --- | --- |\n| 1 | x |\n| 2 | y,z |\n"
    );
}
