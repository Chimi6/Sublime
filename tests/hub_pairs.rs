//! The direct pairs between TOML, YAML, and XML produce the same document
//! the two-hop path through JSON produces (compared as JSON, since the
//! direct path keeps infinities and NaN as floats where JSON cannot), on
//! every fixture of the source format, and refuse exactly what it refuses.
#![cfg(any(feature = "data", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::converter::{ConvertError, ConvertOptions, Converter, Entry, Input};
use sublime::converters::hub;
use sublime::event::{Context, NullSink};

fn convert(converter: &dyn Converter, bytes: &[u8]) -> Result<Vec<u8>, ConvertError> {
    let options = ConvertOptions::default();
    let mut sink = NullSink;
    let mut context = Context::new(&mut sink, &options);
    let mut output = Vec::new();
    let mut cursor = std::io::Cursor::new(bytes);
    converter.convert(Input::Rewindable(&mut cursor), &mut output, &mut context)?;
    Ok(output)
}

fn fixtures(format: &str) -> Vec<(String, Vec<u8>)> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format);
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("fixture dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == format))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_stem()
                .expect("stem")
                .to_string_lossy()
                .to_string();
            (name, fs::read(&path).expect("read fixture"))
        })
        .collect()
}

/// Every source fixture through the direct pair and through JSON; the two
/// outputs are read back to JSON with `target_to_json` and compared.
fn check(
    format: &str,
    direct: Entry,
    to_json: &dyn Converter,
    from_json: &dyn Converter,
    target_to_json: &dyn Converter,
) {
    for (name, source) in fixtures(format) {
        // Infinities and NaN are floats on the direct path and strings on
        // the JSON route; the dedicated test below pins their spelling.
        let carries_infinities = source
            .windows(3)
            .any(|window| window == b"inf" || window == b"nan");
        if carries_infinities {
            continue;
        }
        let json = convert(to_json, &source).expect("source reads");
        let via_json = convert(from_json, &json);
        let straight = convert(direct.converter, &source);
        match (straight, via_json) {
            (Ok(straight), Ok(via_json)) => {
                let straight_json =
                    convert(target_to_json, &straight).expect("direct output reads back");
                let via_json_json =
                    convert(target_to_json, &via_json).expect("JSON-route output reads back");
                assert_eq!(
                    String::from_utf8_lossy(&straight_json),
                    String::from_utf8_lossy(&via_json_json),
                    "{}: {name}",
                    direct.name
                );
            }
            (Err(ConvertError::Unsupported(_)), Err(ConvertError::Unsupported(_))) => {}
            (straight, via_json) => panic!(
                "{}: {name}: direct {:?}, via JSON {:?}",
                direct.name,
                straight.map(|bytes| bytes.len()),
                via_json.map(|bytes| bytes.len())
            ),
        }
    }
}

#[test]
fn toml_pairs_match_the_json_route() {
    check(
        "toml",
        hub::TOML_TO_YAML.entry(),
        &hub::TOML_TO_JSON,
        &hub::JSON_TO_YAML,
        &hub::YAML_TO_JSON,
    );
    check(
        "toml",
        hub::TOML_TO_XML.entry(),
        &hub::TOML_TO_JSON,
        &hub::JSON_TO_XML,
        &hub::XML_TO_JSON,
    );
}

#[test]
fn yaml_pairs_match_the_json_route() {
    check(
        "yaml",
        hub::YAML_TO_TOML.entry(),
        &hub::YAML_TO_JSON,
        &hub::JSON_TO_TOML,
        &hub::TOML_TO_JSON,
    );
    check(
        "yaml",
        hub::YAML_TO_XML.entry(),
        &hub::YAML_TO_JSON,
        &hub::JSON_TO_XML,
        &hub::XML_TO_JSON,
    );
}

#[test]
fn xml_pairs_match_the_json_route() {
    check(
        "xml",
        hub::XML_TO_TOML.entry(),
        &hub::XML_TO_JSON,
        &hub::JSON_TO_TOML,
        &hub::TOML_TO_JSON,
    );
    check(
        "xml",
        hub::XML_TO_YAML.entry(),
        &hub::XML_TO_JSON,
        &hub::JSON_TO_YAML,
        &hub::YAML_TO_JSON,
    );
}

/// What the direct pairs keep that the JSON route cannot.
#[test]
fn direct_pairs_keep_infinities_and_nan_as_floats() {
    let yaml = convert(
        &hub::TOML_TO_YAML,
        b"a = inf
b = -inf
c = nan
d = 1979-05-27
",
    )
    .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&yaml),
        "a: .inf
