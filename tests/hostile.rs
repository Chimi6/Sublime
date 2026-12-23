//! Hostile inputs through the built binary: each must end in a clean error
//! or a valid output, never a signal (a panic aborts in release, a stack
//! overflow always does) and never a hang. A subprocess is the only way to
//! see a stack overflow, so every input runs as its own process.
//!
//! The small inputs are files in `tests/fixtures/hostile`, listed in its
//! `cases.txt`; the large ones (deep nesting, a ragged table) are made here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Far above any case's time: each takes a fraction of a second when the
/// guards hold.
const TIME_LIMIT: Duration = Duration::from_secs(60);

fn hostile(name: &str) -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/fixtures/hostile");
    path.push(name);
    path
}

fn scratch(test: &str) -> PathBuf {
    let directory = std::env::temp_dir().join(format!("sublime-{test}-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("scratch directory");
    directory
}

/// Converts `input` to `extension` and returns the exit code, failing the
/// test on a signal or past the time limit.
fn convert(input: &Path, extension: &str, output_directory: &Path) -> i32 {
    let stem = input
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("input");
    let output = output_directory.join(format!("{stem}.{extension}"));
    let mut child = Command::new(env!("CARGO_BIN_EXE_sublime"))
        .arg("convert")
        .arg("-q")
        .arg(input)
        .arg(&output)
        .env_remove("SUBLIME_LOG")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("binary spawns");
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("child status") {
            break status;
        }
        if started.elapsed() > TIME_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{stem} -> {extension}: still running after {TIME_LIMIT:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = std::fs::remove_file(&output);
    let _ = std::fs::remove_dir_all(&output);
    match status.code() {
        Some(code @ 0..=2) => code,
        Some(code) => panic!("{stem} -> {extension}: exit code {code}"),
        None => panic!("{stem} -> {extension}: killed by a signal ({status})"),
    }
}

/// Whether this build converts a file named `name` into `extension`: a
/// build of some format families only runs the cases of those it has.
fn in_build(name: &str, extension: &str) -> bool {
    let known = sublime::registry::all_formats();
    let from = sublime::format::find_by_extension(Path::new(name), &known);
    let to = sublime::format::find_by_extension(Path::new(&format!("x.{extension}")), &known);
    let (Ok(from), Ok(to)) = (from, to) else {
        return false;
    };
    let converters = sublime::registry::converters_for(from, to, None);
    let options = sublime::planner::PlanOptions::default();
    sublime::planner::plan(converters, from, to, &options).is_ok()
}

#[test]
fn audit_inputs_end_cleanly() {
    let manifest = std::fs::read_to_string(hostile("cases.txt")).expect("cases.txt");
    let output = scratch("hostile-files");
    let mut failures = Vec::new();
    for line in manifest.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [name, extension, expect] = fields[..] else {
            panic!("bad line in cases.txt: {line}");
        };
        if !in_build(name, extension) {
            continue;
        }
        let code = convert(&hostile(name), extension, &output);
        let ended = if code == 1 { "error" } else { "ok" };
        // `any`: refused by a build that reads a page's image out, drawn
        // without it (a loss) by one that draws pages.
        if ended != expect && expect != "any" {
            failures.push(format!("{name} -> {extension}: {ended}, expected {expect}"));
        }
    }
    let _ = std::fs::remove_dir_all(&output);
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Inputs too large to keep as files: nesting far past the limit in every
/// recursive reader, and a ragged Markdown table.
#[test]
fn generated_inputs_end_cleanly() {
    const DEEP: usize = 100_000;
    let deep = |open: &str, middle: &str, close: &str| {
        format!("{}{middle}{}", open.repeat(DEEP), close.repeat(DEEP))
    };
    let mut table = format!("|{}\n|{}\n", "a|".repeat(3_000), "-|".repeat(3_000));
    table.push_str(&"|x|\n".repeat(30_000));
    // Numbers of a million digits, and some that would take gigabytes
    // with the exponent written out.
    let digits = "7".repeat(1_000_000);
    let long = format!("{{\"a\":{digits},\"b\":0.{digits},\"c\":-{digits}e-{digits}}}");
    let exponents = ["1e999999999", "-1.5E-2147483649", "1e99999999999999999999"];
    let exponents = format!("[{}]", exponents.join(","));
    let cases = [
        ("deep.json", deep("[", "", "]"), "yaml", "error"),
        ("deep.jsonl", deep("[", "", "]"), "json", "error"),
        (
            "deep-object.json",
            deep("{\"a\":", "1", "}"),
            "toml",
            "error",
        ),
        ("deep-flow.yaml", deep("[", "", "]"), "json", "error"),
        ("deep-dash.yaml", "- ".repeat(DEEP) + "x\n", "json", "error"),
        ("deep-key.yaml", "? ".repeat(DEEP) + "x\n", "json", "error"),
        (
            "deep-array.toml",
            format!("a = {}", deep("[", "1", "]")),
            "json",
            "error",
        ),
        (
            "deep-inline.toml",
            format!("a = {}", deep("{a = ", "1", "}")),
            "json",
            "error",
        ),
        (
            "deep-dotted.toml",
            "a.".repeat(DEEP) + "a = 1\n",
            "json",
            "error",
        ),
        ("deep.xml", deep("<a>", "x", "</a>"), "json", "error"),
        ("deep-quote.md", ">".repeat(DEEP) + " x\n", "html", "ok"),
        ("deep-list.md", "- ".repeat(DEEP) + "x\n", "html", "ok"),
        (
            "deep-emphasis.md",
            "*a ".repeat(20_000) + &" b*".repeat(20_000),
            "html",
            "ok",
        ),
        ("ragged-table.md", table, "docx", "ok"),
        ("long.cbor.json", long.clone(), "cbor", "ok"),
        ("long.msgpack.json", long.clone(), "msgpack", "ok"),
        ("long.toml.json", long.clone(), "toml", "ok"),
        ("long.yaml.json", long, "yaml", "ok"),
        ("exponents.cbor.json", exponents.clone(), "cbor", "ok"),
        ("exponents.plist.json", exponents.clone(), "plist", "ok"),
        ("exponents.yaml.json", exponents, "yaml", "ok"),
        ("long-key.yaml", format!("{digits}: 1\n"), "cbor", "ok"),
    ];
    let directory = scratch("hostile-generated");
    let mut failures = Vec::new();
    for (name, text, extension, expect) in cases {
        if !in_build(name, extension) {
            continue;
        }
        let input = directory.join(name);
        std::fs::write(&input, text).expect("input written");
        let code = convert(&input, extension, &directory);
        let ended = if code == 1 { "error" } else { "ok" };
        // `any`: refused by a build that reads a page's image out, drawn
        // without it (a loss) by one that draws pages.
        if ended != expect && expect != "any" {
            failures.push(format!("{name} -> {extension}: {ended}, expected {expect}"));
        }
    }
    let _ = std::fs::remove_dir_all(&directory);
    assert!(failures.is_empty(), "{failures:#?}");
}
