//! Runs the built binary as a subprocess and checks stdout, stderr, and exit codes.
#![cfg(not(feature = "trimmed"))]

mod scratch;

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use scratch::Scratch;

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_sublime"))
}

fn fixture(relative: &str) -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/fixtures");
    path.push(relative);
    path
}

fn run(args: &[&str]) -> Output {
    Command::new(binary())
        .args(args)
        .env_remove("SUBLIME_LOG")
        .env("NO_COLOR", "1")
        .output()
        .expect("binary runs")
}

fn run_with_stdin(args: &[&str], stdin_bytes: &[u8]) -> Output {
    let mut child = Command::new(binary())
        .args(args)
        .env_remove("SUBLIME_LOG")
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("binary spawns");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        let written = stdin.write_all(stdin_bytes);
        if let Err(error) = written {
            let is_broken_pipe = error.kind() == std::io::ErrorKind::BrokenPipe;
            assert!(is_broken_pipe, "write stdin: {error}");
        }
    }
    child.wait_with_output().expect("wait")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf8 stdout")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("utf8 stderr")
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("exit code")
}

fn temp_path(name: &str) -> Scratch {
    Scratch::new(&format!("test-{name}"))
}

#[test]
fn convert_csv_to_json_via_extension() {
    let input = fixture("csv/simple.csv");
    let output = run(&["convert", input.to_str().unwrap(), "--to", "json"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "[{\"name\":\"Ada\",\"age\":\"36\",\"city\":\"London\"},{\"name\":\"Lin\",\"age\":\"29\",\"city\":\"Taipei\"}]"
    );
    assert_eq!(stderr(&output), "");
}

#[test]
fn convert_writes_output_file_and_infers_format_from_it() {
    let input = fixture("csv/simple.csv");
    let target = temp_path("out.json");
    let output = run(&["convert", input.to_str().unwrap(), target.to_str().unwrap()]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let written = std::fs::read_to_string(&target).expect("output file");
    assert!(written.starts_with("[{\"name\":\"Ada\""));
    let _ = std::fs::remove_file(&target);
}

#[test]
fn convert_from_stdin_requires_from_flag() {
    let output = run_with_stdin(&["convert", "-", "--to", "json"], b"a\n1\n");
    assert_eq!(code(&output), 4);
    assert!(stderr(&output).contains("--from"));
    let ok = run_with_stdin(
        &["convert", "-", "--from", "csv", "--to", "json"],
        b"a\n1\n",
    );
    assert_eq!(code(&ok), 0);
    assert_eq!(stdout(&ok), "[{\"a\":\"1\"}]");
}

#[test]
fn ragged_rows_exit_with_loss_and_report_it() {
    let input = fixture("csv/ragged.csv");
    let output = run(&["convert", input.to_str().unwrap(), "--to", "json"]);
    assert_eq!(code(&output), 2);
    assert_eq!(
        stdout(&output),
        "[{\"a\":\"1\",\"b\":\"2\"},{\"a\":\"3\",\"b\":\"4\",\"c\":\"5\"}]"
    );
    let diagnostics = stderr(&output);
    assert!(diagnostics.contains("warning:"), "{diagnostics}");
    assert!(diagnostics.contains("loss: csv-to-json"), "{diagnostics}");
}

#[test]
fn quiet_silences_diagnostics() {
    let input = fixture("csv/ragged.csv");
    let output = run(&["-q", "convert", input.to_str().unwrap(), "--to", "json"]);
    assert_eq!(code(&output), 2);
    assert_eq!(stderr(&output), "");
}

#[test]
fn json_log_format_emits_events_as_lines() {
    let input = fixture("csv/ragged.csv");
    let output = run(&[
        "--log-format",
        "json",
        "convert",
        input.to_str().unwrap(),
        "--to",
        "json",
    ]);
    assert_eq!(code(&output), 2);
    let diagnostics = stderr(&output);
    let mut saw_path = false;
    let mut saw_loss = false;
    for line in diagnostics.lines() {
        assert!(
            line.starts_with('{') && line.ends_with('}'),
            "not a JSON line: {line}"
        );
        if line.contains("\"event\":\"path_chosen\"") {
            saw_path = true;
        }
        if line.contains("\"event\":\"loss\"") {
            saw_loss = true;
        }
    }
    assert!(saw_path && saw_loss, "{diagnostics}");
}

#[test]
fn verbose_shows_steps_and_timing() {
    let input = fixture("csv/simple.csv");
    let output = run(&["-v", "convert", input.to_str().unwrap(), "--to", "json"]);
    assert_eq!(code(&output), 0);
    let diagnostics = stderr(&output);
    assert!(
        diagnostics.contains("path: csv -> json via csv-to-json (lossless)"),
        "{diagnostics}"
    );
    assert!(
        diagnostics.contains("step: csv-to-json finished in"),
        "{diagnostics}"
    );
}

#[test]
fn env_var_sets_verbosity() {
    let input = fixture("csv/simple.csv");
    let output = Command::new(binary())
        .args(["convert", input.to_str().unwrap(), "--to", "json"])
        .env("SUBLIME_LOG", "verbose")
        .env("NO_COLOR", "1")
        .output()
        .expect("runs");
    assert!(stderr(&output).contains("step:"));
}

#[test]
fn json_to_csv_round_trip_of_flat_fixture() {
    let input = fixture("json/flat.json");
    let output = run(&["convert", input.to_str().unwrap(), "--to", "csv"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "name,age\nAda,36\nLin,29\n");
}

#[test]
fn json_to_csv_reports_nested_and_scalar_losses() {
    let nested = run(&[
        "convert",
        fixture("json/nested.json").to_str().unwrap(),
        "--to",
        "csv",
    ]);
    assert_eq!(code(&nested), 2);
    assert!(stderr(&nested).contains("nested value"));
    let scalars = run(&[
        "convert",
        fixture("json/scalars.json").to_str().unwrap(),
        "--to",
        "csv",
    ]);
    assert_eq!(code(&scalars), 2);
    assert_eq!(stdout(&scalars), "n,t,z\n1.5,true,\n-2e3,false,\n");
}

#[test]
fn json_not_array_is_an_error() {
    let output = run(&[
        "convert",
        fixture("json/not_array.json").to_str().unwrap(),
        "--to",
        "csv",
    ]);
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("sublime: error:"));
}

#[test]
fn failed_conversion_removes_partial_output_file() {
    let target = temp_path("partial.csv");
    let output = run(&[
        "convert",
        fixture("json/not_array.json").to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    assert_eq!(code(&output), 1);
    assert!(!target.exists());
}

#[test]
fn csv_round_trips_through_json() {
    let first = run(&[
        "convert",
        fixture("csv/quoted.csv").to_str().unwrap(),
        "--to",
        "json",
    ]);
    assert_eq!(code(&first), 0);
    let back = run_with_stdin(
        &["convert", "-", "--from", "json", "--to", "csv"],
        &first.stdout,
    );
    assert_eq!(code(&back), 0, "stderr: {}", stderr(&back));
    let original = std::fs::read_to_string(fixture("csv/quoted.csv")).unwrap();
    assert_eq!(stdout(&back), original);
}

#[test]
fn bom_and_crlf_are_handled() {
    let output = run(&[
        "convert",
        fixture("csv/bom_crlf.csv").to_str().unwrap(),
        "--to",
        "json",
    ]);
    assert_eq!(code(&output), 0);
    assert_eq!(
        stdout(&output),
        "[{\"id\":\"1\",\"value\":\"x\"},{\"id\":\"2\",\"value\":\"y\"}]"
    );
}

#[test]
fn unicode_passes_through() {
    let output = run(&[
        "convert",
        fixture("csv/unicode.csv").to_str().unwrap(),
        "--to",
        "json",
    ]);
    assert_eq!(code(&output), 0);
    assert_eq!(
        stdout(&output),
        "[{\"word\":\"héllo\",\"mark\":\"✓\"},{\"word\":\"日本\",\"mark\":\"語\"}]"
    );
}

#[test]
fn empty_and_header_only_csv_produce_empty_arrays() {
    for name in ["csv/empty.csv", "csv/header_only.csv"] {
        let output = run(&["convert", fixture(name).to_str().unwrap(), "--to", "json"]);
        assert_eq!(code(&output), 0, "{name}");
        assert_eq!(stdout(&output), "[]", "{name}");
    }
}

#[test]
fn check_reports_fidelity_and_exit_codes() {
    let lossless = run(&["check", "csv", "json"]);
    assert_eq!(code(&lossless), 0);
    assert_eq!(
        stdout(&lossless),
        "csv -> json\n  1. csv-to-json (native, lossless)\nfidelity: lossless\noptions: --delimiter\n"
    );

    let conditional = run(&["check", "json", "csv"]);
    assert_eq!(code(&conditional), 2);
    assert!(stdout(&conditional).contains("fidelity: conditional"));

    let strict = run(&["check", "json", "csv", "--strict"]);
    assert_eq!(code(&strict), 3);
    assert!(stderr(&strict).contains("json-to-csv"));

    let unknown = run(&["check", "csv", "pdoc"]);
    assert_eq!(code(&unknown), 4);

    let same = run(&["check", "csv", "csv"]);
    assert_eq!(code(&same), 4);
}

#[test]
fn check_json_output() {
    let output = run(&["--log-format", "json", "check", "csv", "json"]);
    assert_eq!(code(&output), 0);
    assert_eq!(
        stdout(&output),
        "{\"from\":\"csv\",\"to\":\"json\",\"fidelity\":\"lossless\",\"options\":[\"--delimiter\"],\"hops\":[{\"converter\":\"csv-to-json\",\"from\":\"csv\",\"to\":\"json\",\"tier\":\"native\",\"fidelity\":\"lossless\",\"description\":null}]}\n"
    );
}

#[test]
fn formats_and_paths_list_the_registry() {
    let formats = run(&["formats"]);
    assert_eq!(code(&formats), 0);
    assert!(stdout(&formats).contains("csv"));
    assert!(stdout(&formats).contains("json"));

    let paths = run(&["paths"]);
    assert_eq!(code(&paths), 0);
    assert_eq!(
        stdout(&paths),
        "3gp -> aac: conditional via 3gp-to-aac\n3gp -> aiff: conditional via 3gp-to-aiff\n3gp -> flac: conditional via 3gp-to-flac\n3gp -> m4a: conditional via 3gp-to-m4a\n3gp -> mkv: conditional via 3gp-to-mkv\n3gp -> mov: conditional via 3gp-to-mov\n3gp -> mp3: conditional via 3gp-to-mp3\n3gp -> mp4: conditional via 3gp-to-mp4\n3gp -> ogg: conditional via 3gp-to-aiff -> aiff-to-flac -> flac-to-ogg\n3gp -> srt: lossy via 3gp-to-srt\n3gp -> vtt: lossy via 3gp-to-vtt\n3gp -> wav: conditional via 3gp-to-wav\naac -> aiff: conditional via aac-to-aiff\naac -> flac: conditional via aac-to-flac\naac -> m4a: conditional via aac-to-m4a\naac -> mkv: conditional via aac-to-mkv\naac -> mov: conditional via aac-to-mov\naac -> mp3: lossy via aac-to-mp3\naac -> mp4: conditional via aac-to-mp4\naac -> ogg: conditional via aac-to-flac -> flac-to-ogg\naac -> wav: conditional via aac-to-wav\naiff -> aac: lossy via aiff-to-aac\naiff -> flac: conditional via aiff-to-flac\naiff -> m4a: lossy via aiff-to-m4a\naiff -> mkv: conditional via aiff-to-flac -> flac-to-mkv\naiff -> mov: conditional via aiff-to-flac -> flac-to-mov\naiff -> mp3: lossy via aiff-to-mp3\naiff -> mp4: conditional via aiff-to-flac -> flac-to-mp4\naiff -> ogg: conditional via aiff-to-flac -> flac-to-ogg\naiff -> wav: conditional via aiff-to-wav\napng -> bmp: conditional via apng-to-bmp\napng -> gif: conditional via apng-to-gif\napng -> heic: lossy via apng-to-heic\napng -> ico: conditional via apng-to-ico\napng -> jpeg: lossy via apng-to-jpeg\napng -> pam: conditional via apng-to-pam\napng -> pbm: lossy via apng-to-pbm\napng -> pdf: conditional via apng-to-pdf\napng -> pgm: conditional via apng-to-pgm\napng -> png: conditional via apng-to-png\napng -> ppm: conditional via apng-to-ppm\napng -> qoi: conditional via apng-to-qoi\napng -> svg: lossy via apng-to-svg\napng -> tga: conditional via apng-to-tga\napng -> tiff: conditional via apng-to-tiff\napng -> webp: conditional via apng-to-webp\nass -> srt: lossy via ass-to-srt\nass -> vtt: lossy via ass-to-vtt\nbmp -> apng: lossless via bmp-to-apng\nbmp -> gif: conditional via bmp-to-gif\nbmp -> heic: lossy via bmp-to-heic\nbmp -> ico: conditional via bmp-to-ico\nbmp -> jpeg: lossy via bmp-to-jpeg\nbmp -> pam: lossless via bmp-to-pam\nbmp -> pbm: lossy via bmp-to-pbm\nbmp -> pdf: lossless via bmp-to-pdf\nbmp -> pgm: conditional via bmp-to-pgm\nbmp -> png: lossless via bmp-to-png\nbmp -> ppm: conditional via bmp-to-ppm\nbmp -> qoi: lossless via bmp-to-qoi\nbmp -> svg: lossy via bmp-to-svg\nbmp -> tga: lossless via bmp-to-tga\nbmp -> tiff: lossless via bmp-to-tiff\nbmp -> webp: lossless via bmp-to-webp\nbplist -> cbor: conditional via bplist-to-cbor\nbplist -> csv: conditional via bplist-to-json -> json-to-csv\nbplist -> docx: conditional via bplist-to-json -> json-to-markdown -> markdown-to-docx\nbplist -> epub: lossy via bplist-to-json -> json-to-markdown -> markdown-to-epub\nbplist -> html: conditional via bplist-to-json -> json-to-markdown -> markdown-to-html\nbplist -> ics: conditional via bplist-to-json -> json-to-ics\nbplist -> ini: conditional via bplist-to-json -> json-to-ini\nbplist -> json: conditional via bplist-to-json\nbplist -> jsonl: conditional via bplist-to-json -> json-to-jsonl\nbplist -> markdown: conditional via bplist-to-json -> json-to-markdown\nbplist -> markdown-json: conditional via bplist-to-json -> json-to-markdown -> markdown-to-json\nbplist -> msgpack: conditional via bplist-to-msgpack\nbplist -> npy: conditional via bplist-to-json -> json-to-csv -> csv-to-npy\nbplist -> numbers: conditional via bplist-to-json -> json-to-numbers\nbplist -> ods: conditional via bplist-to-json -> json-to-ods\nbplist -> odt: lossy via bplist-to-json -> json-to-markdown -> markdown-to-odt\nbplist -> pages: lossy via bplist-to-json -> json-to-markdown -> markdown-to-pages\nbplist -> pages-json: lossy via bplist-to-json -> json-to-markdown -> markdown-to-pages -> pages-to-json\nbplist -> pdf: conditional via bplist-to-json -> json-to-markdown -> markdown-to-pdf\nbplist -> plist: conditional via bplist-to-plist\nbplist -> rtf: lossy via bplist-to-json -> json-to-markdown -> markdown-to-rtf\nbplist -> text: lossy via bplist-to-json -> json-to-markdown -> markdown-to-text\nbplist -> toml: conditional via bplist-to-json -> json-to-toml\nbplist -> tsv: conditional via bplist-to-json -> json-to-tsv\nbplist -> vcf: conditional via bplist-to-json -> json-to-vcf\nbplist -> xlsx: conditional via bplist-to-json -> json-to-xlsx\nbplist -> xml: conditional via bplist-to-json -> json-to-xml\nbplist -> yaml: conditional via bplist-to-json -> json-to-yaml\ncbor -> bplist: conditional via cbor-to-bplist\ncbor -> csv: conditional via cbor-to-json -> json-to-csv\ncbor -> docx: conditional via cbor-to-json -> json-to-markdown -> markdown-to-docx\ncbor -> epub: lossy via cbor-to-json -> json-to-markdown -> markdown-to-epub\ncbor -> html: conditional via cbor-to-json -> json-to-markdown -> markdown-to-html\ncbor -> ics: conditional via cbor-to-json -> json-to-ics\ncbor -> ini: conditional via cbor-to-json -> json-to-ini\ncbor -> json: conditional via cbor-to-json\ncbor -> jsonl: conditional via cbor-to-json -> json-to-jsonl\ncbor -> markdown: conditional via cbor-to-json -> json-to-markdown\ncbor -> markdown-json: conditional via cbor-to-json -> json-to-markdown -> markdown-to-json\ncbor -> msgpack: conditional via cbor-to-msgpack\ncbor -> npy: conditional via cbor-to-json -> json-to-csv -> csv-to-npy\ncbor -> numbers: conditional via cbor-to-json -> json-to-numbers\ncbor -> ods: conditional via cbor-to-json -> json-to-ods\ncbor -> odt: lossy via cbor-to-json -> json-to-markdown -> markdown-to-odt\ncbor -> pages: lossy via cbor-to-json -> json-to-markdown -> markdown-to-pages\ncbor -> pages-json: lossy via cbor-to-json -> json-to-markdown -> markdown-to-pages -> pages-to-json\ncbor -> pdf: conditional via cbor-to-json -> json-to-markdown -> markdown-to-pdf\ncbor -> plist: conditional via cbor-to-plist\ncbor -> rtf: lossy via cbor-to-json -> json-to-markdown -> markdown-to-rtf\ncbor -> text: lossy via cbor-to-json -> json-to-markdown -> markdown-to-text\ncbor -> toml: conditional via cbor-to-json -> json-to-toml\ncbor -> tsv: conditional via cbor-to-json -> json-to-tsv\ncbor -> vcf: conditional via cbor-to-json -> json-to-vcf\ncbor -> xlsx: conditional via cbor-to-json -> json-to-xlsx\ncbor -> xml: conditional via cbor-to-json -> json-to-xml\ncbor -> yaml: conditional via cbor-to-json -> json-to-yaml\ncsv -> bplist: conditional via csv-to-json -> json-to-bplist\ncsv -> cbor: conditional via csv-to-json -> json-to-cbor\ncsv -> docx: conditional via csv-to-markdown -> markdown-to-docx\ncsv -> epub: lossy via csv-to-markdown -> markdown-to-epub\ncsv -> html: conditional via csv-to-markdown -> markdown-to-html\ncsv -> ics: conditional via csv-to-ics\ncsv -> ini: conditional via csv-to-json -> json-to-ini\ncsv -> json: lossless via csv-to-json\ncsv -> jsonl: lossless via csv-to-jsonl\ncsv -> markdown: conditional via csv-to-markdown\ncsv -> markdown-json: conditional via csv-to-markdown -> markdown-to-json\ncsv -> msgpack: conditional via csv-to-json -> json-to-msgpack\ncsv -> npy: conditional via csv-to-npy\ncsv -> numbers: conditional via csv-to-numbers\ncsv -> ods: conditional via csv-to-ods\ncsv -> odt: lossy via csv-to-markdown -> markdown-to-odt\ncsv -> pages: lossy via csv-to-markdown -> markdown-to-pages\ncsv -> pages-json: lossy via csv-to-markdown -> markdown-to-pages -> pages-to-json\ncsv -> pdf: conditional via csv-to-markdown -> markdown-to-pdf\ncsv -> plist: conditional via csv-to-json -> json-to-plist\ncsv -> rtf: lossy via csv-to-markdown -> markdown-to-rtf\ncsv -> text: lossy via csv-to-markdown -> markdown-to-text\ncsv -> toml: conditional via csv-to-json -> json-to-toml\ncsv -> tsv: lossless via csv-to-tsv\ncsv -> vcf: conditional via csv-to-vcf\ncsv -> xlsx: conditional via csv-to-xlsx\ncsv -> xml: conditional via csv-to-json -> json-to-xml\ncsv -> yaml: conditional via csv-to-json -> json-to-yaml\ncur -> apng: conditional via cur-to-apng\ncur -> bmp: conditional via cur-to-bmp\ncur -> gif: conditional via cur-to-gif\ncur -> heic: lossy via cur-to-heic\ncur -> ico: conditional via cur-to-ico\ncur -> jpeg: lossy via cur-to-jpeg\ncur -> pam: conditional via cur-to-pam\ncur -> pbm: lossy via cur-to-pbm\ncur -> pdf: conditional via cur-to-pdf\ncur -> pgm: conditional via cur-to-pgm\ncur -> png: conditional via cur-to-png\ncur -> ppm: conditional via cur-to-ppm\ncur -> qoi: conditional via cur-to-qoi\ncur -> svg: lossy via cur-to-svg\ncur -> tga: conditional via cur-to-tga\ncur -> tiff: conditional via cur-to-tiff\ncur -> webp: conditional via cur-to-webp\ndocx -> bplist: lossy via docx-to-markdown -> markdown-tables-to-json -> json-to-bplist\ndocx -> cbor: lossy via docx-to-markdown -> markdown-tables-to-json -> json-to-cbor\ndocx -> csv: lossy via docx-to-markdown -> markdown-to-csv\ndocx -> epub: lossy via docx-to-epub\ndocx -> html: lossy via docx-to-html\ndocx -> ics: lossy via docx-to-markdown -> markdown-to-csv -> csv-to-ics\ndocx -> ini: lossy via docx-to-markdown -> markdown-tables-to-json -> json-to-ini\ndocx -> json: lossy via docx-to-markdown -> markdown-tables-to-json\ndocx -> jsonl: lossy via docx-to-markdown -> markdown-to-csv -> csv-to-jsonl\ndocx -> markdown: lossy via docx-to-markdown\ndocx -> markdown-json: lossy via docx-to-markdown -> markdown-to-json\ndocx -> msgpack: lossy via docx-to-markdown -> markdown-tables-to-json -> json-to-msgpack\ndocx -> npy: lossy via docx-to-markdown -> markdown-to-csv -> csv-to-npy\ndocx -> numbers: lossy via docx-to-markdown -> markdown-to-numbers\ndocx -> ods: lossy via docx-to-markdown -> markdown-to-ods\ndocx -> odt: lossy via docx-to-odt\ndocx -> pages: lossy via docx-to-pages\ndocx -> pages-json: lossy via docx-to-pages -> pages-to-json\ndocx -> pdf: conditional via docx-to-pdf\ndocx -> plist: lossy via docx-to-markdown -> markdown-tables-to-json -> json-to-plist\ndocx -> rtf: lossy via docx-to-rtf\ndocx -> text: lossy via docx-to-text\ndocx -> toml: lossy via docx-to-markdown -> markdown-tables-to-json -> json-to-toml\ndocx -> tsv: lossy via docx-to-markdown -> markdown-to-tsv\ndocx -> vcf: lossy via docx-to-markdown -> markdown-to-csv -> csv-to-vcf\ndocx -> xlsx: lossy via docx-to-markdown -> markdown-to-xlsx\ndocx -> xml: lossy via docx-to-markdown -> markdown-tables-to-json -> json-to-xml\ndocx -> yaml: lossy via docx-to-markdown -> markdown-tables-to-json -> json-to-yaml\nepub -> bplist: lossy via epub-to-markdown -> markdown-tables-to-json -> json-to-bplist\nepub -> cbor: lossy via epub-to-markdown -> markdown-tables-to-json -> json-to-cbor\nepub -> csv: lossy via epub-to-markdown -> markdown-to-csv\nepub -> docx: lossy via epub-to-docx\nepub -> html: lossy via epub-to-html\nepub -> ics: lossy via epub-to-markdown -> markdown-to-csv -> csv-to-ics\nepub -> ini: lossy via epub-to-markdown -> markdown-tables-to-json -> json-to-ini\nepub -> json: lossy via epub-to-markdown -> markdown-tables-to-json\nepub -> jsonl: lossy via epub-to-markdown -> markdown-to-csv -> csv-to-jsonl\nepub -> markdown: lossy via epub-to-markdown\nepub -> markdown-json: lossy via epub-to-markdown -> markdown-to-json\nepub -> msgpack: lossy via epub-to-markdown -> markdown-tables-to-json -> json-to-msgpack\nepub -> npy: lossy via epub-to-markdown -> markdown-to-csv -> csv-to-npy\nepub -> numbers: lossy via epub-to-markdown -> markdown-to-numbers\nepub -> ods: lossy via epub-to-markdown -> markdown-to-ods\nepub -> odt: lossy via epub-to-odt\nepub -> pages: lossy via epub-to-pages\nepub -> pages-json: lossy via epub-to-pages -> pages-to-json\nepub -> pdf: conditional via epub-to-pdf\nepub -> plist: lossy via epub-to-markdown -> markdown-tables-to-json -> json-to-plist\nepub -> rtf: lossy via epub-to-rtf\nepub -> text: lossy via epub-to-text\nepub -> toml: lossy via epub-to-markdown -> markdown-tables-to-json -> json-to-toml\nepub -> tsv: lossy via epub-to-markdown -> markdown-to-tsv\nepub -> vcf: lossy via epub-to-markdown -> markdown-to-csv -> csv-to-vcf\nepub -> xlsx: lossy via epub-to-markdown -> markdown-to-xlsx\nepub -> xml: lossy via epub-to-markdown -> markdown-tables-to-json -> json-to-xml\nepub -> yaml: lossy via epub-to-markdown -> markdown-tables-to-json -> json-to-yaml\nflac -> aac: lossy via flac-to-aac\nflac -> aiff: conditional via flac-to-aiff\nflac -> m4a: lossy via flac-to-m4a\nflac -> mkv: conditional via flac-to-mkv\nflac -> mov: conditional via flac-to-mov\nflac -> mp3: lossy via flac-to-mp3\nflac -> mp4: conditional via flac-to-mp4\nflac -> ogg: conditional via flac-to-ogg\nflac -> wav: conditional via flac-to-wav\ngif -> apng: conditional via gif-to-apng\ngif -> bmp: conditional via gif-to-bmp\ngif -> heic: lossy via gif-to-heic\ngif -> ico: conditional via gif-to-ico\ngif -> jpeg: lossy via gif-to-jpeg\ngif -> pam: conditional via gif-to-pam\ngif -> pbm: lossy via gif-to-pbm\ngif -> pdf: conditional via gif-to-pdf\ngif -> pgm: conditional via gif-to-pgm\ngif -> png: conditional via gif-to-png\ngif -> ppm: conditional via gif-to-ppm\ngif -> qoi: conditional via gif-to-qoi\ngif -> svg: lossy via gif-to-svg\ngif -> tga: conditional via gif-to-tga\ngif -> tiff: conditional via gif-to-tiff\ngif -> webp: conditional via gif-to-webp\nheic -> apng: conditional via heic-to-apng\nheic -> bmp: conditional via heic-to-bmp\nheic -> gif: conditional via heic-to-gif\nheic -> ico: conditional via heic-to-ico\nheic -> jpeg: lossy via heic-to-jpeg\nheic -> pam: conditional via heic-to-pam\nheic -> pbm: lossy via heic-to-pbm\nheic -> pdf: conditional via heic-to-pdf\nheic -> pgm: conditional via heic-to-pgm\nheic -> png: conditional via heic-to-png\nheic -> ppm: conditional via heic-to-ppm\nheic -> qoi: conditional via heic-to-qoi\nheic -> svg: lossy via heic-to-svg\nheic -> tga: conditional via heic-to-tga\nheic -> tiff: conditional via heic-to-tiff\nheic -> webp: conditional via heic-to-webp\nhtml -> bplist: lossy via html-to-markdown -> markdown-tables-to-json -> json-to-bplist\nhtml -> cbor: lossy via html-to-markdown -> markdown-tables-to-json -> json-to-cbor\nhtml -> csv: lossy via html-to-markdown -> markdown-to-csv\nhtml -> docx: conditional via html-to-docx\nhtml -> epub: lossy via html-to-epub\nhtml -> ics: lossy via html-to-markdown -> markdown-to-csv -> csv-to-ics\nhtml -> ini: lossy via html-to-markdown -> markdown-tables-to-json -> json-to-ini\nhtml -> json: lossy via html-to-markdown -> markdown-tables-to-json\nhtml -> jsonl: lossy via html-to-markdown -> markdown-to-csv -> csv-to-jsonl\nhtml -> markdown: lossy via html-to-markdown\nhtml -> markdown-json: lossy via html-to-markdown -> markdown-to-json\nhtml -> msgpack: lossy via html-to-markdown -> markdown-tables-to-json -> json-to-msgpack\nhtml -> npy: lossy via html-to-markdown -> markdown-to-csv -> csv-to-npy\nhtml -> numbers: lossy via html-to-markdown -> markdown-to-numbers\nhtml -> ods: lossy via html-to-markdown -> markdown-to-ods\nhtml -> odt: lossy via html-to-odt\nhtml -> pages: lossy via html-to-pages\nhtml -> pages-json: lossy via html-to-pages -> pages-to-json\nhtml -> pdf: conditional via html-to-pdf\nhtml -> plist: lossy via html-to-markdown -> markdown-tables-to-json -> json-to-plist\nhtml -> rtf: lossy via html-to-rtf\nhtml -> text: lossy via html-to-text\nhtml -> toml: lossy via html-to-markdown -> markdown-tables-to-json -> json-to-toml\nhtml -> tsv: lossy via html-to-markdown -> markdown-to-tsv\nhtml -> vcf: lossy via html-to-markdown -> markdown-to-csv -> csv-to-vcf\nhtml -> xlsx: lossy via html-to-markdown -> markdown-to-xlsx\nhtml -> xml: lossy via html-to-markdown -> markdown-tables-to-json -> json-to-xml\nhtml -> yaml: lossy via html-to-markdown -> markdown-tables-to-json -> json-to-yaml\nico -> apng: conditional via ico-to-apng\nico -> bmp: conditional via ico-to-bmp\nico -> gif: conditional via ico-to-gif\nico -> heic: lossy via ico-to-heic\nico -> jpeg: lossy via ico-to-jpeg\nico -> pam: conditional via ico-to-pam\nico -> pbm: lossy via ico-to-pbm\nico -> pdf: conditional via ico-to-pdf\nico -> pgm: conditional via ico-to-pgm\nico -> png: conditional via ico-to-png\nico -> ppm: conditional via ico-to-ppm\nico -> qoi: conditional via ico-to-qoi\nico -> svg: lossy via ico-to-svg\nico -> tga: conditional via ico-to-tga\nico -> tiff: conditional via ico-to-tiff\nico -> webp: conditional via ico-to-webp\nics -> bplist: conditional via ics-to-json -> json-to-bplist\nics -> cbor: conditional via ics-to-json -> json-to-cbor\nics -> csv: conditional via ics-to-csv\nics -> docx: conditional via ics-to-csv -> csv-to-markdown -> markdown-to-docx\nics -> epub: lossy via ics-to-csv -> csv-to-markdown -> markdown-to-epub\nics -> html: conditional via ics-to-csv -> csv-to-markdown -> markdown-to-html\nics -> ini: conditional via ics-to-json -> json-to-ini\nics -> json: conditional via ics-to-json\nics -> jsonl: conditional via ics-to-csv -> csv-to-jsonl\nics -> markdown: conditional via ics-to-csv -> csv-to-markdown\nics -> markdown-json: conditional via ics-to-csv -> csv-to-markdown -> markdown-to-json\nics -> msgpack: conditional via ics-to-json -> json-to-msgpack\nics -> npy: conditional via ics-to-csv -> csv-to-npy\nics -> numbers: conditional via ics-to-csv -> csv-to-numbers\nics -> ods: conditional via ics-to-csv -> csv-to-ods\nics -> odt: lossy via ics-to-csv -> csv-to-markdown -> markdown-to-odt\nics -> pages: lossy via ics-to-csv -> csv-to-markdown -> markdown-to-pages\nics -> pages-json: lossy via ics-to-csv -> csv-to-markdown -> markdown-to-pages -> pages-to-json\nics -> pdf: conditional via ics-to-csv -> csv-to-markdown -> markdown-to-pdf\nics -> plist: conditional via ics-to-json -> json-to-plist\nics -> rtf: lossy via ics-to-csv -> csv-to-markdown -> markdown-to-rtf\nics -> text: lossy via ics-to-csv -> csv-to-markdown -> markdown-to-text\nics -> toml: conditional via ics-to-json -> json-to-toml\nics -> tsv: conditional via ics-to-tsv\nics -> vcf: conditional via ics-to-csv -> csv-to-vcf\nics -> xlsx: conditional via ics-to-csv -> csv-to-xlsx\nics -> xml: conditional via ics-to-json -> json-to-xml\nics -> yaml: conditional via ics-to-json -> json-to-yaml\nini -> bplist: conditional via ini-to-json -> json-to-bplist\nini -> cbor: conditional via ini-to-json -> json-to-cbor\nini -> csv: conditional via ini-to-json -> json-to-csv\nini -> docx: conditional via ini-to-json -> json-to-markdown -> markdown-to-docx\nini -> epub: lossy via ini-to-json -> json-to-markdown -> markdown-to-epub\nini -> html: conditional via ini-to-json -> json-to-markdown -> markdown-to-html\nini -> ics: conditional via ini-to-json -> json-to-ics\nini -> json: conditional via ini-to-json\nini -> jsonl: conditional via ini-to-json -> json-to-jsonl\nini -> markdown: conditional via ini-to-json -> json-to-markdown\nini -> markdown-json: conditional via ini-to-json -> json-to-markdown -> markdown-to-json\nini -> msgpack: conditional via ini-to-json -> json-to-msgpack\nini -> npy: conditional via ini-to-json -> json-to-csv -> csv-to-npy\nini -> numbers: conditional via ini-to-json -> json-to-numbers\nini -> ods: conditional via ini-to-json -> json-to-ods\nini -> odt: lossy via ini-to-json -> json-to-markdown -> markdown-to-odt\nini -> pages: lossy via ini-to-json -> json-to-markdown -> markdown-to-pages\nini -> pages-json: lossy via ini-to-json -> json-to-markdown -> markdown-to-pages -> pages-to-json\nini -> pdf: conditional via ini-to-json -> json-to-markdown -> markdown-to-pdf\nini -> plist: conditional via ini-to-json -> json-to-plist\nini -> rtf: lossy via ini-to-json -> json-to-markdown -> markdown-to-rtf\nini -> text: lossy via ini-to-json -> json-to-markdown -> markdown-to-text\nini -> toml: conditional via ini-to-json -> json-to-toml\nini -> tsv: conditional via ini-to-json -> json-to-tsv\nini -> vcf: conditional via ini-to-json -> json-to-vcf\nini -> xlsx: conditional via ini-to-json -> json-to-xlsx\nini -> xml: conditional via ini-to-json -> json-to-xml\nini -> yaml: conditional via ini-to-json -> json-to-yaml\njpeg -> apng: conditional via jpeg-to-apng\njpeg -> bmp: conditional via jpeg-to-bmp\njpeg -> gif: conditional via jpeg-to-gif\njpeg -> heic: lossy via jpeg-to-heic\njpeg -> ico: conditional via jpeg-to-ico\njpeg -> pam: conditional via jpeg-to-pam\njpeg -> pbm: lossy via jpeg-to-pbm\njpeg -> pdf: lossless via jpeg-to-pdf\njpeg -> pgm: conditional via jpeg-to-pgm\njpeg -> png: conditional via jpeg-to-png\njpeg -> ppm: conditional via jpeg-to-ppm\njpeg -> qoi: conditional via jpeg-to-qoi\njpeg -> svg: lossy via jpeg-to-svg\njpeg -> tga: conditional via jpeg-to-tga\njpeg -> tiff: conditional via jpeg-to-tiff\njpeg -> webp: conditional via jpeg-to-webp\njson -> bplist: conditional via json-to-bplist\njson -> cbor: conditional via json-to-cbor\njson -> csv: conditional via json-to-csv\njson -> docx: conditional via json-to-markdown -> markdown-to-docx\njson -> epub: lossy via json-to-markdown -> markdown-to-epub\njson -> html: conditional via json-to-markdown -> markdown-to-html\njson -> ics: conditional via json-to-ics\njson -> ini: conditional via json-to-ini\njson -> jsonl: conditional via json-to-jsonl\njson -> markdown: conditional via json-to-markdown\njson -> markdown-json: conditional via json-to-markdown -> markdown-to-json\njson -> msgpack: conditional via json-to-msgpack\njson -> npy: conditional via json-to-csv -> csv-to-npy\njson -> numbers: conditional via json-to-numbers\njson -> ods: conditional via json-to-ods\njson -> odt: lossy via json-to-markdown -> markdown-to-odt\njson -> pages: lossy via json-to-markdown -> markdown-to-pages\njson -> pages-json: lossy via json-to-markdown -> markdown-to-pages -> pages-to-json\njson -> pdf: conditional via json-to-markdown -> markdown-to-pdf\njson -> plist: conditional via json-to-plist\njson -> rtf: lossy via json-to-markdown -> markdown-to-rtf\njson -> text: lossy via json-to-markdown -> markdown-to-text\njson -> toml: conditional via json-to-toml\njson -> tsv: conditional via json-to-tsv\njson -> vcf: conditional via json-to-vcf\njson -> xlsx: conditional via json-to-xlsx\njson -> xml: conditional via json-to-xml\njson -> yaml: conditional via json-to-yaml\njsonl -> bplist: conditional via jsonl-to-json -> json-to-bplist\njsonl -> cbor: conditional via jsonl-to-json -> json-to-cbor\njsonl -> csv: conditional via jsonl-to-csv\njsonl -> docx: conditional via jsonl-to-json -> json-to-markdown -> markdown-to-docx\njsonl -> epub: lossy via jsonl-to-json -> json-to-markdown -> markdown-to-epub\njsonl -> html: conditional via jsonl-to-json -> json-to-markdown -> markdown-to-html\njsonl -> ics: conditional via jsonl-to-json -> json-to-ics\njsonl -> ini: conditional via jsonl-to-json -> json-to-ini\njsonl -> json: lossless via jsonl-to-json\njsonl -> markdown: conditional via jsonl-to-json -> json-to-markdown\njsonl -> markdown-json: conditional via jsonl-to-json -> json-to-markdown -> markdown-to-json\njsonl -> msgpack: conditional via jsonl-to-json -> json-to-msgpack\njsonl -> npy: conditional via jsonl-to-csv -> csv-to-npy\njsonl -> numbers: conditional via jsonl-to-json -> json-to-numbers\njsonl -> ods: conditional via jsonl-to-json -> json-to-ods\njsonl -> odt: lossy via jsonl-to-json -> json-to-markdown -> markdown-to-odt\njsonl -> pages: lossy via jsonl-to-json -> json-to-markdown -> markdown-to-pages\njsonl -> pages-json: lossy via jsonl-to-json -> json-to-markdown -> markdown-to-pages -> pages-to-json\njsonl -> pdf: conditional via jsonl-to-json -> json-to-markdown -> markdown-to-pdf\njsonl -> plist: conditional via jsonl-to-json -> json-to-plist\njsonl -> rtf: lossy via jsonl-to-json -> json-to-markdown -> markdown-to-rtf\njsonl -> text: lossy via jsonl-to-json -> json-to-markdown -> markdown-to-text\njsonl -> toml: conditional via jsonl-to-json -> json-to-toml\njsonl -> tsv: conditional via jsonl-to-tsv\njsonl -> vcf: conditional via jsonl-to-json -> json-to-vcf\njsonl -> xlsx: conditional via jsonl-to-json -> json-to-xlsx\njsonl -> xml: conditional via jsonl-to-json -> json-to-xml\njsonl -> yaml: conditional via jsonl-to-json -> json-to-yaml\nm4a -> aac: conditional via m4a-to-aac\nm4a -> aiff: conditional via m4a-to-aiff\nm4a -> flac: conditional via m4a-to-flac\nm4a -> mkv: conditional via m4a-to-mkv\nm4a -> mov: conditional via m4a-to-mov\nm4a -> mp3: conditional via m4a-to-mp3\nm4a -> mp4: conditional via m4a-to-mp4\nm4a -> ogg: conditional via m4a-to-ogg\nm4a -> opus: conditional via m4a-to-opus\nm4a -> wav: conditional via m4a-to-wav\nm4a -> webm: conditional via m4a-to-webm\nmarkdown -> bplist: lossy via markdown-tables-to-json -> json-to-bplist\nmarkdown -> cbor: lossy via markdown-tables-to-json -> json-to-cbor\nmarkdown -> csv: lossy via markdown-to-csv\nmarkdown -> docx: conditional via markdown-to-docx\nmarkdown -> epub: lossy via markdown-to-epub\nmarkdown -> html: lossless via markdown-to-html\nmarkdown -> ics: lossy via markdown-to-csv -> csv-to-ics\nmarkdown -> ini: lossy via markdown-tables-to-json -> json-to-ini\nmarkdown -> json: lossy via markdown-tables-to-json\nmarkdown -> jsonl: lossy via markdown-to-csv -> csv-to-jsonl\nmarkdown -> markdown-json: lossless via markdown-to-json\nmarkdown -> msgpack: lossy via markdown-tables-to-json -> json-to-msgpack\nmarkdown -> npy: lossy via markdown-to-csv -> csv-to-npy\nmarkdown -> numbers: lossy via markdown-to-numbers\nmarkdown -> ods: lossy via markdown-to-ods\nmarkdown -> odt: lossy via markdown-to-odt\nmarkdown -> pages: lossy via markdown-to-pages\nmarkdown -> pages-json: lossy via markdown-to-pages -> pages-to-json\nmarkdown -> pdf: conditional via markdown-to-pdf\nmarkdown -> plist: lossy via markdown-tables-to-json -> json-to-plist\nmarkdown -> rtf: lossy via markdown-to-rtf\nmarkdown -> text: lossy via markdown-to-text\nmarkdown -> toml: lossy via markdown-tables-to-json -> json-to-toml\nmarkdown -> tsv: lossy via markdown-to-tsv\nmarkdown -> vcf: lossy via markdown-to-csv -> csv-to-vcf\nmarkdown -> xlsx: lossy via markdown-to-xlsx\nmarkdown -> xml: lossy via markdown-tables-to-json -> json-to-xml\nmarkdown -> yaml: lossy via markdown-tables-to-json -> json-to-yaml\nmarkdown-json -> bplist: lossy via markdown-json-to-markdown -> markdown-tables-to-json -> json-to-bplist\nmarkdown-json -> cbor: lossy via markdown-json-to-markdown -> markdown-tables-to-json -> json-to-cbor\nmarkdown-json -> csv: lossy via markdown-json-to-markdown -> markdown-to-csv\nmarkdown-json -> docx: conditional via markdown-json-to-markdown -> markdown-to-docx\nmarkdown-json -> epub: lossy via markdown-json-to-markdown -> markdown-to-epub\nmarkdown-json -> html: lossless via markdown-json-to-markdown -> markdown-to-html\nmarkdown-json -> ics: lossy via markdown-json-to-markdown -> markdown-to-csv -> csv-to-ics\nmarkdown-json -> ini: lossy via markdown-json-to-markdown -> markdown-tables-to-json -> json-to-ini\nmarkdown-json -> json: lossy via markdown-json-to-markdown -> markdown-tables-to-json\nmarkdown-json -> jsonl: lossy via markdown-json-to-markdown -> markdown-to-csv -> csv-to-jsonl\nmarkdown-json -> markdown: lossless via markdown-json-to-markdown\nmarkdown-json -> msgpack: lossy via markdown-json-to-markdown -> markdown-tables-to-json -> json-to-msgpack\nmarkdown-json -> npy: lossy via markdown-json-to-markdown -> markdown-to-csv -> csv-to-npy\nmarkdown-json -> numbers: lossy via markdown-json-to-markdown -> markdown-to-numbers\nmarkdown-json -> ods: lossy via markdown-json-to-markdown -> markdown-to-ods\nmarkdown-json -> odt: lossy via markdown-json-to-markdown -> markdown-to-odt\nmarkdown-json -> pages: lossy via markdown-json-to-markdown -> markdown-to-pages\nmarkdown-json -> pages-json: lossy via markdown-json-to-markdown -> markdown-to-pages -> pages-to-json\nmarkdown-json -> pdf: conditional via markdown-json-to-markdown -> markdown-to-pdf\nmarkdown-json -> plist: lossy via markdown-json-to-markdown -> markdown-tables-to-json -> json-to-plist\nmarkdown-json -> rtf: lossy via markdown-json-to-markdown -> markdown-to-rtf\nmarkdown-json -> text: lossy via markdown-json-to-markdown -> markdown-to-text\nmarkdown-json -> toml: lossy via markdown-json-to-markdown -> markdown-tables-to-json -> json-to-toml\nmarkdown-json -> tsv: lossy via markdown-json-to-markdown -> markdown-to-tsv\nmarkdown-json -> vcf: lossy via markdown-json-to-markdown -> markdown-to-csv -> csv-to-vcf\nmarkdown-json -> xlsx: lossy via markdown-json-to-markdown -> markdown-to-xlsx\nmarkdown-json -> xml: lossy via markdown-json-to-markdown -> markdown-tables-to-json -> json-to-xml\nmarkdown-json -> yaml: lossy via markdown-json-to-markdown -> markdown-tables-to-json -> json-to-yaml\nmkv -> aac: conditional via mkv-to-aac\nmkv -> aiff: conditional via mkv-to-aiff\nmkv -> flac: conditional via mkv-to-flac\nmkv -> m4a: conditional via mkv-to-m4a\nmkv -> mov: conditional via mkv-to-mov\nmkv -> mp3: conditional via mkv-to-mp3\nmkv -> mp4: conditional via mkv-to-mp4\nmkv -> ogg: conditional via mkv-to-ogg\nmkv -> opus: conditional via mkv-to-opus\nmkv -> srt: lossy via mkv-to-srt\nmkv -> vtt: lossy via mkv-to-vtt\nmkv -> wav: conditional via mkv-to-wav\nmkv -> webm: conditional via mkv-to-webm\nmov -> aac: conditional via mov-to-aac\nmov -> aiff: conditional via mov-to-aiff\nmov -> flac: conditional via mov-to-flac\nmov -> m4a: conditional via mov-to-m4a\nmov -> mkv: conditional via mov-to-mkv\nmov -> mp3: conditional via mov-to-mp3\nmov -> mp4: conditional via mov-to-mp4\nmov -> ogg: conditional via mov-to-ogg\nmov -> opus: conditional via mov-to-opus\nmov -> srt: lossy via mov-to-srt\nmov -> vtt: lossy via mov-to-vtt\nmov -> wav: conditional via mov-to-wav\nmov -> webm: conditional via mov-to-webm\nmp3 -> aac: lossy via mp3-to-aac\nmp3 -> aiff: conditional via mp3-to-aiff\nmp3 -> flac: conditional via mp3-to-flac\nmp3 -> m4a: lossy via mp3-to-m4a\nmp3 -> mkv: conditional via mp3-to-mkv\nmp3 -> mov: conditional via mp3-to-mov\nmp3 -> mp4: conditional via mp3-to-mp4\nmp3 -> ogg: conditional via mp3-to-flac -> flac-to-ogg\nmp3 -> wav: conditional via mp3-to-wav\nmp4 -> aac: conditional via mp4-to-aac\nmp4 -> aiff: conditional via mp4-to-aiff\nmp4 -> flac: conditional via mp4-to-flac\nmp4 -> m4a: conditional via mp4-to-m4a\nmp4 -> mkv: conditional via mp4-to-mkv\nmp4 -> mov: conditional via mp4-to-mov\nmp4 -> mp3: conditional via mp4-to-mp3\nmp4 -> ogg: conditional via mp4-to-ogg\nmp4 -> opus: conditional via mp4-to-opus\nmp4 -> srt: lossy via mp4-to-srt\nmp4 -> vtt: lossy via mp4-to-vtt\nmp4 -> wav: conditional via mp4-to-wav\nmp4 -> webm: conditional via mp4-to-webm\nmsgpack -> bplist: conditional via msgpack-to-bplist\nmsgpack -> cbor: conditional via msgpack-to-cbor\nmsgpack -> csv: conditional via msgpack-to-json -> json-to-csv\nmsgpack -> docx: conditional via msgpack-to-json -> json-to-markdown -> markdown-to-docx\nmsgpack -> epub: lossy via msgpack-to-json -> json-to-markdown -> markdown-to-epub\nmsgpack -> html: conditional via msgpack-to-json -> json-to-markdown -> markdown-to-html\nmsgpack -> ics: conditional via msgpack-to-json -> json-to-ics\nmsgpack -> ini: conditional via msgpack-to-json -> json-to-ini\nmsgpack -> json: conditional via msgpack-to-json\nmsgpack -> jsonl: conditional via msgpack-to-json -> json-to-jsonl\nmsgpack -> markdown: conditional via msgpack-to-json -> json-to-markdown\nmsgpack -> markdown-json: conditional via msgpack-to-json -> json-to-markdown -> markdown-to-json\nmsgpack -> npy: conditional via msgpack-to-json -> json-to-csv -> csv-to-npy\nmsgpack -> numbers: conditional via msgpack-to-json -> json-to-numbers\nmsgpack -> ods: conditional via msgpack-to-json -> json-to-ods\nmsgpack -> odt: lossy via msgpack-to-json -> json-to-markdown -> markdown-to-odt\nmsgpack -> pages: lossy via msgpack-to-json -> json-to-markdown -> markdown-to-pages\nmsgpack -> pages-json: lossy via msgpack-to-json -> json-to-markdown -> markdown-to-pages -> pages-to-json\nmsgpack -> pdf: conditional via msgpack-to-json -> json-to-markdown -> markdown-to-pdf\nmsgpack -> plist: conditional via msgpack-to-plist\nmsgpack -> rtf: lossy via msgpack-to-json -> json-to-markdown -> markdown-to-rtf\nmsgpack -> text: lossy via msgpack-to-json -> json-to-markdown -> markdown-to-text\nmsgpack -> toml: conditional via msgpack-to-json -> json-to-toml\nmsgpack -> tsv: conditional via msgpack-to-json -> json-to-tsv\nmsgpack -> vcf: conditional via msgpack-to-json -> json-to-vcf\nmsgpack -> xlsx: conditional via msgpack-to-json -> json-to-xlsx\nmsgpack -> xml: conditional via msgpack-to-json -> json-to-xml\nmsgpack -> yaml: conditional via msgpack-to-json -> json-to-yaml\nn64 -> v64: lossless via n64-to-v64\nn64 -> z64: lossless via n64-to-z64\nnpy -> bplist: conditional via npy-to-json -> json-to-bplist\nnpy -> cbor: conditional via npy-to-json -> json-to-cbor\nnpy -> csv: conditional via npy-to-csv\nnpy -> docx: conditional via npy-to-csv -> csv-to-markdown -> markdown-to-docx\nnpy -> epub: lossy via npy-to-csv -> csv-to-markdown -> markdown-to-epub\nnpy -> html: conditional via npy-to-csv -> csv-to-markdown -> markdown-to-html\nnpy -> ics: conditional via npy-to-csv -> csv-to-ics\nnpy -> ini: conditional via npy-to-json -> json-to-ini\nnpy -> json: conditional via npy-to-json\nnpy -> jsonl: conditional via npy-to-csv -> csv-to-jsonl\nnpy -> markdown: conditional via npy-to-csv -> csv-to-markdown\nnpy -> markdown-json: conditional via npy-to-csv -> csv-to-markdown -> markdown-to-json\nnpy -> msgpack: conditional via npy-to-json -> json-to-msgpack\nnpy -> numbers: conditional via npy-to-csv -> csv-to-numbers\nnpy -> ods: conditional via npy-to-ods\nnpy -> odt: lossy via npy-to-csv -> csv-to-markdown -> markdown-to-odt\nnpy -> pages: lossy via npy-to-csv -> csv-to-markdown -> markdown-to-pages\nnpy -> pages-json: lossy via npy-to-csv -> csv-to-markdown -> markdown-to-pages -> pages-to-json\nnpy -> pdf: conditional via npy-to-csv -> csv-to-markdown -> markdown-to-pdf\nnpy -> plist: conditional via npy-to-json -> json-to-plist\nnpy -> rtf: lossy via npy-to-csv -> csv-to-markdown -> markdown-to-rtf\nnpy -> text: lossy via npy-to-csv -> csv-to-markdown -> markdown-to-text\nnpy -> toml: conditional via npy-to-json -> json-to-toml\nnpy -> tsv: conditional via npy-to-tsv\nnpy -> vcf: conditional via npy-to-csv -> csv-to-vcf\nnpy -> xlsx: conditional via npy-to-xlsx\nnpy -> xml: conditional via npy-to-json -> json-to-xml\nnpy -> yaml: conditional via npy-to-json -> json-to-yaml\nnpz -> bplist: conditional via npz-to-json -> json-to-bplist\nnpz -> cbor: conditional via npz-to-json -> json-to-cbor\nnpz -> csv: conditional via npz-to-csv\nnpz -> docx: conditional via npz-to-csv -> csv-to-markdown -> markdown-to-docx\nnpz -> epub: lossy via npz-to-csv -> csv-to-markdown -> markdown-to-epub\nnpz -> html: conditional via npz-to-csv -> csv-to-markdown -> markdown-to-html\nnpz -> ics: conditional via npz-to-csv -> csv-to-ics\nnpz -> ini: conditional via npz-to-json -> json-to-ini\nnpz -> json: conditional via npz-to-json\nnpz -> jsonl: conditional via npz-to-csv -> csv-to-jsonl\nnpz -> markdown: conditional via npz-to-csv -> csv-to-markdown\nnpz -> markdown-json: conditional via npz-to-csv -> csv-to-markdown -> markdown-to-json\nnpz -> msgpack: conditional via npz-to-json -> json-to-msgpack\nnpz -> npy: conditional via npz-to-csv -> csv-to-npy\nnpz -> numbers: conditional via npz-to-csv -> csv-to-numbers\nnpz -> ods: conditional via npz-to-ods\nnpz -> odt: lossy via npz-to-csv -> csv-to-markdown -> markdown-to-odt\nnpz -> pages: lossy via npz-to-csv -> csv-to-markdown -> markdown-to-pages\nnpz -> pages-json: lossy via npz-to-csv -> csv-to-markdown -> markdown-to-pages -> pages-to-json\nnpz -> pdf: conditional via npz-to-csv -> csv-to-markdown -> markdown-to-pdf\nnpz -> plist: conditional via npz-to-json -> json-to-plist\nnpz -> rtf: lossy via npz-to-csv -> csv-to-markdown -> markdown-to-rtf\nnpz -> text: lossy via npz-to-csv -> csv-to-markdown -> markdown-to-text\nnpz -> toml: conditional via npz-to-json -> json-to-toml\nnpz -> tsv: conditional via npz-to-tsv\nnpz -> vcf: conditional via npz-to-csv -> csv-to-vcf\nnpz -> xlsx: conditional via npz-to-xlsx\nnpz -> xml: conditional via npz-to-json -> json-to-xml\nnpz -> yaml: conditional via npz-to-json -> json-to-yaml\nnumbers -> bplist: conditional via numbers-to-json -> json-to-bplist\nnumbers -> cbor: conditional via numbers-to-json -> json-to-cbor\nnumbers -> csv: conditional via numbers-to-csv\nnumbers -> docx: conditional via numbers-to-markdown -> markdown-to-docx\nnumbers -> epub: lossy via numbers-to-markdown -> markdown-to-epub\nnumbers -> html: conditional via numbers-to-markdown -> markdown-to-html\nnumbers -> ics: conditional via numbers-to-csv -> csv-to-ics\nnumbers -> ini: conditional via numbers-to-json -> json-to-ini\nnumbers -> json: conditional via numbers-to-json\nnumbers -> jsonl: conditional via numbers-to-csv -> csv-to-jsonl\nnumbers -> markdown: conditional via numbers-to-markdown\nnumbers -> markdown-json: conditional via numbers-to-markdown -> markdown-to-json\nnumbers -> msgpack: conditional via numbers-to-json -> json-to-msgpack\nnumbers -> npy: conditional via numbers-to-csv -> csv-to-npy\nnumbers -> ods: conditional via numbers-to-ods\nnumbers -> odt: lossy via numbers-to-markdown -> markdown-to-odt\nnumbers -> pages: lossy via numbers-to-markdown -> markdown-to-pages\nnumbers -> pages-json: lossy via numbers-to-markdown -> markdown-to-pages -> pages-to-json\nnumbers -> pdf: conditional via numbers-to-markdown -> markdown-to-pdf\nnumbers -> plist: conditional via numbers-to-json -> json-to-plist\nnumbers -> rtf: lossy via numbers-to-markdown -> markdown-to-rtf\nnumbers -> text: lossy via numbers-to-markdown -> markdown-to-text\nnumbers -> toml: conditional via numbers-to-json -> json-to-toml\nnumbers -> tsv: conditional via numbers-to-tsv\nnumbers -> vcf: conditional via numbers-to-csv -> csv-to-vcf\nnumbers -> xlsx: conditional via numbers-to-xlsx\nnumbers -> xml: conditional via numbers-to-json -> json-to-xml\nnumbers -> yaml: conditional via numbers-to-json -> json-to-yaml\nods -> bplist: conditional via ods-to-json -> json-to-bplist\nods -> cbor: conditional via ods-to-json -> json-to-cbor\nods -> csv: conditional via ods-to-csv\nods -> docx: conditional via ods-to-markdown -> markdown-to-docx\nods -> epub: lossy via ods-to-markdown -> markdown-to-epub\nods -> html: conditional via ods-to-markdown -> markdown-to-html\nods -> ics: conditional via ods-to-csv -> csv-to-ics\nods -> ini: conditional via ods-to-json -> json-to-ini\nods -> json: conditional via ods-to-json\nods -> jsonl: conditional via ods-to-csv -> csv-to-jsonl\nods -> markdown: conditional via ods-to-markdown\nods -> markdown-json: conditional via ods-to-markdown -> markdown-to-json\nods -> msgpack: conditional via ods-to-json -> json-to-msgpack\nods -> npy: conditional via ods-to-csv -> csv-to-npy\nods -> numbers: conditional via ods-to-numbers\nods -> odt: lossy via ods-to-markdown -> markdown-to-odt\nods -> pages: lossy via ods-to-markdown -> markdown-to-pages\nods -> pages-json: lossy via ods-to-markdown -> markdown-to-pages -> pages-to-json\nods -> pdf: conditional via ods-to-markdown -> markdown-to-pdf\nods -> plist: conditional via ods-to-json -> json-to-plist\nods -> rtf: lossy via ods-to-markdown -> markdown-to-rtf\nods -> text: lossy via ods-to-markdown -> markdown-to-text\nods -> toml: conditional via ods-to-json -> json-to-toml\nods -> tsv: conditional via ods-to-tsv\nods -> vcf: conditional via ods-to-csv -> csv-to-vcf\nods -> xlsx: conditional via ods-to-xlsx\nods -> xml: conditional via ods-to-json -> json-to-xml\nods -> yaml: conditional via ods-to-json -> json-to-yaml\nodt -> bplist: lossy via odt-to-markdown -> markdown-tables-to-json -> json-to-bplist\nodt -> cbor: lossy via odt-to-markdown -> markdown-tables-to-json -> json-to-cbor\nodt -> csv: lossy via odt-to-markdown -> markdown-to-csv\nodt -> docx: lossy via odt-to-docx\nodt -> epub: lossy via odt-to-epub\nodt -> html: lossy via odt-to-html\nodt -> ics: lossy via odt-to-markdown -> markdown-to-csv -> csv-to-ics\nodt -> ini: lossy via odt-to-markdown -> markdown-tables-to-json -> json-to-ini\nodt -> json: lossy via odt-to-markdown -> markdown-tables-to-json\nodt -> jsonl: lossy via odt-to-markdown -> markdown-to-csv -> csv-to-jsonl\nodt -> markdown: lossy via odt-to-markdown\nodt -> markdown-json: lossy via odt-to-markdown -> markdown-to-json\nodt -> msgpack: lossy via odt-to-markdown -> markdown-tables-to-json -> json-to-msgpack\nodt -> npy: lossy via odt-to-markdown -> markdown-to-csv -> csv-to-npy\nodt -> numbers: lossy via odt-to-markdown -> markdown-to-numbers\nodt -> ods: lossy via odt-to-markdown -> markdown-to-ods\nodt -> pages: lossy via odt-to-pages\nodt -> pages-json: lossy via odt-to-pages -> pages-to-json\nodt -> pdf: conditional via odt-to-pdf\nodt -> plist: lossy via odt-to-markdown -> markdown-tables-to-json -> json-to-plist\nodt -> rtf: lossy via odt-to-rtf\nodt -> text: lossy via odt-to-text\nodt -> toml: lossy via odt-to-markdown -> markdown-tables-to-json -> json-to-toml\nodt -> tsv: lossy via odt-to-markdown -> markdown-to-tsv\nodt -> vcf: lossy via odt-to-markdown -> markdown-to-csv -> csv-to-vcf\nodt -> xlsx: lossy via odt-to-markdown -> markdown-to-xlsx\nodt -> xml: lossy via odt-to-markdown -> markdown-tables-to-json -> json-to-xml\nodt -> yaml: lossy via odt-to-markdown -> markdown-tables-to-json -> json-to-yaml\nogg -> aac: lossy via ogg-to-aac\nogg -> aiff: conditional via ogg-to-aiff\nogg -> flac: conditional via ogg-to-flac\nogg -> m4a: conditional via ogg-to-m4a\nogg -> mkv: conditional via ogg-to-mkv\nogg -> mov: conditional via ogg-to-mov\nogg -> mp3: lossy via ogg-to-mp3\nogg -> mp4: conditional via ogg-to-mp4\nogg -> opus: conditional via ogg-to-opus\nogg -> wav: conditional via ogg-to-wav\nogg -> webm: conditional via ogg-to-webm\nopus -> aac: lossy via opus-to-aac\nopus -> aiff: conditional via opus-to-aiff\nopus -> flac: conditional via opus-to-flac\nopus -> m4a: conditional via opus-to-m4a\nopus -> mkv: conditional via opus-to-mkv\nopus -> mov: conditional via opus-to-mov\nopus -> mp3: lossy via opus-to-mp3\nopus -> mp4: conditional via opus-to-mp4\nopus -> ogg: conditional via opus-to-ogg\nopus -> wav: conditional via opus-to-wav\nopus -> webm: conditional via opus-to-webm\npages -> bplist: lossy via pages-to-markdown -> markdown-tables-to-json -> json-to-bplist\npages -> cbor: lossy via pages-to-markdown -> markdown-tables-to-json -> json-to-cbor\npages -> csv: lossy via pages-to-markdown -> markdown-to-csv\npages -> docx: conditional via pages-to-docx\npages -> epub: lossy via pages-to-epub\npages -> html: lossy via pages-to-html\npages -> ics: lossy via pages-to-markdown -> markdown-to-csv -> csv-to-ics\npages -> ini: lossy via pages-to-markdown -> markdown-tables-to-json -> json-to-ini\npages -> json: lossy via pages-to-markdown -> markdown-tables-to-json\npages -> jsonl: lossy via pages-to-markdown -> markdown-to-csv -> csv-to-jsonl\npages -> markdown: lossy via pages-to-markdown\npages -> markdown-json: lossy via pages-to-markdown -> markdown-to-json\npages -> msgpack: lossy via pages-to-markdown -> markdown-tables-to-json -> json-to-msgpack\npages -> npy: lossy via pages-to-markdown -> markdown-to-csv -> csv-to-npy\npages -> numbers: lossy via pages-to-markdown -> markdown-to-numbers\npages -> ods: lossy via pages-to-markdown -> markdown-to-ods\npages -> odt: lossy via pages-to-odt\npages -> pages-json: lossless via pages-to-json\npages -> pdf: conditional via pages-to-pdf\npages -> plist: lossy via pages-to-markdown -> markdown-tables-to-json -> json-to-plist\npages -> rtf: lossy via pages-to-rtf\npages -> text: lossy via pages-to-text\npages -> toml: lossy via pages-to-markdown -> markdown-tables-to-json -> json-to-toml\npages -> tsv: lossy via pages-to-markdown -> markdown-to-tsv\npages -> vcf: lossy via pages-to-markdown -> markdown-to-csv -> csv-to-vcf\npages -> xlsx: lossy via pages-to-markdown -> markdown-to-xlsx\npages -> xml: lossy via pages-to-markdown -> markdown-tables-to-json -> json-to-xml\npages -> yaml: lossy via pages-to-markdown -> markdown-tables-to-json -> json-to-yaml\npages-json -> bplist: lossy via json-to-pages -> pages-to-markdown -> markdown-tables-to-json -> json-to-bplist\npages-json -> cbor: lossy via json-to-pages -> pages-to-markdown -> markdown-tables-to-json -> json-to-cbor\npages-json -> csv: lossy via json-to-pages -> pages-to-markdown -> markdown-to-csv\npages-json -> docx: conditional via json-to-pages -> pages-to-docx\npages-json -> epub: lossy via json-to-pages -> pages-to-epub\npages-json -> html: lossy via json-to-pages -> pages-to-html\npages-json -> ics: lossy via json-to-pages -> pages-to-markdown -> markdown-to-csv -> csv-to-ics\npages-json -> ini: lossy via json-to-pages -> pages-to-markdown -> markdown-tables-to-json -> json-to-ini\npages-json -> json: lossy via json-to-pages -> pages-to-markdown -> markdown-tables-to-json\npages-json -> jsonl: lossy via json-to-pages -> pages-to-markdown -> markdown-to-csv -> csv-to-jsonl\npages-json -> markdown: lossy via json-to-pages -> pages-to-markdown\npages-json -> markdown-json: lossy via json-to-pages -> pages-to-markdown -> markdown-to-json\npages-json -> msgpack: lossy via json-to-pages -> pages-to-markdown -> markdown-tables-to-json -> json-to-msgpack\npages-json -> npy: lossy via json-to-pages -> pages-to-markdown -> markdown-to-csv -> csv-to-npy\npages-json -> numbers: lossy via json-to-pages -> pages-to-markdown -> markdown-to-numbers\npages-json -> ods: lossy via json-to-pages -> pages-to-markdown -> markdown-to-ods\npages-json -> odt: lossy via json-to-pages -> pages-to-odt\npages-json -> pages: lossless via json-to-pages\npages-json -> pdf: conditional via json-to-pages -> pages-to-pdf\npages-json -> plist: lossy via json-to-pages -> pages-to-markdown -> markdown-tables-to-json -> json-to-plist\npages-json -> rtf: lossy via json-to-pages -> pages-to-rtf\npages-json -> text: lossy via json-to-pages -> pages-to-text\npages-json -> toml: lossy via json-to-pages -> pages-to-markdown -> markdown-tables-to-json -> json-to-toml\npages-json -> tsv: lossy via json-to-pages -> pages-to-markdown -> markdown-to-tsv\npages-json -> vcf: lossy via json-to-pages -> pages-to-markdown -> markdown-to-csv -> csv-to-vcf\npages-json -> xlsx: lossy via json-to-pages -> pages-to-markdown -> markdown-to-xlsx\npages-json -> xml: lossy via json-to-pages -> pages-to-markdown -> markdown-tables-to-json -> json-to-xml\npages-json -> yaml: lossy via json-to-pages -> pages-to-markdown -> markdown-tables-to-json -> json-to-yaml\npam -> apng: conditional via pam-to-apng\npam -> bmp: conditional via pam-to-bmp\npam -> gif: conditional via pam-to-gif\npam -> heic: lossy via pam-to-heic\npam -> ico: conditional via pam-to-ico\npam -> jpeg: lossy via pam-to-jpeg\npam -> pbm: lossy via pam-to-pbm\npam -> pdf: conditional via pam-to-pdf\npam -> pgm: conditional via pam-to-pgm\npam -> png: conditional via pam-to-png\npam -> ppm: conditional via pam-to-ppm\npam -> qoi: conditional via pam-to-qoi\npam -> svg: lossy via pam-to-svg\npam -> tga: conditional via pam-to-tga\npam -> tiff: conditional via pam-to-tiff\npam -> webp: conditional via pam-to-webp\npbm -> apng: conditional via pbm-to-apng\npbm -> bmp: conditional via pbm-to-bmp\npbm -> gif: conditional via pbm-to-gif\npbm -> heic: lossy via pbm-to-heic\npbm -> ico: conditional via pbm-to-ico\npbm -> jpeg: lossy via pbm-to-jpeg\npbm -> pam: conditional via pbm-to-pam\npbm -> pdf: conditional via pbm-to-pdf\npbm -> pgm: conditional via pbm-to-pgm\npbm -> png: conditional via pbm-to-png\npbm -> ppm: conditional via pbm-to-ppm\npbm -> qoi: conditional via pbm-to-qoi\npbm -> svg: lossy via pbm-to-svg\npbm -> tga: conditional via pbm-to-tga\npbm -> tiff: conditional via pbm-to-tiff\npbm -> webp: conditional via pbm-to-webp\npdf -> apng: lossy via pdf-to-apng\npdf -> bmp: lossy via pdf-to-bmp\npdf -> docx: lossy via pdf-to-docx\npdf -> epub: lossy via pdf-to-epub\npdf -> gif: lossy via pdf-to-gif\npdf -> heic: lossy via pdf-to-heic\npdf -> html: lossy via pdf-to-html\npdf -> ico: lossy via pdf-to-ico\npdf -> jpeg: lossy via pdf-to-jpeg\npdf -> markdown: lossy via pdf-to-markdown\npdf -> markdown-json: lossy via pdf-to-markdown -> markdown-to-json\npdf -> odt: lossy via pdf-to-odt\npdf -> pages: lossy via pdf-to-docx -> docx-to-pages\npdf -> pages-json: lossy via pdf-to-docx -> docx-to-pages -> pages-to-json\npdf -> pam: lossy via pdf-to-pam\npdf -> pbm: lossy via pdf-to-pbm\npdf -> pgm: lossy via pdf-to-pgm\npdf -> png: lossy via pdf-to-png\npdf -> ppm: lossy via pdf-to-ppm\npdf -> qoi: lossy via pdf-to-qoi\npdf -> rtf: lossy via pdf-to-docx -> docx-to-rtf\npdf -> text: lossy via pdf-to-text\npdf -> tga: lossy via pdf-to-tga\npdf -> tiff: lossy via pdf-to-tiff\npdf -> webp: lossy via pdf-to-webp\npgm -> apng: conditional via pgm-to-apng\npgm -> bmp: conditional via pgm-to-bmp\npgm -> gif: conditional via pgm-to-gif\npgm -> heic: lossy via pgm-to-heic\npgm -> ico: conditional via pgm-to-ico\npgm -> jpeg: lossy via pgm-to-jpeg\npgm -> pam: conditional via pgm-to-pam\npgm -> pbm: lossy via pgm-to-pbm\npgm -> pdf: conditional via pgm-to-pdf\npgm -> png: conditional via pgm-to-png\npgm -> ppm: conditional via pgm-to-ppm\npgm -> qoi: conditional via pgm-to-qoi\npgm -> svg: lossy via pgm-to-svg\npgm -> tga: conditional via pgm-to-tga\npgm -> tiff: conditional via pgm-to-tiff\npgm -> webp: conditional via pgm-to-webp\nplist -> bplist: conditional via plist-to-bplist\nplist -> cbor: conditional via plist-to-cbor\nplist -> csv: conditional via plist-to-json -> json-to-csv\nplist -> docx: conditional via plist-to-json -> json-to-markdown -> markdown-to-docx\nplist -> epub: lossy via plist-to-json -> json-to-markdown -> markdown-to-epub\nplist -> html: conditional via plist-to-json -> json-to-markdown -> markdown-to-html\nplist -> ics: conditional via plist-to-json -> json-to-ics\nplist -> ini: conditional via plist-to-json -> json-to-ini\nplist -> json: conditional via plist-to-json\nplist -> jsonl: conditional via plist-to-json -> json-to-jsonl\nplist -> markdown: conditional via plist-to-json -> json-to-markdown\nplist -> markdown-json: conditional via plist-to-json -> json-to-markdown -> markdown-to-json\nplist -> msgpack: conditional via plist-to-msgpack\nplist -> npy: conditional via plist-to-json -> json-to-csv -> csv-to-npy\nplist -> numbers: conditional via plist-to-json -> json-to-numbers\nplist -> ods: conditional via plist-to-json -> json-to-ods\nplist -> odt: lossy via plist-to-json -> json-to-markdown -> markdown-to-odt\nplist -> pages: lossy via plist-to-json -> json-to-markdown -> markdown-to-pages\nplist -> pages-json: lossy via plist-to-json -> json-to-markdown -> markdown-to-pages -> pages-to-json\nplist -> pdf: conditional via plist-to-json -> json-to-markdown -> markdown-to-pdf\nplist -> rtf: lossy via plist-to-json -> json-to-markdown -> markdown-to-rtf\nplist -> text: lossy via plist-to-json -> json-to-markdown -> markdown-to-text\nplist -> toml: conditional via plist-to-json -> json-to-toml\nplist -> tsv: conditional via plist-to-json -> json-to-tsv\nplist -> vcf: conditional via plist-to-json -> json-to-vcf\nplist -> xlsx: conditional via plist-to-json -> json-to-xlsx\nplist -> xml: conditional via plist-to-json -> json-to-xml\nplist -> yaml: conditional via plist-to-json -> json-to-yaml\npng -> apng: conditional via png-to-apng\npng -> bmp: conditional via png-to-bmp\npng -> gif: conditional via png-to-gif\npng -> heic: lossy via png-to-heic\npng -> ico: conditional via png-to-ico\npng -> jpeg: lossy via png-to-jpeg\npng -> pam: conditional via png-to-pam\npng -> pbm: lossy via png-to-pbm\npng -> pdf: conditional via png-to-pdf\npng -> pgm: conditional via png-to-pgm\npng -> ppm: conditional via png-to-ppm\npng -> qoi: conditional via png-to-qoi\npng -> svg: lossy via png-to-svg\npng -> tga: conditional via png-to-tga\npng -> tiff: conditional via png-to-tiff\npng -> webp: conditional via png-to-webp\nppm -> apng: conditional via ppm-to-apng\nppm -> bmp: conditional via ppm-to-bmp\nppm -> gif: conditional via ppm-to-gif\nppm -> heic: lossy via ppm-to-heic\nppm -> ico: conditional via ppm-to-ico\nppm -> jpeg: lossy via ppm-to-jpeg\nppm -> pam: conditional via ppm-to-pam\nppm -> pbm: lossy via ppm-to-pbm\nppm -> pdf: conditional via ppm-to-pdf\nppm -> pgm: conditional via ppm-to-pgm\nppm -> png: conditional via ppm-to-png\nppm -> qoi: conditional via ppm-to-qoi\nppm -> svg: lossy via ppm-to-svg\nppm -> tga: conditional via ppm-to-tga\nppm -> tiff: conditional via ppm-to-tiff\nppm -> webp: conditional via ppm-to-webp\nqoi -> apng: lossless via qoi-to-apng\nqoi -> bmp: lossless via qoi-to-bmp\nqoi -> gif: conditional via qoi-to-gif\nqoi -> heic: lossy via qoi-to-heic\nqoi -> ico: conditional via qoi-to-ico\nqoi -> jpeg: lossy via qoi-to-jpeg\nqoi -> pam: lossless via qoi-to-pam\nqoi -> pbm: lossy via qoi-to-pbm\nqoi -> pdf: lossless via qoi-to-pdf\nqoi -> pgm: conditional via qoi-to-pgm\nqoi -> png: lossless via qoi-to-png\nqoi -> ppm: conditional via qoi-to-ppm\nqoi -> svg: lossy via qoi-to-svg\nqoi -> tga: lossless via qoi-to-tga\nqoi -> tiff: lossless via qoi-to-tiff\nqoi -> webp: lossless via qoi-to-webp\nrtf -> bplist: lossy via rtf-to-markdown -> markdown-tables-to-json -> json-to-bplist\nrtf -> cbor: lossy via rtf-to-markdown -> markdown-tables-to-json -> json-to-cbor\nrtf -> csv: lossy via rtf-to-markdown -> markdown-to-csv\nrtf -> docx: lossy via rtf-to-docx\nrtf -> epub: lossy via rtf-to-epub\nrtf -> html: lossy via rtf-to-html\nrtf -> ics: lossy via rtf-to-markdown -> markdown-to-csv -> csv-to-ics\nrtf -> ini: lossy via rtf-to-markdown -> markdown-tables-to-json -> json-to-ini\nrtf -> json: lossy via rtf-to-markdown -> markdown-tables-to-json\nrtf -> jsonl: lossy via rtf-to-markdown -> markdown-to-csv -> csv-to-jsonl\nrtf -> markdown: lossy via rtf-to-markdown\nrtf -> markdown-json: lossy via rtf-to-markdown -> markdown-to-json\nrtf -> msgpack: lossy via rtf-to-markdown -> markdown-tables-to-json -> json-to-msgpack\nrtf -> npy: lossy via rtf-to-markdown -> markdown-to-csv -> csv-to-npy\nrtf -> numbers: lossy via rtf-to-markdown -> markdown-to-numbers\nrtf -> ods: lossy via rtf-to-markdown -> markdown-to-ods\nrtf -> odt: lossy via rtf-to-odt\nrtf -> pages: lossy via rtf-to-pages\nrtf -> pages-json: lossy via rtf-to-pages -> pages-to-json\nrtf -> pdf: conditional via rtf-to-pdf\nrtf -> plist: lossy via rtf-to-markdown -> markdown-tables-to-json -> json-to-plist\nrtf -> text: lossy via rtf-to-text\nrtf -> toml: lossy via rtf-to-markdown -> markdown-tables-to-json -> json-to-toml\nrtf -> tsv: lossy via rtf-to-markdown -> markdown-to-tsv\nrtf -> vcf: lossy via rtf-to-markdown -> markdown-to-csv -> csv-to-vcf\nrtf -> xlsx: lossy via rtf-to-markdown -> markdown-to-xlsx\nrtf -> xml: lossy via rtf-to-markdown -> markdown-tables-to-json -> json-to-xml\nrtf -> yaml: lossy via rtf-to-markdown -> markdown-tables-to-json -> json-to-yaml\nsqlite -> bplist: conditional via sqlite-to-json -> json-to-bplist\nsqlite -> cbor: conditional via sqlite-to-json -> json-to-cbor\nsqlite -> csv: conditional via sqlite-to-csv\nsqlite -> docx: conditional via sqlite-to-markdown -> markdown-to-docx\nsqlite -> epub: lossy via sqlite-to-markdown -> markdown-to-epub\nsqlite -> html: conditional via sqlite-to-markdown -> markdown-to-html\nsqlite -> ics: conditional via sqlite-to-csv -> csv-to-ics\nsqlite -> ini: conditional via sqlite-to-json -> json-to-ini\nsqlite -> json: conditional via sqlite-to-json\nsqlite -> jsonl: conditional via sqlite-to-jsonl\nsqlite -> markdown: conditional via sqlite-to-markdown\nsqlite -> markdown-json: conditional via sqlite-to-markdown -> markdown-to-json\nsqlite -> msgpack: conditional via sqlite-to-json -> json-to-msgpack\nsqlite -> npy: conditional via sqlite-to-csv -> csv-to-npy\nsqlite -> numbers: conditional via sqlite-to-numbers\nsqlite -> ods: conditional via sqlite-to-ods\nsqlite -> odt: lossy via sqlite-to-markdown -> markdown-to-odt\nsqlite -> pages: lossy via sqlite-to-markdown -> markdown-to-pages\nsqlite -> pages-json: lossy via sqlite-to-markdown -> markdown-to-pages -> pages-to-json\nsqlite -> pdf: conditional via sqlite-to-markdown -> markdown-to-pdf\nsqlite -> plist: conditional via sqlite-to-json -> json-to-plist\nsqlite -> rtf: lossy via sqlite-to-markdown -> markdown-to-rtf\nsqlite -> text: lossy via sqlite-to-markdown -> markdown-to-text\nsqlite -> toml: conditional via sqlite-to-json -> json-to-toml\nsqlite -> tsv: conditional via sqlite-to-tsv\nsqlite -> vcf: conditional via sqlite-to-csv -> csv-to-vcf\nsqlite -> xlsx: conditional via sqlite-to-xlsx\nsqlite -> xml: conditional via sqlite-to-json -> json-to-xml\nsqlite -> yaml: conditional via sqlite-to-json -> json-to-yaml\nsrt -> vtt: conditional via srt-to-vtt\nsvg -> apng: lossy via svg-to-apng\nsvg -> bmp: lossy via svg-to-bmp\nsvg -> gif: lossy via svg-to-gif\nsvg -> heic: lossy via svg-to-heic\nsvg -> ico: lossy via svg-to-ico\nsvg -> jpeg: lossy via svg-to-jpeg\nsvg -> pam: lossy via svg-to-pam\nsvg -> pbm: lossy via svg-to-pbm\nsvg -> pdf: lossy via svg-to-pdf\nsvg -> pgm: lossy via svg-to-pgm\nsvg -> png: lossy via svg-to-png\nsvg -> ppm: lossy via svg-to-ppm\nsvg -> qoi: lossy via svg-to-qoi\nsvg -> tga: lossy via svg-to-tga\nsvg -> tiff: lossy via svg-to-tiff\nsvg -> webp: lossy via svg-to-webp\ntext -> bplist: lossy via text-to-markdown -> markdown-tables-to-json -> json-to-bplist\ntext -> cbor: lossy via text-to-markdown -> markdown-tables-to-json -> json-to-cbor\ntext -> csv: lossy via text-to-markdown -> markdown-to-csv\ntext -> docx: conditional via text-to-docx\ntext -> epub: lossy via text-to-epub\ntext -> html: conditional via text-to-html\ntext -> ics: lossy via text-to-markdown -> markdown-to-csv -> csv-to-ics\ntext -> ini: lossy via text-to-markdown -> markdown-tables-to-json -> json-to-ini\ntext -> json: lossy via text-to-markdown -> markdown-tables-to-json\ntext -> jsonl: lossy via text-to-markdown -> markdown-to-csv -> csv-to-jsonl\ntext -> markdown: conditional via text-to-markdown\ntext -> markdown-json: conditional via text-to-markdown -> markdown-to-json\ntext -> msgpack: lossy via text-to-markdown -> markdown-tables-to-json -> json-to-msgpack\ntext -> npy: lossy via text-to-markdown -> markdown-to-csv -> csv-to-npy\ntext -> numbers: lossy via text-to-markdown -> markdown-to-numbers\ntext -> ods: lossy via text-to-markdown -> markdown-to-ods\ntext -> odt: lossy via text-to-odt\ntext -> pages: lossy via text-to-pages\ntext -> pages-json: lossy via text-to-pages -> pages-to-json\ntext -> pdf: conditional via text-to-pdf\ntext -> plist: lossy via text-to-markdown -> markdown-tables-to-json -> json-to-plist\ntext -> rtf: lossy via text-to-rtf\ntext -> toml: lossy via text-to-markdown -> markdown-tables-to-json -> json-to-toml\ntext -> tsv: lossy via text-to-markdown -> markdown-to-tsv\ntext -> vcf: lossy via text-to-markdown -> markdown-to-csv -> csv-to-vcf\ntext -> xlsx: lossy via text-to-markdown -> markdown-to-xlsx\ntext -> xml: lossy via text-to-markdown -> markdown-tables-to-json -> json-to-xml\ntext -> yaml: lossy via text-to-markdown -> markdown-tables-to-json -> json-to-yaml\ntga -> apng: conditional via tga-to-apng\ntga -> bmp: conditional via tga-to-bmp\ntga -> gif: conditional via tga-to-gif\ntga -> heic: lossy via tga-to-heic\ntga -> ico: conditional via tga-to-ico\ntga -> jpeg: lossy via tga-to-jpeg\ntga -> pam: conditional via tga-to-pam\ntga -> pbm: lossy via tga-to-pbm\ntga -> pdf: conditional via tga-to-pdf\ntga -> pgm: conditional via tga-to-pgm\ntga -> png: conditional via tga-to-png\ntga -> ppm: conditional via tga-to-ppm\ntga -> qoi: conditional via tga-to-qoi\ntga -> svg: lossy via tga-to-svg\ntga -> tiff: conditional via tga-to-tiff\ntga -> webp: conditional via tga-to-webp\ntiff -> apng: conditional via tiff-to-apng\ntiff -> bmp: conditional via tiff-to-bmp\ntiff -> gif: conditional via tiff-to-gif\ntiff -> heic: lossy via tiff-to-heic\ntiff -> ico: conditional via tiff-to-ico\ntiff -> jpeg: lossy via tiff-to-jpeg\ntiff -> pam: conditional via tiff-to-pam\ntiff -> pbm: lossy via tiff-to-pbm\ntiff -> pdf: conditional via tiff-to-pdf\ntiff -> pgm: conditional via tiff-to-pgm\ntiff -> png: conditional via tiff-to-png\ntiff -> ppm: conditional via tiff-to-ppm\ntiff -> qoi: conditional via tiff-to-qoi\ntiff -> svg: lossy via tiff-to-svg\ntiff -> tga: conditional via tiff-to-tga\ntiff -> webp: conditional via tiff-to-webp\ntoml -> bplist: conditional via toml-to-json -> json-to-bplist\ntoml -> cbor: conditional via toml-to-json -> json-to-cbor\ntoml -> csv: conditional via toml-to-json -> json-to-csv\ntoml -> docx: conditional via toml-to-json -> json-to-markdown -> markdown-to-docx\ntoml -> epub: lossy via toml-to-json -> json-to-markdown -> markdown-to-epub\ntoml -> html: conditional via toml-to-json -> json-to-markdown -> markdown-to-html\ntoml -> ics: conditional via toml-to-json -> json-to-ics\ntoml -> ini: conditional via toml-to-json -> json-to-ini\ntoml -> json: conditional via toml-to-json\ntoml -> jsonl: conditional via toml-to-json -> json-to-jsonl\ntoml -> markdown: conditional via toml-to-json -> json-to-markdown\ntoml -> markdown-json: conditional via toml-to-json -> json-to-markdown -> markdown-to-json\ntoml -> msgpack: conditional via toml-to-json -> json-to-msgpack\ntoml -> npy: conditional via toml-to-json -> json-to-csv -> csv-to-npy\ntoml -> numbers: conditional via toml-to-json -> json-to-numbers\ntoml -> ods: conditional via toml-to-json -> json-to-ods\ntoml -> odt: lossy via toml-to-json -> json-to-markdown -> markdown-to-odt\ntoml -> pages: lossy via toml-to-json -> json-to-markdown -> markdown-to-pages\ntoml -> pages-json: lossy via toml-to-json -> json-to-markdown -> markdown-to-pages -> pages-to-json\ntoml -> pdf: conditional via toml-to-json -> json-to-markdown -> markdown-to-pdf\ntoml -> plist: conditional via toml-to-json -> json-to-plist\ntoml -> rtf: lossy via toml-to-json -> json-to-markdown -> markdown-to-rtf\ntoml -> text: lossy via toml-to-json -> json-to-markdown -> markdown-to-text\ntoml -> tsv: conditional via toml-to-json -> json-to-tsv\ntoml -> vcf: conditional via toml-to-json -> json-to-vcf\ntoml -> xlsx: conditional via toml-to-json -> json-to-xlsx\ntoml -> xml: conditional via toml-to-xml\ntoml -> yaml: conditional via toml-to-yaml\nts -> aac: conditional via ts-to-aac\nts -> aiff: conditional via ts-to-aiff\nts -> flac: conditional via ts-to-flac\nts -> m4a: conditional via ts-to-m4a\nts -> mkv: conditional via ts-to-mkv\nts -> mov: conditional via ts-to-mov\nts -> mp3: conditional via ts-to-mp3\nts -> mp4: conditional via ts-to-mp4\nts -> ogg: conditional via ts-to-aiff -> aiff-to-flac -> flac-to-ogg\nts -> wav: conditional via ts-to-wav\ntsv -> bplist: conditional via tsv-to-json -> json-to-bplist\ntsv -> cbor: conditional via tsv-to-json -> json-to-cbor\ntsv -> csv: lossless via tsv-to-csv\ntsv -> docx: conditional via tsv-to-markdown -> markdown-to-docx\ntsv -> epub: lossy via tsv-to-markdown -> markdown-to-epub\ntsv -> html: conditional via tsv-to-markdown -> markdown-to-html\ntsv -> ics: conditional via tsv-to-ics\ntsv -> ini: conditional via tsv-to-json -> json-to-ini\ntsv -> json: lossless via tsv-to-json\ntsv -> jsonl: lossless via tsv-to-jsonl\ntsv -> markdown: conditional via tsv-to-markdown\ntsv -> markdown-json: conditional via tsv-to-markdown -> markdown-to-json\ntsv -> msgpack: conditional via tsv-to-json -> json-to-msgpack\ntsv -> npy: conditional via tsv-to-npy\ntsv -> numbers: conditional via tsv-to-numbers\ntsv -> ods: conditional via tsv-to-ods\ntsv -> odt: lossy via tsv-to-markdown -> markdown-to-odt\ntsv -> pages: lossy via tsv-to-markdown -> markdown-to-pages\ntsv -> pages-json: lossy via tsv-to-markdown -> markdown-to-pages -> pages-to-json\ntsv -> pdf: conditional via tsv-to-markdown -> markdown-to-pdf\ntsv -> plist: conditional via tsv-to-json -> json-to-plist\ntsv -> rtf: lossy via tsv-to-markdown -> markdown-to-rtf\ntsv -> text: lossy via tsv-to-markdown -> markdown-to-text\ntsv -> toml: conditional via tsv-to-json -> json-to-toml\ntsv -> vcf: conditional via tsv-to-vcf\ntsv -> xlsx: conditional via tsv-to-xlsx\ntsv -> xml: conditional via tsv-to-json -> json-to-xml\ntsv -> yaml: conditional via tsv-to-json -> json-to-yaml\nv64 -> n64: lossless via v64-to-n64\nv64 -> z64: lossless via v64-to-z64\nvcf -> bplist: conditional via vcf-to-json -> json-to-bplist\nvcf -> cbor: conditional via vcf-to-json -> json-to-cbor\nvcf -> csv: conditional via vcf-to-csv\nvcf -> docx: conditional via vcf-to-csv -> csv-to-markdown -> markdown-to-docx\nvcf -> epub: lossy via vcf-to-csv -> csv-to-markdown -> markdown-to-epub\nvcf -> html: conditional via vcf-to-csv -> csv-to-markdown -> markdown-to-html\nvcf -> ics: conditional via vcf-to-csv -> csv-to-ics\nvcf -> ini: conditional via vcf-to-json -> json-to-ini\nvcf -> json: conditional via vcf-to-json\nvcf -> jsonl: conditional via vcf-to-csv -> csv-to-jsonl\nvcf -> markdown: conditional via vcf-to-csv -> csv-to-markdown\nvcf -> markdown-json: conditional via vcf-to-csv -> csv-to-markdown -> markdown-to-json\nvcf -> msgpack: conditional via vcf-to-json -> json-to-msgpack\nvcf -> npy: conditional via vcf-to-csv -> csv-to-npy\nvcf -> numbers: conditional via vcf-to-csv -> csv-to-numbers\nvcf -> ods: conditional via vcf-to-csv -> csv-to-ods\nvcf -> odt: lossy via vcf-to-csv -> csv-to-markdown -> markdown-to-odt\nvcf -> pages: lossy via vcf-to-csv -> csv-to-markdown -> markdown-to-pages\nvcf -> pages-json: lossy via vcf-to-csv -> csv-to-markdown -> markdown-to-pages -> pages-to-json\nvcf -> pdf: conditional via vcf-to-csv -> csv-to-markdown -> markdown-to-pdf\nvcf -> plist: conditional via vcf-to-json -> json-to-plist\nvcf -> rtf: lossy via vcf-to-csv -> csv-to-markdown -> markdown-to-rtf\nvcf -> text: lossy via vcf-to-csv -> csv-to-markdown -> markdown-to-text\nvcf -> toml: conditional via vcf-to-json -> json-to-toml\nvcf -> tsv: conditional via vcf-to-tsv\nvcf -> xlsx: conditional via vcf-to-csv -> csv-to-xlsx\nvcf -> xml: conditional via vcf-to-json -> json-to-xml\nvcf -> yaml: conditional via vcf-to-json -> json-to-yaml\nvtt -> srt: conditional via vtt-to-srt\nwav -> aac: lossy via wav-to-aac\nwav -> aiff: conditional via wav-to-aiff\nwav -> flac: conditional via wav-to-flac\nwav -> m4a: lossy via wav-to-m4a\nwav -> mkv: conditional via wav-to-flac -> flac-to-mkv\nwav -> mov: conditional via wav-to-flac -> flac-to-mov\nwav -> mp3: lossy via wav-to-mp3\nwav -> mp4: conditional via wav-to-flac -> flac-to-mp4\nwav -> ogg: conditional via wav-to-flac -> flac-to-ogg\nwebm -> aac: lossy via webm-to-aac\nwebm -> aiff: conditional via webm-to-aiff\nwebm -> flac: conditional via webm-to-flac\nwebm -> m4a: conditional via webm-to-m4a\nwebm -> mkv: conditional via webm-to-mkv\nwebm -> mov: conditional via webm-to-mov\nwebm -> mp3: lossy via webm-to-mp3\nwebm -> mp4: conditional via webm-to-mp4\nwebm -> ogg: conditional via webm-to-ogg\nwebm -> opus: conditional via webm-to-opus\nwebm -> srt: lossy via webm-to-srt\nwebm -> vtt: lossy via webm-to-vtt\nwebm -> wav: conditional via webm-to-wav\nwebp -> apng: conditional via webp-to-apng\nwebp -> bmp: conditional via webp-to-bmp\nwebp -> gif: conditional via webp-to-gif\nwebp -> heic: lossy via webp-to-heic\nwebp -> ico: conditional via webp-to-ico\nwebp -> jpeg: lossy via webp-to-jpeg\nwebp -> pam: conditional via webp-to-pam\nwebp -> pbm: lossy via webp-to-pbm\nwebp -> pdf: conditional via webp-to-pdf\nwebp -> pgm: conditional via webp-to-pgm\nwebp -> png: conditional via webp-to-png\nwebp -> ppm: conditional via webp-to-ppm\nwebp -> qoi: conditional via webp-to-qoi\nwebp -> svg: lossy via webp-to-svg\nwebp -> tga: conditional via webp-to-tga\nwebp -> tiff: conditional via webp-to-tiff\nwma -> aac: lossy via wma-to-aac\nwma -> aiff: conditional via wma-to-aiff\nwma -> flac: conditional via wma-to-flac\nwma -> m4a: lossy via wma-to-m4a\nwma -> mkv: conditional via wma-to-flac -> flac-to-mkv\nwma -> mov: conditional via wma-to-flac -> flac-to-mov\nwma -> mp3: lossy via wma-to-mp3\nwma -> mp4: conditional via wma-to-flac -> flac-to-mp4\nwma -> ogg: conditional via wma-to-flac -> flac-to-ogg\nwma -> wav: conditional via wma-to-wav\nxlsx -> bplist: conditional via xlsx-to-json -> json-to-bplist\nxlsx -> cbor: conditional via xlsx-to-json -> json-to-cbor\nxlsx -> csv: conditional via xlsx-to-csv\nxlsx -> docx: conditional via xlsx-to-markdown -> markdown-to-docx\nxlsx -> epub: lossy via xlsx-to-markdown -> markdown-to-epub\nxlsx -> html: conditional via xlsx-to-markdown -> markdown-to-html\nxlsx -> ics: conditional via xlsx-to-csv -> csv-to-ics\nxlsx -> ini: conditional via xlsx-to-json -> json-to-ini\nxlsx -> json: conditional via xlsx-to-json\nxlsx -> jsonl: conditional via xlsx-to-csv -> csv-to-jsonl\nxlsx -> markdown: conditional via xlsx-to-markdown\nxlsx -> markdown-json: conditional via xlsx-to-markdown -> markdown-to-json\nxlsx -> msgpack: conditional via xlsx-to-json -> json-to-msgpack\nxlsx -> npy: conditional via xlsx-to-csv -> csv-to-npy\nxlsx -> numbers: conditional via xlsx-to-numbers\nxlsx -> ods: conditional via xlsx-to-ods\nxlsx -> odt: lossy via xlsx-to-markdown -> markdown-to-odt\nxlsx -> pages: lossy via xlsx-to-markdown -> markdown-to-pages\nxlsx -> pages-json: lossy via xlsx-to-markdown -> markdown-to-pages -> pages-to-json\nxlsx -> pdf: conditional via xlsx-to-markdown -> markdown-to-pdf\nxlsx -> plist: conditional via xlsx-to-json -> json-to-plist\nxlsx -> rtf: lossy via xlsx-to-markdown -> markdown-to-rtf\nxlsx -> text: lossy via xlsx-to-markdown -> markdown-to-text\nxlsx -> toml: conditional via xlsx-to-json -> json-to-toml\nxlsx -> tsv: conditional via xlsx-to-tsv\nxlsx -> vcf: conditional via xlsx-to-csv -> csv-to-vcf\nxlsx -> xml: conditional via xlsx-to-json -> json-to-xml\nxlsx -> yaml: conditional via xlsx-to-json -> json-to-yaml\nxml -> bplist: conditional via xml-to-json -> json-to-bplist\nxml -> cbor: conditional via xml-to-json -> json-to-cbor\nxml -> csv: conditional via xml-to-json -> json-to-csv\nxml -> docx: conditional via xml-to-json -> json-to-markdown -> markdown-to-docx\nxml -> epub: lossy via xml-to-json -> json-to-markdown -> markdown-to-epub\nxml -> html: conditional via xml-to-json -> json-to-markdown -> markdown-to-html\nxml -> ics: conditional via xml-to-json -> json-to-ics\nxml -> ini: conditional via xml-to-json -> json-to-ini\nxml -> json: conditional via xml-to-json\nxml -> jsonl: conditional via xml-to-json -> json-to-jsonl\nxml -> markdown: conditional via xml-to-json -> json-to-markdown\nxml -> markdown-json: conditional via xml-to-json -> json-to-markdown -> markdown-to-json\nxml -> msgpack: conditional via xml-to-json -> json-to-msgpack\nxml -> npy: conditional via xml-to-json -> json-to-csv -> csv-to-npy\nxml -> numbers: conditional via xml-to-json -> json-to-numbers\nxml -> ods: conditional via xml-to-json -> json-to-ods\nxml -> odt: lossy via xml-to-json -> json-to-markdown -> markdown-to-odt\nxml -> pages: lossy via xml-to-json -> json-to-markdown -> markdown-to-pages\nxml -> pages-json: lossy via xml-to-json -> json-to-markdown -> markdown-to-pages -> pages-to-json\nxml -> pdf: conditional via xml-to-json -> json-to-markdown -> markdown-to-pdf\nxml -> plist: conditional via xml-to-json -> json-to-plist\nxml -> rtf: lossy via xml-to-json -> json-to-markdown -> markdown-to-rtf\nxml -> text: lossy via xml-to-json -> json-to-markdown -> markdown-to-text\nxml -> toml: conditional via xml-to-toml\nxml -> tsv: conditional via xml-to-json -> json-to-tsv\nxml -> vcf: conditional via xml-to-json -> json-to-vcf\nxml -> xlsx: conditional via xml-to-json -> json-to-xlsx\nxml -> yaml: conditional via xml-to-yaml\nyaml -> bplist: conditional via yaml-to-json -> json-to-bplist\nyaml -> cbor: conditional via yaml-to-json -> json-to-cbor\nyaml -> csv: conditional via yaml-to-json -> json-to-csv\nyaml -> docx: conditional via yaml-to-json -> json-to-markdown -> markdown-to-docx\nyaml -> epub: lossy via yaml-to-json -> json-to-markdown -> markdown-to-epub\nyaml -> html: conditional via yaml-to-json -> json-to-markdown -> markdown-to-html\nyaml -> ics: conditional via yaml-to-json -> json-to-ics\nyaml -> ini: conditional via yaml-to-json -> json-to-ini\nyaml -> json: conditional via yaml-to-json\nyaml -> jsonl: conditional via yaml-to-json -> json-to-jsonl\nyaml -> markdown: conditional via yaml-to-json -> json-to-markdown\nyaml -> markdown-json: conditional via yaml-to-json -> json-to-markdown -> markdown-to-json\nyaml -> msgpack: conditional via yaml-to-json -> json-to-msgpack\nyaml -> npy: conditional via yaml-to-json -> json-to-csv -> csv-to-npy\nyaml -> numbers: conditional via yaml-to-json -> json-to-numbers\nyaml -> ods: conditional via yaml-to-json -> json-to-ods\nyaml -> odt: lossy via yaml-to-json -> json-to-markdown -> markdown-to-odt\nyaml -> pages: lossy via yaml-to-json -> json-to-markdown -> markdown-to-pages\nyaml -> pages-json: lossy via yaml-to-json -> json-to-markdown -> markdown-to-pages -> pages-to-json\nyaml -> pdf: conditional via yaml-to-json -> json-to-markdown -> markdown-to-pdf\nyaml -> plist: conditional via yaml-to-json -> json-to-plist\nyaml -> rtf: lossy via yaml-to-json -> json-to-markdown -> markdown-to-rtf\nyaml -> text: lossy via yaml-to-json -> json-to-markdown -> markdown-to-text\nyaml -> toml: conditional via yaml-to-toml\nyaml -> tsv: conditional via yaml-to-json -> json-to-tsv\nyaml -> vcf: conditional via yaml-to-json -> json-to-vcf\nyaml -> xlsx: conditional via yaml-to-json -> json-to-xlsx\nyaml -> xml: conditional via yaml-to-xml\nz64 -> n64: lossless via z64-to-n64\nz64 -> v64: lossless via z64-to-v64\n"
    );

    let markdown = run(&["paths", "--markdown"]);
    assert!(stdout(&markdown).starts_with("# Formats\n"));
    assert!(!stdout(&markdown).contains("## Paths"));
    assert!(stdout(&markdown).contains("```mermaid\ngraph LR\n"));
    assert!(stdout(&markdown).contains("  pages --- docx\n"));

    let conversions = run(&["paths", "--conversions"]);
    assert_eq!(code(&conversions), 0);
    assert!(stdout(&conversions).starts_with("# Conversions\n"));
    assert!(stdout(&conversions).contains("## Converters\n"));
    assert!(stdout(&conversions).contains("| csv | json | lossless | csv-to-json |"));
}

#[test]
fn version_help_and_usage_errors() {
    let version = run(&["version"]);
    assert_eq!(
        stdout(&version),
        format!("sublime {}\n", env!("CARGO_PKG_VERSION"))
    );
    let help = run(&["--help"]);
    assert_eq!(code(&help), 0);
    assert!(stdout(&help).contains("USAGE"));
    let nothing = run(&[]);
    assert_eq!(code(&nothing), 4);
    let bogus = run(&["bogus"]);
    assert_eq!(code(&bogus), 4);
    let missing_input = run(&["convert"]);
    assert_eq!(code(&missing_input), 4);
}

#[test]
fn missing_input_file_is_an_error() {
    let output = run(&[
        "convert",
        "/nonexistent/definitely/missing.csv",
        "--to",
        "json",
    ]);
    assert_eq!(code(&output), 1);
    assert!(stderr(&output).contains("opening"));
}

#[test]
fn markdown_to_html_via_extension() {
    let input = fixture("markdown/sample.md");
    let output = run(&["convert", input.to_str().unwrap(), "--to", "html"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "<h1>Sample</h1>\n<p>A paragraph with <em>emphasis</em> and a <a href=\"https://example.com\">link</a>.</p>\n<ul>\n<li>one</li>\n<li>two</li>\n</ul>\n<table>\n<thead>\n<tr>\n<th>a</th>\n<th>b</th>\n</tr>\n</thead>\n<tbody>\n<tr>\n<td>1</td>\n<td>2</td>\n</tr>\n</tbody>\n</table>\n"
    );
    let check = run(&["check", "markdown", "html"]);
    assert_eq!(code(&check), 0);
    assert_eq!(
        stdout(&check),
        "markdown -> html\n  1. markdown-to-html (native, lossless)\nfidelity: lossless\noptions: none\n"
    );
}

#[test]
fn markdown_to_text_via_extension() {
    let input = fixture("markdown/sample.md");
    let output = run(&["convert", input.to_str().unwrap(), "--to", "text"]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "Sample\n\nA paragraph with emphasis and a link (https://example.com).\n\n- one\n- two\n\na  b\n-  -\n1  2\n"
    );
}

#[test]
fn markdown_round_trips_through_json() {
    let input = fixture("markdown/sample.md");
    let json_path = temp_path("sample.events.json");
    let to_json = run(&[
        "convert",
        input.to_str().unwrap(),
        json_path.to_str().unwrap(),
        "--to",
        "markdown-json",
    ]);
    assert_eq!(code(&to_json), 0, "stderr: {}", stderr(&to_json));
    let back = run(&[
        "convert",
        json_path.to_str().unwrap(),
        "--from",
        "markdown-json",
        "--to",
        "markdown",
    ]);
    assert_eq!(code(&back), 0, "stderr: {}", stderr(&back));
    let original = std::fs::read_to_string(&input).unwrap();
    assert_eq!(stdout(&back), original);
    let check = run(&["check", "markdown-json", "html"]);
    assert_eq!(code(&check), 0);
    assert!(stdout(&check).contains("markdown-json-to-markdown"));
    std::fs::remove_file(json_path).ok();
}

#[test]
fn pages_round_trips_through_json_on_the_command_line() {
    let input = fixture("pages/text-styles.pages");
    let json_path = temp_path("text-styles.pages.json");
    let pages_path = temp_path("text-styles-again.pages");
    let to_json = run(&[
        "convert",
        input.to_str().unwrap(),
        json_path.to_str().unwrap(),
        "--to",
        "pages-json",
    ]);
    assert_eq!(code(&to_json), 0, "stderr: {}", stderr(&to_json));
    let json = std::fs::read_to_string(&json_path).unwrap();
    assert!(json.starts_with("{\"format\":\"pages-json\""));
    assert!(json.contains("\"@type\":\"TSWP.StorageArchive\""));
    assert!(json.contains("Heading One"));
    let back = run(&[
        "convert",
        json_path.to_str().unwrap(),
        pages_path.to_str().unwrap(),
        "--from",
        "pages-json",
    ]);
    assert_eq!(code(&back), 0, "stderr: {}", stderr(&back));
    let again = run(&[
        "convert",
        pages_path.to_str().unwrap(),
        "--to",
        "pages-json",
    ]);
    assert_eq!(code(&again), 0, "stderr: {}", stderr(&again));
    assert_eq!(stdout(&again), json);
    std::fs::remove_file(json_path).ok();
    std::fs::remove_file(pages_path).ok();
}

#[test]
fn pages_to_docx_via_extension() {
    let input = fixture("pages/text-styles.pages");
    let output_path = temp_path("text-styles.docx");
    let output = run(&[
        "convert",
        input.to_str().unwrap(),
        output_path.to_str().unwrap(),
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let bytes = std::fs::read(&output_path).unwrap();
    assert!(bytes.starts_with(b"PK"));
    assert!(bytes.len() > 2_000);
    std::fs::remove_file(output_path).ok();
}

// ---- batch conversion ----

fn batch_dir(name: &str) -> Scratch {
    let dir = temp_path(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("in/sub")).unwrap();
    fs::write(dir.join("in/a.csv"), "x,y\n1,2\n").unwrap();
    fs::write(dir.join("in/b.csv"), "x,y\n3,4\n").unwrap();
    fs::write(dir.join("in/sub/c.toml"), "k = 1\n").unwrap();
    fs::write(dir.join("in/notes.zzz"), "not a format").unwrap();
    dir
}

#[test]
fn batch_converts_a_directory_recursively_into_an_out_dir() {
    let dir = batch_dir("batch-dir");
    let out = run(&[
        "convert",
        dir.join("in").to_str().unwrap(),
        "-r",
        "--to",
        "json",
        "--out-dir",
        dir.join("out").to_str().unwrap(),
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(dir.join("out/a.json")).unwrap(),
        r#"[{"x":"1","y":"2"}]"#
    );
    assert_eq!(
        fs::read_to_string(dir.join("out/b.json")).unwrap(),
        r#"[{"x":"3","y":"4"}]"#
    );
    assert_eq!(
        fs::read_to_string(dir.join("out/sub/c.json")).unwrap(),
        r#"{"k":1}"#
    );
    assert!(!dir.join("out/notes.json").exists());
    assert!(
        stderr(&out).contains("3 converted, 1 skipped"),
        "{}",
        stderr(&out)
    );
    assert!(!dir.join("out/a.json.part").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn two_inputs_are_not_mistaken_for_an_output_and_a_trailing_directory_is_a_batch() {
    let dir = batch_dir("batch-beside");
    let a = dir.join("in/a.csv");
    let b = dir.join("in/b.csv");
    // The old reading, "write a.csv's TSV over b.csv", is refused.
    let out = run(&[
        "convert",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        "--to",
        "tsv",
    ]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(stderr(&out).contains("--out-dir"), "{}", stderr(&out));
    assert_eq!(fs::read_to_string(&b).unwrap(), "x,y\n3,4\n");
    let mut target = dir.join("target").into_os_string();
    target.push("/");
    let out = run(&[
        "convert",
        a.to_str().unwrap(),
        b.to_str().unwrap(),
        target.to_str().unwrap(),
        "--to",
        "yaml",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(
        fs::read_to_string(dir.join("target/b.yaml")).unwrap(),
        "- x: \"3\"\n  y: \"4\"\n"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batch_expands_a_quoted_glob_and_dry_run_writes_nothing() {
    let dir = batch_dir("batch-glob");
    let pattern = format!("{}/in/*.csv", dir.display());
    let out = run(&["convert", &pattern, "--to", "json", "--dry-run"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = stderr(&out);
    assert!(
        text.contains("a.csv ->") && text.contains("b.csv ->"),
        "{text}"
    );
    assert!(text.contains("2 would be written (dry run)"), "{text}");
    assert!(!dir.join("in/a.json").exists());
    let out = run(&["convert", &pattern, "--to", "json"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(dir.join("in/a.json").exists() && dir.join("in/b.json").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn batch_goes_on_after_a_bad_file_and_refuses_collisions_and_missing_to() {
    let dir = batch_dir("batch-errors");
    fs::write(dir.join("in/bad.csv"), "\"never closed\n").unwrap();
    let out = run(&[
        "convert",
        dir.join("in").to_str().unwrap(),
        "--to",
        "json",
        "--out-dir",
        dir.join("out").to_str().unwrap(),
    ]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    assert!(stderr(&out).contains("failed: "), "{}", stderr(&out));
    assert!(dir.join("out/a.json").exists());
    assert!(!dir.join("out/bad.json").exists());
    assert!(!dir.join("out/bad.json.part").exists());
    fs::write(dir.join("in/a.tsv"), "x\ty\n").unwrap();
    let out = run(&[
        "convert",
        dir.join("in/a.csv").to_str().unwrap(),
        dir.join("in/a.tsv").to_str().unwrap(),
        "--to",
        "json",
        "--out-dir",
        dir.join("out").to_str().unwrap(),
    ]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("would both write"),
        "{}",
        stderr(&out)
    );
    let out = run(&[
        "convert",
        dir.join("in/a.csv").to_str().unwrap(),
        dir.join("in/b.csv").to_str().unwrap(),
        "--out-dir",
        dir.join("out").to_str().unwrap(),
    ]);
    assert_eq!(code(&out), 4, "{}", stderr(&out));
    assert!(stderr(&out).contains("--to"), "{}", stderr(&out));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn images_merge_into_one_pdf_a_page_each() {
    let dir = batch_dir("merge");
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let png = fixtures.join("png/basn2c08.png");
    let jpeg = fixtures.join("jpeg/photo-200x130-q75-420.jpg");
    let qoi = fixtures.join("qoi/photo-64x64-rgba.qoi");
    let output = dir.join("scan.pdf");
    let result = run(&[
        "-q",
        "convert",
        png.to_str().unwrap(),
        jpeg.to_str().unwrap(),
        qoi.to_str().unwrap(),
        output.to_str().unwrap(),
    ]);
    assert_eq!(
        code(&result),
        0,
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let pdf = fs::read(&output).unwrap();
    let text = String::from_utf8_lossy(&pdf);
    assert!(text.starts_with("%PDF-1.7"));
    assert!(text.contains("/Count 3"));
    assert!(text.contains("/MediaBox [0 0 32 32]"));
    assert!(text.contains("/MediaBox [0 0 200 130]"));
    assert!(text.contains("/MediaBox [0 0 64 64]"));
    assert!(text.contains("/SMask"));
    assert!(!dir.join("scan.pdf.part").exists());

    // A document among the inputs is refused before anything is written.
    let markdown = dir.join("notes.md");
    fs::write(&markdown, "# notes\n").unwrap();
    let refused = dir.join("refused.pdf");
    let result = run(&[
        "convert",
        png.to_str().unwrap(),
        markdown.to_str().unwrap(),
        refused.to_str().unwrap(),
    ]);
    assert_eq!(code(&result), 4);
    assert!(!refused.exists());
}

#[test]
fn a_workbook_into_csv_is_a_folder_of_sheets() {
    let input = fixture("xlsx/types.xlsx");
    let directory = temp_path("workbook");
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    let output_path = directory.join("types.csv");
    let output = run(&[
        "convert",
        input.to_str().unwrap(),
        output_path.to_str().unwrap(),
    ]);
    // Its formulas are a loss.
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("2 formulas were saved as their values"),
        "{}",
        stderr(&output)
    );
    assert!(
        stderr(&output).contains("2 files in"),
        "{}",
        stderr(&output)
    );
    let folder = directory.join("types");
    let first = std::fs::read_to_string(folder.join("Data.csv")).unwrap();
    let second = std::fs::read_to_string(folder.join("Other sheet.csv")).unwrap();
    assert_eq!(
        first,
        std::fs::read_to_string(fixture("xlsx/types.csv")).unwrap()
    );
    assert_eq!(
        second,
        std::fs::read_to_string(fixture("xlsx/types.sheet2.csv")).unwrap()
    );
    assert!(!output_path.exists());
    // A workbook of one sheet is one file, as before.
    let single = directory.join("date1904.csv");
    let output = run(&[
        "convert",
        fixture("xlsx/date1904.xlsx").to_str().unwrap(),
        single.to_str().unwrap(),
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    assert!(single.is_file());
    let _ = std::fs::remove_dir_all(&directory);
}

/// A database is read as a workbook is, with the log beside it, and its
/// folder is left as it was: no lock, no shared memory, nothing written.
#[test]
fn a_database_into_csv_is_a_folder_of_tables() {
    let directory = temp_path("database");
    let _ = std::fs::remove_dir_all(&directory);
    let source = directory.join("source");
    std::fs::create_dir_all(&source).unwrap();
    for name in ["logged.db", "logged.db-wal"] {
        std::fs::copy(fixture("sqlite").join(name), source.join(name)).unwrap();
    }
    let input = source.join("logged.db");
    let output_path = directory.join("logged.csv");
    let output = run(&[
        "convert",
        input.to_str().unwrap(),
        output_path.to_str().unwrap(),
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
    let rows = std::fs::read_to_string(directory.join("logged/t.csv")).unwrap();
    assert!(rows.contains("7,changed\n"), "{rows}");
    let later = std::fs::read_to_string(directory.join("logged/made_later.csv")).unwrap();
    assert_eq!(later, "y\n1\n");
    let mut left: Vec<String> = std::fs::read_dir(&source)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["logged.db", "logged.db-wal"]);
    for name in ["logged.db", "logged.db-wal"] {
        assert_eq!(
            std::fs::read(source.join(name)).unwrap(),
            std::fs::read(fixture("sqlite").join(name)).unwrap()
        );
    }
    // From a pipe there is no log to find, and a warning says so.
    let mut child = Command::new(env!("CARGO_BIN_EXE_sublime"))
        .args(["convert", "-", "--from", "sqlite", "--to", "json"])
        .stdin(std::fs::File::open(&input).unwrap())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(child.stdin.is_none());
    let mut warned = String::new();
    std::io::Read::read_to_string(child.stderr.as_mut().unwrap(), &mut warned).unwrap();
    assert!(warned.contains("write-ahead log mode"), "{warned}");
    child.wait().unwrap();
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn a_workbook_on_stdout_is_its_first_sheet_and_a_loss() {
    let input = fixture("xlsx/types.xlsx");
    let output = run(&["convert", input.to_str().unwrap(), "--to", "csv"]);
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output),
        std::fs::read_to_string(fixture("xlsx/types.csv")).unwrap()
    );
    assert!(stderr(&output).contains("left out 1 more (Other sheet)"));
    // Picking the sheet is one part, no loss.
    let output = run(&[
        "convert",
        input.to_str().unwrap(),
        "--to",
        "csv",
        "--sheet",
        "Other sheet",
    ]);
    assert_eq!(code(&output), 0, "stderr: {}", stderr(&output));
}

#[test]
fn a_package_saved_as_a_folder_is_one_document() {
    // Unpack the Numbers fixture into `sheets.numbers/`, as Numbers saves
    // a package when asked for a folder.
    let bytes = std::fs::read(fixture("numbers/sheets.numbers")).unwrap();
    let archive = sublime::io::zip::ZipArchive::parse(&bytes).unwrap();
    let directory = temp_path("package-folder");
    let _ = std::fs::remove_dir_all(&directory);
    let package = directory.join("sheets.numbers");
    for entry in archive.entries() {
        if entry.is_directory() {
            continue;
        }
        let path = package.join(&entry.name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut data = Vec::new();
        archive.read(entry, &mut data).unwrap();
        std::fs::write(path, data).unwrap();
    }
    let output = run(&["convert", package.to_str().unwrap(), "-", "--to", "json"]);
    // Exit 2: a table's blank header cell is renamed `column_N`.
    assert_eq!(code(&output), 2, "stderr: {}", stderr(&output));
    assert!(
        stdout(&output).starts_with("{\"ZZZ_Sheet_1 - ZZZ_Table_1\":["),
        "{}",
        stdout(&output)
    );
    // Among other inputs, the folder is still one document.
    let out_dir = directory.join("out");
    let batch = run(&[
        "convert",
        directory.to_str().unwrap(),
        "--to",
        "json",
        "--out-dir",
        out_dir.to_str().unwrap(),
    ]);
    assert_eq!(code(&batch), 2, "stderr: {}", stderr(&batch));
    assert!(out_dir.join("sheets.json").is_file());
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn an_option_the_conversion_does_not_use_warns_and_strict_refuses_it() {
    let input = fixture("csv/simple.csv");
    let input = input.to_str().unwrap();
    let warned = run(&["convert", input, "--to", "json", "--quality", "50"]);
    assert_eq!(code(&warned), 0, "stderr: {}", stderr(&warned));
    assert!(stderr(&warned).contains("--quality has no effect on csv -> json"));
    let refused = run(&[
        "convert",
        input,
        "--to",
        "json",
        "--quality",
        "50",
        "--strict",
    ]);
    assert_eq!(code(&refused), 4);
    assert!(stderr(&refused).contains("--quality has no effect"));
    assert!(stdout(&refused).is_empty(), "nothing written when refused");
    // One the path does use is not mentioned.
    let used = run(&["convert", input, "--to", "json", "--delimiter", ","]);
    assert!(!stderr(&used).contains("no effect"), "{}", stderr(&used));
}

#[test]
fn effort_takes_three_levels() {
    let input = fixture("png/basn2c08.png");
    let input = input.to_str().unwrap();
    for level in ["fast", "balanced", "max"] {
        let output = run(&["convert", input, "--to", "heic", "--effort", level]);
        assert_ne!(code(&output), 4, "{level}: {}", stderr(&output));
        assert!(
            !stderr(&output).contains("no effect"),
            "{level}: {}",
            stderr(&output)
        );
        assert_eq!(&stdout_bytes(&output)[4..12], b"ftypheic", "{level}");
    }
    let bad = run(&["convert", input, "--to", "heic", "--effort", "turbo"]);
    assert_eq!(code(&bad), 4);
    assert!(stderr(&bad).contains("fast, balanced, or max"));
    // Lossless PNG takes effort, not quality.
    let png = run(&["convert", input, "--to", "tiff", "--quality", "90"]);
    assert!(stderr(&png).contains("--quality has no effect on png -> tiff"));
}

#[test]
fn a_webp_is_lossless_until_a_quality_is_given() {
    let input = fixture("png/basn2c08.png");
    let input = input.to_str().unwrap();
    let plain = run(&["convert", input, "--to", "webp"]);
    assert_eq!(&stdout_bytes(&plain)[12..16], b"VP8L");
    assert!(!stderr(&plain).contains("lossy"), "{}", stderr(&plain));
    let lossy = run(&["convert", input, "--to", "webp", "--quality", "60"]);
    assert_eq!(&stdout_bytes(&lossy)[12..16], b"VP8 ");
    assert!(
        stderr(&lossy).contains("coded lossy at quality 60"),
        "{}",
        stderr(&lossy)
    );
    assert!(!stderr(&lossy).contains("no effect"));
    let check = run(&["check", "png", "webp"]);
    assert!(
        stdout(&check).contains("--quality (lossless when absent)"),
        "{}",
        stdout(&check)
    );
}

#[test]
fn check_and_formats_list_the_options_honoured() {
    let check = run(&["check", "png", "heic"]);
    assert!(
        stdout(&check).contains("options: --quality (default 50), --effort (default balanced)"),
        "{}",
        stdout(&check)
    );
    let none = run(&["check", "json", "yaml"]);
    assert!(stdout(&none).contains("options: none"));
    let formats = run(&["formats"]);
    assert!(
        stdout(&formats).contains("read: --page, --pages, --dpi (default 150); written: --font")
    );
}

fn stdout_bytes(output: &Output) -> &[u8] {
    &output.stdout
}

#[test]
fn max_effort_documents_and_images_read_back_as_balanced_ones() {
    // Smaller or not, a max-effort file holds what the balanced one does.
    let markdown = fixture("markdown/report.md");
    let csv = fixture("csv/simple.csv");
    let png = fixture("png/basn2c08.png");
    for (input, to, back) in [
        (&markdown, "docx", "markdown"),
        (&csv, "xlsx", "csv"),
        (&png, "tiff", "png"),
    ] {
        let mut read = Vec::new();
        for effort in ["balanced", "max", "fast"] {
            let written = temp_path(&format!("effort-{effort}.{to}"));
            let output = run(&[
                "convert",
                input.to_str().unwrap(),
                written.to_str().unwrap(),
                "--effort",
                effort,
            ]);
            assert!(
                code(&output) != 1 && code(&output) != 4,
                "{to} {effort}: {}",
                stderr(&output)
            );
            assert!(
                !stderr(&output).contains("no effect"),
                "{}",
                stderr(&output)
            );
            let again = run(&["convert", written.to_str().unwrap(), "--to", back]);
            read.push(again.stdout);
        }
        assert!(read.windows(2).all(|pair| pair[0] == pair[1]), "{to}");
    }
}

/// An image set on a PDF page holds no text and a page of text no image,
/// so no path joins images to documents or data through PDF: exit 3, with
/// and without `--via`, and nothing written.
#[test]
fn images_and_documents_do_not_join_through_pdf() {
    for (from, to) in [("png", "csv"), ("png", "markdown"), ("jpeg", "docx")] {
        for (from, to) in [(from, to), (to, from)] {
            let checked = run(&["check", from, to]);
            assert_eq!(code(&checked), 3, "{from} -> {to}");
            let message = format!("no conversion path from '{from}' to '{to}'");
            assert!(stderr(&checked).contains(&message), "{}", stderr(&checked));
        }
    }
    let png = fixture("png/basn2c08.png");
    for extension in ["csv", "md", "docx", "json", "xlsx"] {
        let target = temp_path(&format!("picture.{extension}"));
        let converted = run(&["convert", png.to_str().unwrap(), target.to_str().unwrap()]);
        assert_eq!(code(&converted), 3, "{extension}");
        assert!(!target.exists(), "{extension}");
        let forced = run(&[
            "convert",
            png.to_str().unwrap(),
            target.to_str().unwrap(),
            "--via",
            "pdf",
        ]);
        assert_eq!(code(&forced), 3, "{extension}");
        assert!(!target.exists(), "{extension}");
    }
    let table = temp_path("table-for-picture.csv");
    fs::write(&table, "a,b\n1,2\n").unwrap();
    let target = temp_path("table.png");
    let converted = run(&["convert", table.to_str().unwrap(), target.to_str().unwrap()]);
    assert_eq!(code(&converted), 3);
    assert!(!target.exists());
    let _ = fs::remove_file(&table);
}

/// The paths PDF is an end of stay: an image goes onto a page and comes
/// back out of it, a table goes onto a page, and a page's text comes out.
#[test]
fn pdf_is_still_reached_from_both_sides() {
    for (from, to) in [
        ("png", "pdf"),
        ("pdf", "png"),
        ("csv", "pdf"),
        ("docx", "pdf"),
        ("pdf", "docx"),
        ("pdf", "text"),
    ] {
        let checked = run(&["check", from, to]);
        assert!(matches!(code(&checked), 0 | 2), "{from} -> {to}");
    }
    let page = temp_path("picture.pdf");
    let png = fixture("png/basn2c08.png");
    let set = run(&[
        "-q",
        "convert",
        png.to_str().unwrap(),
        page.to_str().unwrap(),
    ]);
    assert!(matches!(code(&set), 0 | 2), "{}", stderr(&set));
    let back = temp_path("picture-back.png");
    let taken = run(&[
        "-q",
        "convert",
        page.to_str().unwrap(),
        back.to_str().unwrap(),
    ]);
    assert!(matches!(code(&taken), 0 | 2), "{}", stderr(&taken));
    assert!(fs::metadata(&back).unwrap().len() > 0);

    // The page is a picture: there is no text in it to convert, which is
    // a failure and not an empty file.
    for extension in ["txt", "md", "docx"] {
        let target = temp_path(&format!("scan.{extension}"));
        let read = run(&["convert", page.to_str().unwrap(), target.to_str().unwrap()]);
        assert_eq!(code(&read), 1, "{extension}");
        assert!(
            stderr(&read).contains("the PDF has no text to convert"),
            "{}",
            stderr(&read)
        );
        assert!(!target.exists(), "{extension}");
    }
    let _ = fs::remove_file(&page);
    let _ = fs::remove_file(&back);
}

/// A document without a table has nothing for a table format to hold:
/// exit 1 and no file, where an empty one would pass for a conversion. An
/// empty document is all there in an empty file.
#[test]
fn a_document_without_a_table_fails_into_a_table_format() {
    let prose = temp_path("prose.md");
    fs::write(&prose, "# Title\n\nNothing but prose.\n").unwrap();
    for extension in [
        "csv", "tsv", "json", "jsonl", "xlsx", "ods", "numbers", "yaml",
    ] {
        let target = temp_path(&format!("prose.{extension}"));
        let converted = run(&["convert", prose.to_str().unwrap(), target.to_str().unwrap()]);
        assert_eq!(code(&converted), 1, "{extension}");
        assert!(
            stderr(&converted).contains("error: the document has no table to convert"),
            "{}",
            stderr(&converted)
        );
        assert!(!target.exists(), "{extension}");
    }
    let to_stdout = run(&["convert", prose.to_str().unwrap(), "--to", "csv"]);
    assert_eq!(code(&to_stdout), 1);
    assert_eq!(stdout(&to_stdout), "");

    // The same through a chain: the last converter's failure is the run's.
    let html = temp_path("prose.html");
    fs::write(&html, "<h1>Title</h1><p>Nothing but prose.</p>").unwrap();
    let target = temp_path("prose-from-html.csv");
    let chained = run(&["convert", html.to_str().unwrap(), target.to_str().unwrap()]);
    assert_eq!(code(&chained), 1);
    assert!(stderr(&chained).contains("the document has no table to convert"));
    assert!(!target.exists());

    let empty = temp_path("empty.md");
    fs::write(&empty, "").unwrap();
    let target = temp_path("empty.csv");
    let converted = run(&["convert", empty.to_str().unwrap(), target.to_str().unwrap()]);
    assert!(matches!(code(&converted), 0 | 2), "{}", stderr(&converted));
    assert_eq!(fs::read(&target).unwrap(), b"");
    assert!(stderr(&converted).contains("the document has no table; the output is empty"));
    for path in [&prose, &html, &empty, &target] {
        let _ = fs::remove_file(path);
    }
}

/// The PDF reader finds no tables, so PDF reaches no table format: no
/// path (exit 3) rather than a conversion that can only fail, whichever
/// document is named between. Its text still reaches every document.
#[test]
fn pdf_reaches_documents_and_no_table_format() {
    for to in [
        "csv", "tsv", "json", "jsonl", "xlsx", "ods", "numbers", "toml", "yaml", "xml",
    ] {
        let checked = run(&["check", "pdf", to]);
        assert_eq!(code(&checked), 3, "{to}");
        let message = format!("no conversion path from 'pdf' to '{to}'");
        assert!(stderr(&checked).contains(&message), "{}", stderr(&checked));
    }
    for to in [
        "markdown",
        "html",
        "text",
        "docx",
        "odt",
        "rtf",
        "epub",
        "pages",
        "markdown-json",
    ] {
        let checked = run(&["check", "pdf", to]);
        assert_eq!(code(&checked), 2, "{to}");
    }
    let table = temp_path("table-for-pdf.csv");
    fs::write(&table, "a,b\n1,2\n").unwrap();
    let page = temp_path("table.pdf");
    let set = run(&[
        "-q",
        "convert",
        table.to_str().unwrap(),
        page.to_str().unwrap(),
    ]);
    assert!(matches!(code(&set), 0 | 2), "{}", stderr(&set));
    let target = temp_path("table-from-pdf.csv");
    for via in [None, Some("markdown"), Some("docx")] {
        let mut args = vec!["convert", page.to_str().unwrap(), target.to_str().unwrap()];
        if let Some(via) = via {
            args.extend(["--via", via]);
        }
        let read = run(&args);
        assert_eq!(code(&read), 3, "{via:?}");
        assert!(
            stderr(&read).contains("no conversion path from 'pdf' to 'csv'"),
            "{}",
            stderr(&read)
        );
        assert!(!target.exists(), "{via:?}");
    }
    let text = run(&["-q", "convert", page.to_str().unwrap(), "--to", "markdown"]);
    assert!(matches!(code(&text), 0 | 2), "{}", stderr(&text));
    assert!(stdout(&text).contains("1 2"), "{}", stdout(&text));
    let _ = fs::remove_file(&table);
    let _ = fs::remove_file(&page);
}

/// The first position of `needle` in a file.
fn position_in(path: &std::path::Path, needle: &[u8]) -> Option<usize> {
    let bytes = fs::read(path).expect("output");
    bytes
        .windows(needle.len())
        .position(|window| window == needle)
}

#[test]
fn a_movie_changes_container_without_loss() {
    let input = fixture("mp4/h264-aac.mov");
    let output = temp_path("container.mp4");
    let result = run(&["convert", input.to_str().unwrap(), output.to_str().unwrap()]);
    assert_eq!(code(&result), 0, "{}", stderr(&result));
    assert!(stderr(&result).contains("mov -> mp4 via mov-to-mp4"));
    let bytes = fs::read(&output).unwrap();
    assert_eq!(&bytes[4..12], b"ftypisom");
    // The index is first unless asked otherwise.
    assert!(position_in(&output, b"moov") < position_in(&output, b"mdat"));
    let last = temp_path("container-end.mp4");
    let result = run(&[
        "convert",
        input.to_str().unwrap(),
        last.to_str().unwrap(),
        "--layout",
        "end",
    ]);
    assert_eq!(code(&result), 0, "{}", stderr(&result));
    assert!(position_in(&last, b"moov") > position_in(&last, b"mdat"));
    let pieces = temp_path("container-fragmented.mp4");
    let result = run(&[
        "convert",
        input.to_str().unwrap(),
        pieces.to_str().unwrap(),
        "--layout",
        "fragmented",
    ]);
    assert_eq!(code(&result), 0, "{}", stderr(&result));
    assert!(position_in(&pieces, b"moof").is_some());
}

#[test]
fn the_audio_is_extracted_and_the_loss_of_the_picture_said() {
    let input = fixture("mp4/h264-aac.mp4");
    let output = temp_path("extract.m4a");
    let result = run(&["convert", input.to_str().unwrap(), output.to_str().unwrap()]);
    assert_eq!(code(&result), 2, "{}", stderr(&result));
    assert!(stderr(&result).contains("the video track (h264) was left out"));
    assert_eq!(&fs::read(&output).unwrap()[4..12], b"ftypM4A ");
    assert_eq!(position_in(&output, b"avcC"), None);
    assert!(position_in(&output, b"esds").is_some());
}

#[test]
fn a_movie_converts_into_its_own_format_with_the_copy_options() {
    let input = fixture("mp4/gps.mp4");
    let output = temp_path("own.mp4");
    let result = run(&[
        "convert",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--no-audio",
        "--strip-metadata",
        "--rotate",
        "90",
        "--start",
        "0.5",
        "--end",
        "0:00.9",
    ]);
    assert_eq!(code(&result), 2, "{}", stderr(&result));
    let said = stderr(&result);
    assert!(
        said.contains("the audio track (aac) was left out"),
        "{said}"
    );
    assert!(
        said.contains("tags and other metadata were removed"),
        "{said}"
    );
    assert!(
        said.contains("cut to the stretch from 0.500 s to 0.900 s"),
        "{said}"
    );
    assert_eq!(position_in(&output, b"esds"), None);
    assert_eq!(position_in(&output, b"Shot somewhere"), None);
    assert_eq!(position_in(&output, b"loci"), None);
    // With no option at all it still converts: the index moves first.
    let plain = temp_path("own-plain.mp4");
    let result = run(&["convert", input.to_str().unwrap(), plain.to_str().unwrap()]);
    assert_eq!(code(&result), 0, "{}", stderr(&result));
    assert!(position_in(&plain, b"loci").is_some());
}

#[test]
fn copy_options_are_checked_and_warned_of() {
    let input = fixture("mp4/h264-aac.mp4");
    let output = temp_path("options.mp4");
    for (flag, value) in [
        ("--rotate", "45"),
        ("--start", "soon"),
        ("--end", "1:99"),
        ("--layout", "sideways"),
        ("--audio-track", "0"),
    ] {
        let result = run(&[
            "convert",
            input.to_str().unwrap(),
            output.to_str().unwrap(),
            flag,
            value,
        ]);
        assert_eq!(code(&result), 4, "{flag} {value}: {}", stderr(&result));
        assert!(stderr(&result).contains(flag), "{}", stderr(&result));
    }
    // A flag the conversion has no use for is warned of, as any other.
    let audio = temp_path("options.m4a");
    let result = run(&[
        "convert",
        input.to_str().unwrap(),
        audio.to_str().unwrap(),
        "--rotate",
        "90",
    ]);
    assert_eq!(code(&result), 2, "{}", stderr(&result));
    assert!(stderr(&result).contains("--rotate has no effect on mp4 -> m4a"));
    let csv = fixture("csv/simple.csv");
    let json = temp_path("options.json");
    let result = run(&[
        "convert",
        csv.to_str().unwrap(),
        json.to_str().unwrap(),
        "--no-audio",
        "--strict",
    ]);
    assert_eq!(code(&result), 4, "{}", stderr(&result));
    // No audio track of that number.
    let result = run(&[
        "convert",
        input.to_str().unwrap(),
        audio.to_str().unwrap(),
        "--audio-track",
        "2",
    ]);
    assert_eq!(code(&result), 1, "{}", stderr(&result));
    assert!(stderr(&result).contains("there is no audio track 2"));
}

#[test]
fn a_movie_from_a_pipe_is_read_and_written_to_one() {
    let bytes = fs::read(fixture("mp4/h264-aac.mp4")).unwrap();
    let result = run_with_stdin(&["convert", "-", "--from", "mp4", "--to", "mov"], &bytes);
    assert_eq!(code(&result), 0, "{}", stderr(&result));
    assert_eq!(&result.stdout[4..12], b"ftypqt  ");
    let listed = run(&["formats"]);
    let text = stdout(&listed);
    assert!(text.contains("mp4"), "{text}");
    assert!(text.contains("--no-audio"), "{text}");
    let checked = run(&["check", "mov", "mp4"]);
    assert!(
        stdout(&checked).contains("--strip-metadata"),
        "{}",
        stdout(&checked)
    );
}

/// `--no-subtitles` lets a copy go ahead that its subtitles stop, and
/// the refusal names the flag.
#[test]
fn a_copy_leaves_the_subtitles_out() {
    // Subtitles that are pictures, which MP4 has no place for.
    let mut bytes = std::fs::read(fixture("containers/h264-aac-srt.mkv")).unwrap();
    let id = b"S_TEXT/UTF8";
    let at = bytes
        .windows(id.len())
        .position(|found| found == id)
        .unwrap();
    bytes[at..at + id.len()].copy_from_slice(b"S_HDMV/PGS\0");
    let input = temp_path("pictures-for-text.mkv");
    std::fs::write(&input, bytes).unwrap();
    let output = temp_path("no-subtitles.mp4");
    let refused = run(&["convert", input.to_str().unwrap(), output.to_str().unwrap()]);
    assert_eq!(code(&refused), 1);
    assert!(
        stderr(&refused).contains("leave the track out (--no-subtitles)"),
        "{}",
        stderr(&refused)
    );
    let copied = run(&[
        "convert",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--no-subtitles",
    ]);
    assert_eq!(code(&copied), 2, "{}", stderr(&copied));
    assert!(
        stderr(&copied).contains("the subtitle track (mkv:S_HDMV/PGS) was left out"),
        "{}",
        stderr(&copied)
    );
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_file(&input);
}

/// A copy that drops what the target cannot hold, as asked, and has
/// nothing left to write fails saying so, with the dropped streams in
/// the JSON log under their own code.
#[test]
fn a_copy_that_drops_every_stream_fails_with_the_dropped_streams() {
    let input = fixture("containers/vp9-vorbis.webm");
    let output = temp_path("nothing-left.m4a");
    let _ = std::fs::remove_file(&output);
    let failed = run(&[
        "--log-format",
        "json",
        "convert",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--drop-unsupported",
    ]);
    assert_eq!(code(&failed), 1, "{}", stderr(&failed));
    let log = stderr(&failed);
    let event = log
        .lines()
        .find(|line| line.contains("\"event\":\"streams_unsupported\""))
        .unwrap_or_else(|| panic!("no streams_unsupported event: {log}"));
    for field in [
        "\"code\":\"no-streams\"",
        "\"target\":\"m4a\"",
        "\"streams\":[{\"index\":1,\"kind\":\"audio\",\"codec\":\"vorbis\",\"holdable_in\":[\"mkv\",\"webm\",\"ogg\"]}]",
        "\"message\":\"nothing is left to write: m4a cannot hold track 2 (audio, vorbis; mkv, webm and ogg can), dropped as --drop-unsupported asks",
    ] {
        assert!(event.contains(field), "{field}: {event}");
    }
    assert!(!output.exists(), "nothing is written");
}

/// A copy into a container that cannot hold one of the file's streams
/// is refused (exit 1, nothing written), in words and, in the JSON log,
/// as an event a program reads; `--drop-unsupported` and `--no-audio`
/// let it go ahead.
#[test]
fn a_copy_with_a_stream_the_target_cannot_hold_is_refused() {
    let input = fixture("containers/vp9-vorbis.webm");
    let output = temp_path("silent.mp4");
    let _ = std::fs::remove_file(&output);
    let refused = run(&["convert", input.to_str().unwrap(), output.to_str().unwrap()]);
    assert_eq!(code(&refused), 1, "{}", stderr(&refused));
    let said = stderr(&refused);
    assert!(
        said.contains("error: mp4 cannot hold track 2 (audio, vorbis; mkv, webm and ogg can)"),
        "{said}"
    );
    assert!(said.contains("--no-audio"), "{said}");
    assert!(said.contains("--drop-unsupported"), "{said}");
    assert!(!output.exists(), "nothing is written of a refused copy");

    let logged = run(&[
        "--log-format",
        "json",
        "convert",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
    ]);
    assert_eq!(code(&logged), 1);
    let log = stderr(&logged);
    let event = log
        .lines()
        .find(|line| line.contains("\"event\":\"streams_unsupported\""))
        .unwrap_or_else(|| panic!("no streams_unsupported event: {log}"));
    for field in [
        "\"converter\":\"webm-to-mp4\"",
        "\"code\":\"stream-unsupported\"",
        "\"target\":\"mp4\"",
        "\"streams\":[{\"index\":1,\"kind\":\"audio\",\"codec\":\"vorbis\",\"holdable_in\":[\"mkv\",\"webm\",\"ogg\"]}]",
        "\"message\":\"mp4 cannot hold track 2 (audio, vorbis; mkv, webm and ogg can).",
    ] {
        assert!(event.contains(field), "{field}: {event}");
    }
    assert!(
        log.lines()
            .any(|line| line.contains("\"event\":\"error\"") && line.contains("\"exit_code\":1")),
        "{log}"
    );
    assert!(!output.exists());

    // Every stream the target cannot hold is in the one event.
    let matroska = fixture("containers/h264-aac-srt.mkv");
    let webm = temp_path("refused.webm");
    let all = run(&[
        "--log-format",
        "json",
        "convert",
        matroska.to_str().unwrap(),
        webm.to_str().unwrap(),
    ]);
    assert_eq!(code(&all), 1);
    let log = stderr(&all);
    for stream in [
        "{\"index\":0,\"kind\":\"video\",\"codec\":\"h264\",\"holdable_in\":[\"mkv\",\"mp4\",\"mov\"]}",
        "{\"index\":1,\"kind\":\"audio\",\"codec\":\"aac\",\"holdable_in\":[\"mkv\",\"mp4\",\"mov\",\"m4a\"]}",
    ] {
        assert!(log.contains(stream), "{stream}: {log}");
    }

    // Asked to drop it: written, with the loss (exit 2).
    let dropped = run(&[
        "convert",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--drop-unsupported",
    ]);
    assert_eq!(code(&dropped), 2, "{}", stderr(&dropped));
    assert!(
        stderr(&dropped).contains("track 2 (audio, vorbis) was dropped: mp4 does not hold it"),
        "{}",
        stderr(&dropped)
    );
    assert!(position_in(&output, b"vp09").is_some());
    let _ = std::fs::remove_file(&output);
    // Left out: the same file, said as a track left out.
    let muted = run(&[
        "convert",
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--no-audio",
    ]);
    assert_eq!(code(&muted), 2, "{}", stderr(&muted));
    assert!(
        stderr(&muted).contains("the audio track (vorbis) was left out"),
        "{}",
        stderr(&muted)
    );
    let _ = std::fs::remove_file(&output);
    // A conversion that has nothing to drop is warned of nothing and
    // loses nothing for the flag.
    let plain = temp_path("plain.mkv");
    let kept = run(&[
        "convert",
        input.to_str().unwrap(),
        plain.to_str().unwrap(),
        "--drop-unsupported",
    ]);
    assert_eq!(code(&kept), 0, "{}", stderr(&kept));
    let _ = std::fs::remove_file(&plain);
    // And the flag is in the help and the formats' options.
    assert!(stdout(&run(&["--help"])).contains("--drop-unsupported"));
}

/// Decoded Opus in WebM, whose length is known only at its end (the
/// file states seconds, not frames), to WAV: written as it comes either
/// way; into a file the sizes are amended at the end, to standard output
/// they stay unknown (`0xFFFFFFFF`) with a warning. The samples are the
/// same.
#[test]
fn a_wav_of_unknown_length_is_amended_in_a_file_and_unsized_on_a_pipe() {
    let input = fixture("opus/ffmpeg-stereo.webm");
    let input = input.to_str().expect("utf8 path");
    let path = temp_path("unknown-length.wav");
    let to_file = run(&["convert", input, path.to_str().expect("utf8 path")]);
    assert_eq!(code(&to_file), 0, "{}", stderr(&to_file));
    assert!(!stderr(&to_file).contains("cannot be rewound"));
    let file = fs::read(&path).expect("written");
    let _ = fs::remove_file(&path);
    let piped = run(&["convert", input, "--to", "wav"]);
    assert_eq!(code(&piped), 0, "{}", stderr(&piped));
    assert!(stderr(&piped).contains("the output cannot be rewound, so the WAV's sizes"));
    let streamed = piped.stdout;
    assert_eq!(streamed.len(), file.len());
    let data = file
        .windows(4)
        .position(|window| window == b"data")
        .expect("a data chunk");
    let riff_size = u32::from_le_bytes(file[4..8].try_into().expect("four bytes"));
    let data_size = u32::from_le_bytes(file[data + 4..data + 8].try_into().expect("four bytes"));
    assert_eq!(riff_size as usize, file.len() - 8);
    assert_eq!(data_size as usize, file.len() - data - 8);
    assert_eq!(streamed[4..8], [0xFF; 4]);
    assert_eq!(streamed[data + 4..data + 8], [0xFF; 4]);
    assert!(
        streamed[data + 8..] == file[data + 8..],
        "the samples are the same"
    );
}

#[test]
fn pictures_into_html_are_named_or_embedded() {
    let book = fixture("epub/pandoc-images.epub");
    let book = book.to_str().unwrap();
    let asked = |images: &str| run(&["convert", book, "--to", "html", "--images", images]);
    let html = |output: &Output| String::from_utf8_lossy(&output.stdout).into_owned();
    let named = asked("names");
    assert_eq!(code(&named), 2);
    assert!(html(&named).contains("src=\"EPUB/media/file0.png\""));
    let embedded = asked("embed");
    assert_eq!(code(&embedded), 0, "{}", stderr(&embedded));
    assert!(html(&embedded).contains("src=\"data:image/png;base64,"));
    assert_eq!(code(&asked("some")), 4);
}