b: -.inf
c: .nan
d: 1979-05-27
"
    );
    let toml = convert(
        &hub::YAML_TO_TOML,
        b"a: .inf
b: -.inf
c: .NaN
",
    )
    .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&toml),
        "a = inf
b = -inf
c = nan
"
    );
}

#[test]
fn the_planner_takes_the_direct_edge() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_sublime"))
        .args(["paths"])
        .output()
        .expect("run sublime");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("toml -> yaml: conditional via toml-to-yaml\n"),
        "{text}"
    );
    assert!(
        text.contains("xml -> yaml: conditional via xml-to-yaml\n"),
        "{text}"
    );
}

/// An XML declaration naming `encoding`, then `<item><name>` around the
/// Japanese in the bytes given.
fn japanese_xml(encoding: &str, japanese: &[u8]) -> Vec<u8> {
    let declaration = format!("<?xml version=\"1.0\" encoding=\"{encoding}\"?>\n<item><name>");
    let mut bytes = declaration.into_bytes();
    bytes.extend_from_slice(japanese);
    bytes.extend_from_slice(b"</name></item>\n");
    bytes
}

/// "寿司のすし" in Shift_JIS.
const SUSHI_SHIFT_JIS: &[u8] = b"\x8E\xF5\x8E\x69\x82\xCC\x82\xB7\x82\xB5";

/// XML in a Japanese encoding reads as the same tree whatever it is
/// written as: every pair reads XML with the one reader.
#[test]
fn japanese_xml_reads_the_same_on_every_target() {
    let euc_jp = b"\xBC\xF7\xBB\xCA\xA4\xCE\xA4\xB9\xA4\xB7";
    let iso_2022_jp = b"\x1B$B\x3C\x77\x3B\x4A\x24\x4E\x24\x39\x24\x37\x1B(B";
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/japanese-input/shift-jis.xml");
    let inputs = [
        ("Shift_JIS", japanese_xml("Shift_JIS", SUSHI_SHIFT_JIS)),
        ("EUC-JP", japanese_xml("EUC-JP", euc_jp)),
        ("ISO-2022-JP", japanese_xml("ISO-2022-JP", iso_2022_jp)),
        ("shift-jis.xml", fs::read(fixture).expect("read fixture")),
    ];
    for (name, xml) in inputs {
        let json = convert(&hub::XML_TO_JSON, &xml).expect("XML reads to JSON");
        let json = String::from_utf8(json).expect("UTF-8 JSON");
        assert!(json.contains("寿司"), "{name}: {json}");
        let targets: [(&dyn Converter, &dyn Converter); 2] = [
            (&hub::XML_TO_YAML, &hub::YAML_TO_JSON),
            (&hub::XML_TO_TOML, &hub::TOML_TO_JSON),
        ];
        for (direct, back) in targets {
            let written = match convert(direct, &xml) {
                Ok(written) => written,
                Err(error) => panic!("{name}: {error}"),
            };
            let read_back = convert(back, &written).expect("output reads back");
            assert_eq!(String::from_utf8_lossy(&read_back), json, "{name}");
        }
    }
}

/// The same holds for input that cannot be rewound (standard input).
#[test]
fn japanese_xml_reads_from_a_stream() {
    let xml = japanese_xml("Shift_JIS", SUSHI_SHIFT_JIS);
    let options = ConvertOptions::default();
    let mut sink = NullSink;
    let mut context = Context::new(&mut sink, &options);
    let mut output = Vec::new();
    let mut stream: &[u8] = &xml;
    hub::XML_TO_YAML
        .convert(Input::Stream(&mut stream), &mut output, &mut context)
        .expect("converts");
    assert_eq!(
        String::from_utf8_lossy(&output),
        "item:\n  name: 寿司のすし\n"
    );
}

/// TOML refuses a document that is not a table in the same words
/// whatever the document was read from.
#[test]
fn a_document_that_is_not_a_table_is_refused_in_the_same_words() {
    let cases: [(&[u8], &[u8]); 2] = [(b"[1, 2]", b"- 1\n- 2\n"), (b"7", b"7\n")];
    for (json, yaml) in cases {
        let from_json = convert(&hub::JSON_TO_TOML, json).expect_err("JSON refused");
        let from_yaml = convert(&hub::YAML_TO_TOML, yaml).expect_err("YAML refused");
        assert!(matches!(from_json, ConvertError::Unsupported(_)));
        assert_eq!(from_json.to_string(), from_yaml.to_string());
    }
}
