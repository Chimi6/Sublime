//! Numbers past 64 bits or a double, through every pair of data formats and
//! spreadsheets: each target keeps the digits or says what became of them.
#![cfg(not(feature = "trimmed"))]

use sublime::converter::{ConvertOptions, Input, MemoryParts};
use sublime::event::{CollectingSink, Context, Event};
use sublime::format::find_by_id;
use sublime::planner::{self, PlanOptions};
use sublime::registry;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Held {
    /// As written, and nothing said.
    Kept,
    /// Kept digit for digit as a string: a warning.
    Text,
    /// The same number without the zeros at its end: a warning.
    Zeros,
    /// The nearest double: a loss.
    Rounded,
}
use Held::{Kept, Rounded, Text, Zeros};

/// What each target makes of a number. The formats that hold any number as
/// text, and the spreadsheets, whose cells turn to text where a double
/// would not do, keep all: they are `KEEP_ALL`.
const TARGETS: [&str; 5] = ["toml", "plist", "bplist", "msgpack", "cbor"];
const KEEP_ALL: [&str; 10] = [
    "json", "jsonl", "yaml", "xml", "ini", "csv", "tsv", "xlsx", "ods", "numbers",
];
#[rustfmt::skip]
const TABLE: [(&str, [Held; 5]); 24] = [
    // written                          toml  plist bplist   msgpack  cbor
    ("9007199254740991",               [Kept, Kept, Kept,    Kept,    Kept]),
    ("9007199254740993",               [Kept, Kept, Kept,    Kept,    Kept]),
    ("-9007199254740993",              [Kept, Kept, Kept,    Kept,    Kept]),
    ("9223372036854775807",            [Kept, Kept, Kept,    Kept,    Kept]),
    ("-9223372036854775808",           [Kept, Kept, Kept,    Kept,    Kept]),
    ("9223372036854775808",            [Text, Kept, Kept,    Kept,    Kept]),
    ("-9223372036854775809",           [Text, Text, Text,    Text,    Kept]),
    ("12345678901234567890",           [Text, Kept, Kept,    Kept,    Kept]),
    ("18446744073709551615",           [Text, Kept, Kept,    Kept,    Kept]),
    ("18446744073709551616",           [Text, Text, Text,    Text,    Kept]),
    ("-18446744073709551616",          [Text, Text, Text,    Text,    Kept]),
    ("-18446744073709551617",          [Text, Text, Text,    Text,    Kept]),
    ("123456789012345678901234567890", [Text, Text, Text,    Text,    Kept]),
    ("0.5",                            [Kept, Kept, Kept,    Kept,    Kept]),
    ("0.30000000000000004",            [Kept, Kept, Kept,    Kept,    Kept]),
    ("0.12345678901234567890123",      [Kept, Kept, Rounded, Rounded, Kept]),
    ("-9007199254740993.5",            [Kept, Kept, Rounded, Rounded, Kept]),
    ("1e400",                          [Text, Kept, Text,    Text,    Kept]),
    ("-1e400",                         [Text, Kept, Text,    Text,    Kept]),
    ("1e-400",                         [Kept, Kept, Text,    Text,    Kept]),
    ("-0",                             [Kept, Kept, Kept,    Kept,    Kept]),
    ("1.10",                           [Kept, Kept, Zeros,   Zeros,   Zeros]),
    ("-1234.500",                      [Kept, Kept, Zeros,   Zeros,   Zeros]),
    ("0.00",                           [Kept, Kept, Zeros,   Zeros,   Zeros]),
];

fn held(number: &str, target: &str) -> Held {
    let Some(column) = TARGETS.iter().position(|name| *name == target) else {
        assert!(KEEP_ALL.contains(&target), "{target}");
        return Kept;
    };
    let row = TABLE.iter().find(|(written, _)| *written == number);
    row.expect("a row").1[column]
}

