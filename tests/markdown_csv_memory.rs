//! `markdown -> csv` writes a table's rows out as it reads them. The
//! many-part path (a file per table) once gathered every table's rows
//! before it wrote the first: for one large table that was several times the
//! input in cell strings on top of the parsed document, where writing as
//! it goes holds the document alone.
//!
//! The check is the process's peak resident memory, which Linux keeps in
//! `/proc/self/status`; this file holds one test so nothing else runs in
//! the process while it is measured.
#![cfg(all(
    target_os = "linux",
    any(all(feature = "data", feature = "documents"), not(feature = "trimmed"))
))]

use sublime::converter::{ConvertOptions, Converter, Input, MemoryParts};
use sublime::converters::rows_document::MARKDOWN_TO_CSV;
use sublime::event::{Context, NullSink};

const ROWS: usize = 300_000;

/// The peak resident set size of this process so far, in bytes.
fn peak_resident_bytes() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").expect("status readable");
    let line = status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .expect("VmHWM line");
    let kilobytes: usize = line
        .split_whitespace()
        .nth(1)
        .expect("VmHWM value")
        .parse()
        .expect("VmHWM number");
    kilobytes * 1024
}

/// One table of `ROWS` rows and the CSV it holds.
fn table() -> (String, String) {
    let mut markdown = String::with_capacity(ROWS * 80);
    let mut csv = String::with_capacity(ROWS * 64);
    markdown.push_str("| id | name | email | city | score | note |\n");
    markdown.push_str("| --- | --- | --- | --- | --- | --- |\n");
    csv.push_str("id,name,email,city,score,note\n");
    for index in 0..ROWS {
        let city = index % 1000;
        let score = (index * 37) % 100;
        markdown.push_str(&format!(
            "| {index} | user{index} | user{index}\\@example.com | City{city} | {score} | plain |\n"
        ));
        csv.push_str(&format!(
            "{index},user{index},user{index}@example.com,City{city},{score},plain\n"
        ));
    }
    (markdown, csv)
}

#[test]
fn one_large_table_is_written_as_it_is_read() {
    let (markdown, expected) = table();
    let options = ConvertOptions::default();
    let mut sink = NullSink;
    let mut context = Context::new(&mut sink, &options);
    let mut parts = MemoryParts::default();
    let mut source: &[u8] = markdown.as_bytes();

    let before = peak_resident_bytes();
    MARKDOWN_TO_CSV
        .convert_parts(Input::Stream(&mut source), &mut parts, &mut context)
        .expect("converts");
    let after = peak_resident_bytes();

    assert_eq!(parts.parts.len(), 1);
    assert_eq!(parts.parts[0].0, "Table 1");
    assert!(parts.parts[0].1 == expected.as_bytes(), "the rows differ");

    // Measured on this input: 3.8 times the input written as it is read,
    // 9.4 times with the rows gathered first.
    let grown = after - before;
    let limit = markdown.len() * 6;
    assert!(
        grown < limit,
        "converting {} bytes of Markdown raised peak memory by {grown} bytes; the limit is {limit}",
        markdown.len()
    );
}
