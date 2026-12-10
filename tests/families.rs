//! A build of some format families only (`--features images,data`):
//! what it lists, and what it says of the formats it leaves out, through
//! the binary. The full build has its own tests; these run in the others.
#![cfg(feature = "trimmed")]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use sublime::families::FAMILIES;
use sublime::format::Format;
use sublime::registry;

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sublime"))
        .args(args)
        .env_remove("SUBLIME_LOG")
        .env("NO_COLOR", "1")
        .output()
        .expect("binary runs")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("utf8")
}

fn temp_dir(name: &str) -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!("sublime-families-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("temp dir");
    path
}

/// The formats of the full product this build does not convert.
fn left_out() -> Vec<&'static Format> {
    let present = registry::all_formats();
    FAMILIES
        .iter()
        .flat_map(|family| family.formats.iter().copied())
        .filter(|format| !present.contains(format))
        .collect()
}

#[test]
fn formats_lists_what_the_build_converts_and_names_the_rest() {
    let output = run(&["formats"]);
    assert!(output.status.success());
    let listed = text(&output.stdout);
    for format in registry::all_formats() {
        let line = format!("{:<14} ", format.id);
        assert!(listed.lines().any(|row| row.starts_with(&line)), "{listed}");
    }
    let absent = left_out();
    for format in &absent {
        let line = format!("{:<14} ", format.id);
        assert!(
            !listed.lines().any(|row| row.starts_with(&line)),
            "{listed}"
        );
    }
    if !absent.is_empty() {
        let names: Vec<&str> = absent.iter().map(|format| format.id).collect();
        assert!(listed.contains("Not in this build"), "{listed}");
        assert!(listed.trim_end().ends_with(&names.join(", ")), "{listed}");
    }
}

#[test]
fn a_format_left_out_is_not_in_this_build() {
    let Some(absent) = left_out()
        .into_iter()
        .find(|format| !format.extensions.is_empty())
    else {
        return;
    };
    let Some(present) = registry::all_formats()
        .into_iter()
        .find(|f| !f.extensions.is_empty())
    else {
        return;
    };
    let directory = temp_dir("absent");
    // Named by its extension: as the input and as the output.
    let input = directory.join(format!("in.{}", absent.extensions[0]));
    fs::write(&input, b"anything").expect("input written");
    let output = directory.join(format!("out.{}", present.extensions[0]));
    let result = run(&["convert", input.to_str().unwrap(), output.to_str().unwrap()]);
    let said = text(&result.stderr);
    assert_eq!(result.status.code(), Some(4), "{said}");
    assert!(said.contains("is not in this build"), "{said}");
    assert!(said.contains(absent.id), "{said}");
    let source = directory.join(format!("in.{}", present.extensions[0]));
    fs::write(&source, b"anything").expect("input written");
    let target = directory.join(format!("out.{}", absent.extensions[0]));
    let result = run(&[
        "convert",
        source.to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    let said = text(&result.stderr);
    assert!(said.contains("is not in this build"), "{said}");
    // Named by its id.
    let result = run(&["convert", source.to_str().unwrap(), "--to", absent.id]);
    let said = text(&result.stderr);
    assert!(said.contains("is not in this build"), "{said}");
    let _ = fs::remove_dir_all(&directory);
}