/// The output, its parts joined, and what was said of numbers changed.
fn convert(from: &str, to: &str, input: &[u8]) -> (Vec<u8>, Vec<(bool, String)>) {
    let formats = registry::all_formats();
    let format = |id: &str| find_by_id(id, &formats).expect("a format");
    let options = PlanOptions {
        strict: false,
        via: None,
    };
    let plan = planner::plan(
        registry::all_converters(),
        format(from),
        format(to),
        &options,
    )
    .unwrap_or_else(|error| panic!("{from} -> {to}: {error}"));
    let options = ConvertOptions::default();
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, &options);
    let mut parts = MemoryParts::default();
    let mut source = input;
    planner::execute_parts(&plan, Input::Stream(&mut source), &mut parts, &mut context)
        .unwrap_or_else(|error| panic!("{from} -> {to}: {error}"));
    let said = sink.events().iter().filter_map(|event| match event {
        Event::LossDetected { description, .. } => Some((true, description.clone())),
        Event::Warning { message } => Some((false, message.clone())),
        _ => None,
    });
    let said = said.filter(|(_, line)| line.starts_with(|first: char| first.is_ascii_digit()));
    let output = parts.parts.into_iter().flat_map(|(_, bytes)| bytes);
    (output.collect(), said.collect())
}

/// The output as text a number can be looked for in.
fn readable(format: &str, bytes: Vec<u8>) -> String {
    let bytes = match format {
        "msgpack" | "cbor" | "bplist" => convert(format, "json", &bytes).0,
        "xlsx" | "ods" | "numbers" => convert(format, "csv", &bytes).0,
        _ => bytes,
    };
    String::from_utf8(bytes).expect("utf-8")
}

/// Converts a file holding `number` and holds the result to `expected`.
fn check(from: &str, to: &str, input: &[u8], number: &str, expected: Held) {
    let pair = format!("{from} -> {to}, {number}");
    let (output, said) = convert(from, to, input);
    let output = readable(to, output);
    let has = |text: &str| output.contains(text);
    let is_text = has(&format!("\"{number}\"")) || has(&format!("<string>{number}<"));
    let words = match expected {
        Kept => {
            assert!(has(number), "{pair}: {output}");
            assert!(said.is_empty(), "{pair}: {said:?}");
            return;
        }
        Text => {
            assert!(is_text, "{pair}: {output}");
            (false, "written as text")
        }
        Zeros => {
            assert!(!has(number), "{pair}: {output}");
            (false, "lost the zeros at its end")
        }
        Rounded => {
            assert!(!has(number), "{pair}: {output}");
            (true, "rounded to the nearest")
        }
    };
    assert_eq!(said.len(), 1, "{pair}: {said:?}");
    let (is_loss, line) = &said[0];
    assert_eq!(*is_loss, words.0, "{pair}: {line}");
    assert!(
        line.starts_with("1 number ") && line.contains(words.1),
        "{pair}: {line}"
    );
    assert!(line.ends_with(&format!("({number})")), "{pair}: {line}");
}

/// All targets but `from`; INI has no arrays, so it is told apart.
fn targets(from: &str) -> impl Iterator<Item = &'static str> {
    let all = TARGETS.into_iter().chain(KEEP_ALL);
    all.filter(move |to| *to != from)
}

/// A file of `format` with the number in a table that is in an array.
fn typed_source(format: &str, number: &str) -> Vec<u8> {
    let text = match format {
        "json" => format!("{{\"t\":[{{\"v\":{number}}}]}}"),
        "yaml" => format!("t:\n  - v: {number}\n"),
        "toml" => format!("[[t]]\nv = {number}\n"),
        "plist" => {
            let is_real = number.contains(['.', 'e']);
            let kind = if is_real { "real" } else { "integer" };
            format!(
                "<plist version=\"1.0\"><dict><key>t</key><array><dict><key>v</key>\
                 <{kind}>{number}</{kind}></dict></array></dict></plist>"
            )
        }
        // The binary formats are read from what their writers make.
        _ => return convert("json", format, &typed_source("json", number)).0,
    };
    text.into_bytes()
}

#[test]
fn numbers_from_every_typed_format_are_kept_or_reported() {
    for from in ["json", "yaml", "toml", "plist", "bplist", "msgpack", "cbor"] {
        for (number, _) in TABLE {
            // A plist has no integers past 64 bits to read.
            let is_integer = !number.contains(['.', 'e']);
            if from == "plist" && is_integer && held(number, "plist") == Text {
                continue;
            }
            // What a binary format does not hold as a number is no number.
            let is_binary = ["bplist", "msgpack", "cbor"].contains(&from);
            if is_binary && held(number, from) != Kept {
                continue;
            }
            // An integer's minus zero is a float's there.
            if is_binary && number == "-0" {
                continue;
            }
            let input = typed_source(from, number);
            for to in targets(from) {
                check(from, to, &input, number, held(number, to));
            }
        }
    }
}

