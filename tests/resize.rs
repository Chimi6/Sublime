//! Resizing images (`--width`, `--height`, `--fit`, `--scale`, `--sizes`)
//! through the binary: sizes, reports, refusals, and the paths it takes.
#![cfg(any(feature = "images", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_sublime"))
}

fn fixture(relative: &str) -> String {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/fixtures");
    path.push(relative);
    path.to_string_lossy().into_owned()
}

fn run(args: &[&str]) -> Output {
    Command::new(binary())
        .args(args)
        .env_remove("SUBLIME_LOG")
        .env("NO_COLOR", "1")
        .output()
        .expect("binary runs")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn code(output: &Output) -> i32 {
    output.status.code().expect("exit code")
}

fn temp_path(name: &str) -> String {
    let mut path = std::env::temp_dir();
    path.push(format!("sublime-resize-{}-{name}", std::process::id()));
    path.to_string_lossy().into_owned()
}

/// Converts to a new file, expecting `exit`, and returns its bytes.
fn convert(input: &str, name: &str, flags: &[&str], exit: i32) -> (Vec<u8>, String) {
    let output_path = temp_path(name);
    let mut args = vec!["convert", input, output_path.as_str()];
    args.extend_from_slice(flags);
    let output = run(&args);
    assert_eq!(code(&output), exit, "{args:?}: {}", stderr(&output));
    let bytes = fs::read(&output_path).unwrap_or_default();
    let _ = fs::remove_file(&output_path);
    (bytes, stderr(&output))
}

fn png_size(png: &[u8]) -> (u32, u32) {
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    (width, height)
}

fn jpeg_size(jpeg: &[u8]) -> (u32, u32) {
    let mut at = 2;
    while at + 9 < jpeg.len() {
        let marker = jpeg[at + 1];
        let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
        if matches!(marker, 0xC0..=0xC2) {
            let height = u16::from_be_bytes([jpeg[at + 5], jpeg[at + 6]]);
            let width = u16::from_be_bytes([jpeg[at + 7], jpeg[at + 8]]);
            return (u32::from(width), u32::from(height));
        }
        at += 2 + length;
    }
    panic!("no frame header");
}

#[test]
fn width_alone_keeps_the_aspect_and_reports_the_resize() {
    let input = fixture("jpeg/edges-100x75-q75-420.jpg");
    let (png, report) = convert(&input, "aspect.png", &["--width", "40"], 2);
    assert_eq!(png_size(&png), (40, 30));
    assert!(report.contains("resized from 100x75 to 40x30"), "{report}");
    let (png, _) = convert(&input, "tall.png", &["--height", "150"], 2);
    assert_eq!(png_size(&png), (200, 150));
}

#[test]
fn each_fit_and_a_scale() {
    let input = fixture("jpeg/edges-100x75-q75-420.jpg");
    let cases: [(&[&str], (u32, u32)); 6] = [
        (&["--width", "50", "--height", "50"], (50, 38)),
        (
            &["--width", "50", "--height", "50", "--fit", "contain"],
            (50, 38),
        ),
        (
            &["--width", "50", "--height", "50", "--fit", "cover"],
            (50, 50),
        ),
        (
            &["--width", "50", "--height", "20", "--fit", "fill"],
            (50, 20),
        ),
        (
            &["--width", "500", "--height", "500", "--fit", "inside"],
            (100, 75),
        ),
        (&["--scale", "0.5"], (50, 38)),
    ];
    for (flags, size) in cases {
        let (png, _) = convert(
            &input,
            "fit.png",
            flags,
            if size == (100, 75) { 0 } else { 2 },
        );
        assert_eq!(png_size(&png), size, "{flags:?}");
    }
    let (_, report) = convert(
        &input,
        "cover.png",
        &["--width", "50", "--height", "50", "--fit", "cover"],
        2,
    );
    assert!(
        report.contains("cropping 12 pixels from the left and 13 from the right"),
        "{report}"
    );
}

#[test]
fn an_image_resizes_into_its_own_format() {
    let input = fixture("jpeg/edges-100x75-q75-420.jpg");
    let (jpeg, report) = convert(&input, "thumb.jpg", &["--width", "32"], 2);
    assert_eq!(jpeg_size(&jpeg), (32, 24));
    assert!(report.contains("jpeg-to-jpeg"), "{report}");
    // With nothing resized there is still nothing to convert.
    let output_path = temp_path("same.jpg");
    let same = run(&["convert", &input, &output_path]);
    assert_eq!(code(&same), 4, "{}", stderr(&same));
}

#[test]
fn sixteen_bit_samples_stay_sixteen_bit() {
    let input = fixture("png/basn0g16.png");
    let (png, _) = convert(&input, "deep.png", &["--width", "8"], 2);
    assert_eq!(png_size(&png), (8, 8));
    assert_eq!(png[24], 16, "bit depth");
}

#[test]
fn the_same_size_writes_the_same_bytes() {
    let input = fixture("png/basn6a08.png");
    let (plain, _) = convert(&input, "plain.bmp", &[], 0);
    let (same, report) = convert(&input, "same.bmp", &["--width", "32"], 0);
    assert_eq!(plain, same);
    assert!(!report.contains("resized"), "{report}");
}

#[test]
fn icon_sizes_are_the_ones_named() {
    let input = fixture("png/basn6a08.png");
    let (ico, _) = convert(&input, "named.ico", &["--sizes", "48,16,24"], 0);
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    let sides: Vec<u8> = (0..usize::from(count))
        .map(|index| ico[6 + 16 * index])
        .collect();
    assert_eq!(sides, [16, 24, 48]);
    // --sizes means nothing to another format.
    let (_, report) = convert(&input, "sizes.png", &["--sizes", "16", "--width", "16"], 2);
    assert!(
        report.contains("--sizes has no effect on png -> png"),
        "{report}"
    );
}

#[cfg(any(feature = "pdf", not(feature = "trimmed")))]
#[test]
fn a_pdf_page_follows_the_resized_image() {
    let input = fixture("png/basn6a08.png");
    let (plain, _) = convert(&input, "plain.pdf", &[], 0);
    let (half, _) = convert(&input, "half.pdf", &["--scale", "0.5"], 2);
    let media_box = |pdf: &[u8]| {
        let text = String::from_utf8_lossy(pdf).into_owned();
        let at = text.find("/MediaBox").expect("a media box");
        text[at..at + 40].to_string()
    };
    assert_ne!(media_box(&plain), media_box(&half));
    assert!(media_box(&half).contains("16"), "{}", media_box(&half));
}

#[cfg(any(feature = "pdf", not(feature = "trimmed")))]
#[test]
fn a_picture_read_from_a_pdf_is_resized() {
    let input = fixture("pdf/gs-120x80.pdf");
    let (png, report) = convert(&input, "page.png", &["--width", "60"], 2);
    assert_eq!(png_size(&png), (60, 40));
    assert!(report.contains("resized from 120x80 to 60x40"), "{report}");
    let (jpeg, _) = convert(&input, "page.jpg", &["--width", "30"], 2);
    assert_eq!(jpeg_size(&jpeg), (30, 20));
}

#[test]
fn a_path_through_another_format_resizes_once() {
    let input = fixture("png/basn6a08.png");
    let (jpeg, report) = convert(&input, "via.jpg", &["--scale", "0.5", "--via", "bmp"], 2);
    assert!(
        report.contains("png-to-bmp") && report.contains("bmp-to-jpeg"),
        "{report}"
    );
    assert_eq!(jpeg_size(&jpeg), (16, 16));
    assert_eq!(report.matches("resized from").count(), 1, "{report}");
}

#[test]
fn bad_values_and_combinations_are_refused() {
    let input = fixture("png/basn6a08.png");
    let refused: [&[&str]; 9] = [
        &["--width", "0"],
        &["--height", "-3"],
        &["--width", "2000000"],
        &["--scale", "0"],
        &["--scale", "nan"],
        &["--fit", "stretch", "--width", "3"],
        &["--sizes", "0,16"],
        &["--scale", "0.5", "--width", "10"],
        &["--fit", "cover"],
    ];
    for flags in refused {
        let output_path = temp_path("refused.png");
        let mut args = vec!["convert", input.as_str(), output_path.as_str()];
        args.extend_from_slice(flags);
        let output = run(&args);
        assert_eq!(code(&output), 4, "{flags:?}: {}", stderr(&output));
        assert!(
            fs::metadata(&output_path).is_err(),
            "{flags:?} wrote a file"
        );
    }
    // Past the limit only once the source's size is known: an error, no file.
    let output_path = temp_path("huge.png");
    let huge = run(&["convert", &input, &output_path, "--scale", "100000"]);
    assert_eq!(code(&huge), 1);
    assert!(
        stderr(&huge).contains("past the 1048576-pixel limit"),
        "{}",
        stderr(&huge)
    );
    assert!(fs::metadata(&output_path).is_err());
}

#[cfg(any(feature = "data", not(feature = "trimmed")))]
#[test]
fn a_resize_given_to_what_is_not_an_image_is_warned_of() {
    let input = fixture("csv/simple.csv");
    let output = run(&["convert", &input, "--to", "json", "--width", "10"]);
    assert_eq!(code(&output), 0);
    assert!(
        stderr(&output).contains("--width has no effect on csv -> json"),
        "{}",
        stderr(&output)
    );
    let strict = run(&[
        "convert", &input, "--to", "json", "--scale", "2", "--strict",
    ]);
    assert_eq!(code(&strict), 4);
}

#[cfg(any(all(feature = "documents", feature = "pdf"), not(feature = "trimmed")))]
#[test]
fn check_and_formats_list_the_options() {
    let check = run(&["check", "png", "jpeg"]);
    let text = String::from_utf8_lossy(&check.stdout).into_owned();
    assert!(
        text.contains("--width, --height, --fit (default contain), --scale"),
        "{text}"
    );
    let formats = run(&["formats"]);
    let text = String::from_utf8_lossy(&formats.stdout).into_owned();
    let ico = text.lines().find(|line| line.starts_with("ico ")).unwrap();
    assert!(ico.contains("--sizes"), "{ico}");
    let markdown = text
        .lines()
        .find(|line| line.starts_with("markdown "))
        .unwrap();
    assert!(!markdown.contains("--width"), "{markdown}");
    let document_pdf = run(&["check", "markdown", "pdf"]);
    let text = String::from_utf8_lossy(&document_pdf.stdout).into_owned();
    assert!(!text.contains("--width"), "{text}");
}