#[test]
fn numbers_in_json_lines_are_kept_or_reported() {
    for (number, _) in TABLE {
        let input = format!("{{\"v\":{number}}}\n{{\"v\":1}}\n");
        // An array is no document for these two.
        for to in targets("jsonl").filter(|to| !["toml", "ini"].contains(to)) {
            check("jsonl", to, input.as_bytes(), number, held(number, to));
        }
    }
}

/// Values of these are strings, which every target holds.
#[test]
fn numbers_from_formats_of_text_are_kept() {
    for (number, _) in TABLE {
        for from in ["csv", "tsv", "xml", "ini"] {
            let is_table = from.ends_with("sv");
            let input = match from {
                "xml" => format!("<r><v>{number}</v></r>"),
                "ini" => format!("[r]\nv = {number}\n"),
                _ => format!("v\n{number}\n"),
            };
            let refuses = |to: &str| match is_table {
                true => ["toml", "ini"].contains(&to),
                false => ["jsonl", "csv", "tsv", "xlsx", "ods", "numbers"].contains(&to),
            };
            for to in targets(from).filter(|to| !refuses(to)) {
                check(from, to, input.as_bytes(), number, Kept);
            }
        }
        for from in ["xlsx", "ods", "numbers"] {
            let workbook = convert("csv", from, format!("v\n{number}\n").as_bytes()).0;
            for to in targets(from).filter(|to| !["toml", "ini"].contains(to)) {
                check(from, to, &workbook, number, Kept);
            }
        }
    }
}

#[test]
fn numbers_changed_are_counted_and_the_first_is_named() {
    let long = "1".repeat(5000);
    let input =
        format!("[0.1234567890123456789, 1.5, 9007199254740993.0, 1e999, {long}, 2.50, 3.50, 4.5]");
    let (_, said) = convert("json", "msgpack", input.as_bytes());
    assert_eq!(
        said,
        [
            (
                true,
                "2 numbers were rounded to the nearest 64-bit float \
                 (the first: 0.1234567890123456789)"
            ),
            (
                false,
                "2 numbers the format has no number for were written as text (the first: 1e999)"
            ),
            (
                false,
                "2 numbers lost the zeros at their end, not their value (the first: 2.50)"
            ),
        ]
        .map(|(is_loss, line)| (is_loss, line.to_string()))
    );
    let (_, said) = convert("json", "cbor", format!("[{long}]").as_bytes());
    let shown = &long[..40];
    let expected = format!(
        "1 number the format has no number for was written as text ({shown}..., 5000 characters)"
    );
    assert_eq!(said, [(false, expected)]);
}

#[test]
fn cbor_numbers_are_the_specifications() {
    // RFC 8949, appendix A and section 3.4.4.
    for (number, bytes) in [
        ("18446744073709551615", "1bffffffffffffffff"),
        ("18446744073709551616", "c249010000000000000000"),
        ("-18446744073709551616", "3bffffffffffffffff"),
        ("-18446744073709551617", "c349010000000000000000"),
        ("1e400", "c48219019001"),
        (
            "0.12345678901234567890123",
            "c48236c24a029d42b64e76714244cb",
        ),
        ("-0", "f98000"),
    ] {
        let hex: String = convert("json", "cbor", number.as_bytes())
            .0
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hex, bytes, "{number}");
    }
    let read = |bytes: &[u8]| String::from_utf8(convert("cbor", "json", bytes).0).expect("utf-8");
    assert_eq!(read(&[0xc4, 0x82, 0x21, 0x19, 0x6a, 0xb3]), "273.15");
    assert_eq!(read(&[0xc4, 0x82, 0x21, 0x18, 0x6e]), "1.10");
}

#[test]
fn yaml_numbers_are_numbers_to_yaml_1_1_too() {
    let write = |number: &str| {
        let bytes = convert("json", "yaml", number.as_bytes()).0;
        String::from_utf8(bytes).expect("utf-8").trim().to_string()
    };
    assert_eq!(write("1.2345678901234567e25"), "1.2345678901234567e+25");
    assert_eq!(write("12345678901234567E3"), "12345678901234567.0e+3");
    assert_eq!(write("1e400"), "1e400");
    let read = |yaml: &str| String::from_utf8(convert("yaml", "json", yaml.as_bytes()).0);
    let json = read("[+1.10, .50, 007.50, !!float 9007199254740993]\n");
    let expected = "[1.10,0.50,7.50,9007199254740993.0]";
    assert_eq!(json.expect("utf-8"), expected);
}

/// The specification wants an error where the digits cannot be held.
#[test]
fn toml_integers_past_64_bits_are_read_in_full() {
    let toml = b"a = +99_999_999_999_999_999_999\nb = 0xffffffffffffffff\n";
    let (json, said) = convert("toml", "json", toml);
    let expected = "{\"a\":99999999999999999999,\"b\":18446744073709551615}";
    assert_eq!(String::from_utf8(json).expect("utf-8"), expected);
    assert!(said.is_empty(), "{said:?}");
}

#[test]
fn yaml_hexadecimal_and_octal_are_read_in_full() {
    let read = |yaml: &str| {
        let (json, said) = convert("yaml", "json", yaml.as_bytes());
        assert!(said.is_empty(), "{said:?}");
        String::from_utf8(json).expect("utf-8")
    };
    let long = format!("0x1{}", "0".repeat(32));
    for (written, expected) in [
        ("0x7fffffffffffffff", "9223372036854775807"),
        ("0xffffffffffffffff", "18446744073709551615"),
        ("0x10000000000000000", "18446744073709551616"),
        (long.as_str(), "340282366920938463463374607431768211456"),
        ("0o2000000000000000000000", "18446744073709551616"),
        ("!!int 0xfffffffffffffffe", "18446744073709551614"),
        ("!!float 0xffffffffffffffff", "18446744073709551615.0"),
        ("\"0xffffffffffffffff\"", "\"0xffffffffffffffff\""),
        ("0xfffffffffffffffg", "\"0xfffffffffffffffg\""),
    ] {
        assert_eq!(read(&format!("- {written}\n")), format!("[{expected}]"));
    }
    // A string that reads as one is quoted.
    let (yaml, _) = convert("json", "yaml", b"[\"0xffffffffffffffff\"]");
    assert_eq!(yaml, b"- \"0xffffffffffffffff\"\n");
}

/// The formats that came beside the hub: arrays, and the text of cards and
/// calendars.
#[test]
fn arrays_cards_and_calendars_keep_their_digits() {
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).expect("utf-8");
    let quiet = |from: &str, to: &str, input: &[u8]| {
        let (output, said) = convert(from, to, input);
        assert!(said.is_empty(), "{from} -> {to}: {said:?}");
        output
    };
    for table in [
        "18446744073709551615\n9007199254740993\n0\n",
        "-9223372036854775808\n9223372036854775807\n",
        "0.30000000000000004\n123456789012345680.0\n5e-324\n1.7976931348623157e308\n",
    ] {
        let array = quiet("csv", "npy", table.as_bytes());
        assert_eq!(text(quiet("npy", "csv", &array)), table);
        let json = text(quiet("npy", "json", &array));
        assert_eq!(json, format!("[{}]", table.trim_end().replace('\n', ",")));
        // A cell whose number would not do is text: the digits are there.
        let sheet = convert("npy", "xlsx", &array).0;
        let back = text(quiet("xlsx", "csv", &sheet));
        for number in table.lines().filter(|number| !number.contains("e308")) {
            let number = number.strip_suffix(".0").unwrap_or(number);
            assert!(back.lines().any(|cell| cell == number), "{number}: {back}");
        }
    }
    let (_, said) = convert("csv", "npy", b"0.12345678901234567890123\n0.5\n");
    assert!(matches!(said.as_slice(), [(true, _)]), "{said:?}");
    let property = |value: &str| format!("[{{\"name\":\"X-A\",\"value\":{value}}}]");
    for number in ["12345678901234567890", "0.12345678901234567890123", "1.10"] {
        let card = format!(
            "[{{\"version\":\"4.0\",\"properties\":{}}}]",
            property(number)
        );
        let written = text(convert("json", "vcf", card.as_bytes()).0);
        assert!(written.contains(&format!("X-A:{number}\r\n")), "{written}");
        let calendar = format!(
            "[{{\"component\":\"VCALENDAR\",\"properties\":{}}}]",
            property(number)
        );
        let written = text(convert("json", "ics", calendar.as_bytes()).0);
        assert!(written.contains(&format!("X-A:{number}\r\n")), "{written}");
    }
}
