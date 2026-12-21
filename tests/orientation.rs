//! Exif orientation, through the binary and the probe: every PNG (eXIf
//! before the image data) and TIFF (Orientation tag) of
//! tests/fixtures/orientation (scripts/gen-orientation-fixtures.py) comes
//! out turned upright, in a conversion, a resize and a lossy re-encode,
//! as a browser shows it; a WebP's EXIF orientation and a PNG's eXIf after
//! the image data are not applied, as browsers do not apply them.
#![cfg(any(feature = "images", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use sublime::converter::ConvertOptions;
use sublime::converters::image::{ImageProbe, probe_image, reader_for};
use sublime::event::{Context, NullSink};
use sublime::image::ColorType;

/// The stored picture: 48 by 32, six 16-pixel blocks.
const WIDTH: usize = 48;
const HEIGHT: usize = 32;
const BLOCK: usize = 16;
const COLORS: [[[u8; 3]; 3]; 2] = [
    [[255, 0, 0], [0, 255, 0], [0, 0, 255]],
    [[255, 255, 0], [0, 255, 255], [255, 0, 255]],
];

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/orientation")
        .join(name)
}

/// The stored pixel shown at (x, y) under an orientation, as Exif
/// defines the eight (and as `io::orient` turns them).
fn stored_at(orientation: u16, x: usize, y: usize) -> [u8; 3] {
    let (w, h) = (WIDTH, HEIGHT);
    let (sx, sy) = match orientation {
        2 => (w - 1 - x, y),
        3 => (w - 1 - x, h - 1 - y),
        4 => (x, h - 1 - y),
        5 => (y, x),
        6 => (y, h - 1 - x),
        7 => (w - 1 - y, h - 1 - x),
        8 => (w - 1 - y, x),
        _ => (x, y),
    };
    COLORS[sy / BLOCK][sx / BLOCK]
}

/// A binary PPM's size and samples.
fn read_ppm(bytes: &[u8]) -> (usize, usize, Vec<u8>) {
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 {
        while bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while !bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        fields.push(String::from_utf8_lossy(&bytes[start..at]).into_owned());
    }
    let width = fields[1].parse().expect("width");
    let height = fields[2].parse().expect("height");
    (width, height, bytes[at + 1..].to_vec())
}

/// Converts a fixture through the binary to PPM, with `flags`, by way of
/// `through` (another format) when given, and returns the picture.
fn convert(name: &str, through: Option<&str>, flags: &[&str]) -> (usize, usize, Vec<u8>) {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let scratch =
        std::env::temp_dir().join(format!("sublime-orientation-{}-{call}", std::process::id()));
    fs::create_dir_all(&scratch).expect("scratch");
    let mut input = fixture(name);
    if let Some(extension) = through {
        let middle = scratch.join(format!("{name}.{extension}"));
        run(&input, &middle, flags);
        input = middle;
    }
    let output = scratch.join(format!("{name}.ppm"));
    let flags = if through.is_some() { &[][..] } else { flags };
    run(&input, &output, flags);
    let bytes = fs::read(&output).expect("output");
    let _ = fs::remove_dir_all(&scratch);
    read_ppm(&bytes)
}

fn run(input: &PathBuf, output: &PathBuf, flags: &[&str]) {
    let result = Command::new(env!("CARGO_BIN_EXE_sublime"))
        .arg("convert")
        .arg(input)
        .arg(output)
        .args(flags)
        .env_remove("SUBLIME_LOG")
        .env("NO_COLOR", "1")
        .output()
        .expect("binary runs");
    assert!(
        matches!(result.status.code(), Some(0 | 2)),
        "{input:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

/// Checks each block's centre of a picture shown under `orientation`,
/// scaled by `scale`, to within `tolerance` of each sample.
fn assert_blocks(
    picture: &(usize, usize, Vec<u8>),
    orientation: u16,
    scale: f64,
    tolerance: u8,
    what: &str,
) {
    let (width, height, pixels) = picture;
    let transposed = orientation >= 5;
    let (shown_width, shown_height) = if transposed {
        (HEIGHT, WIDTH)
    } else {
        (WIDTH, HEIGHT)
    };
    let expected_width = (shown_width as f64 * scale).round() as usize;
    let expected_height = (shown_height as f64 * scale).round() as usize;
    assert_eq!(
        (*width, *height),
        (expected_width, expected_height),
        "{what}"
    );
    for block_y in 0..shown_height / BLOCK {
        for block_x in 0..shown_width / BLOCK {
            let (x, y) = (block_x * BLOCK + BLOCK / 2, block_y * BLOCK + BLOCK / 2);
            let expected = stored_at(orientation, x, y);
            let (px, py) = ((x as f64 * scale) as usize, (y as f64 * scale) as usize);
            let at = (py * width + px) * 3;
            let got = &pixels[at..at + 3];
            let close = got
                .iter()
                .zip(expected)
                .all(|(got, want)| got.abs_diff(want) <= tolerance);
            assert!(
                close,
                "{what}: block ({block_x}, {block_y}) is {got:?}, not {expected:?}"
            );
        }
    }
}

#[test]
fn png_and_tiff_come_out_upright_in_every_orientation() {
    for orientation in 1..=8u16 {
        for extension in ["png", "tif"] {
            let name = format!("orientation-{orientation}.{extension}");
            let picture = convert(&name, None, &[]);
            assert_blocks(&picture, orientation, 1.0, 0, &name);
            // Every pixel, not only the blocks' centres.
            let (width, _, pixels) = &picture;
            for (index, pixel) in pixels.chunks_exact(3).enumerate() {
                let expected = stored_at(orientation, index % width, index / width);
                assert_eq!(pixel, expected, "{name}: pixel {index}");
            }
        }
    }
}

#[test]
fn a_resize_measures_the_upright_image() {
    for orientation in 1..=8u16 {
        let name = format!("orientation-{orientation}.png");
        // Half the displayed width: the height follows the displayed shape.
        let transposed = orientation >= 5;
        let half_width = if transposed { "16" } else { "24" };
        let picture = convert(&name, None, &["--width", half_width]);
        assert_blocks(&picture, orientation, 0.5, 8, &format!("{name} --width"));
        // A box of the browser preview's shape, filled: nothing is stretched.
        let (box_width, box_height) = if transposed {
            ("16", "24")
        } else {
            ("24", "16")
        };
        let filled = convert(
            &name,
            None,
            &[
                "--width", box_width, "--height", box_height, "--fit", "fill",
            ],
        );
        assert_blocks(&filled, orientation, 0.5, 8, &format!("{name} --fit fill"));
    }
}

#[test]
fn jpeg_and_webp_written_from_a_turned_png_are_upright() {
    for orientation in 1..=8u16 {
        let name = format!("orientation-{orientation}.png");
        let jpeg = convert(&name, Some("jpg"), &[]);
        assert_blocks(&jpeg, orientation, 1.0, 48, &format!("{name} as JPEG"));
        let webp = convert(&name, Some("webp"), &[]);
        assert_blocks(&webp, orientation, 1.0, 0, &format!("{name} as WebP"));
    }
}

#[test]
fn what_browsers_do_not_turn_is_not_turned() {
    for orientation in 1..=8u16 {
        let name = format!("orientation-{orientation}.webp");
        assert_blocks(&convert(&name, None, &[]), 1, 1.0, 0, &name);
    }
    let late = "orientation-6-after-idat.png";
    assert_blocks(&convert(late, None, &[]), 1, 1.0, 0, late);
}

fn probe(name: &str, format: &str) -> ImageProbe {
    let bytes = fs::read(fixture(name)).expect("fixture");
    let options = ConvertOptions::default();
    let mut sink = NullSink;
    let mut context = Context::new(&mut sink, &options);
    let reader = reader_for(format).expect("a reader");
    probe_image(reader, &bytes, &mut context).expect("probed")
}

#[test]
fn the_probe_gives_the_displayed_and_the_stored_size() {
    for orientation in 1..=8u16 {
        let transposed = orientation >= 5;
        let (width, height) = if transposed { (32, 48) } else { (48, 32) };
        for (extension, format) in [("png", "png"), ("tif", "tiff")] {
            let found = probe(&format!("orientation-{orientation}.{extension}"), format);
            assert_eq!(
                found,
                ImageProbe {
                    width,
                    height,
                    stored_width: 48,
                    stored_height: 32,
                    orientation: Some(orientation),
                    color: ColorType::Rgb,
                },
                "{extension} {orientation}"
            );
        }
        let webp = probe(&format!("orientation-{orientation}.webp"), "webp");
        assert_eq!((webp.width, webp.height), (48, 32));
        assert_eq!(webp.orientation, None);
    }
    let late = probe("orientation-6-after-idat.png", "png");
    assert_eq!((late.width, late.height, late.orientation), (48, 32, None));
}

#[test]
fn the_probe_names_a_jpeg_exif_turn() {
    let jpeg = fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/jpeg/edges-100x75-q75-420.jpg"),
    )
    .expect("fixture");
    let options = ConvertOptions::default();
    let mut sink = NullSink;
    let mut context = Context::new(&mut sink, &options);
    let reader = reader_for("jpeg").expect("a reader");
    let plain = probe_image(reader, &jpeg, &mut context).expect("probed");
    assert_eq!(
        (plain.width, plain.height, plain.orientation),
        (100, 75, None)
    );
    // An Exif segment saying 6 put after the SOI.
    let mut tiff = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06".to_vec();
    tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let mut turned = jpeg[..2].to_vec();
    turned.extend_from_slice(&[0xFF, 0xE1]);
    turned.extend_from_slice(&((tiff.len() + 8) as u16).to_be_bytes());
    turned.extend_from_slice(b"Exif\0\0");
    turned.extend_from_slice(&tiff);
    turned.extend_from_slice(&jpeg[2..]);
    let found = probe_image(reader, &turned, &mut context).expect("probed");
    assert_eq!(
        (
            found.width,
            found.height,
            found.stored_width,
            found.stored_height
        ),
        (75, 100, 100, 75)
    );
    assert_eq!(found.orientation, Some(6));
}

#[cfg(any(feature = "heic", not(feature = "trimmed")))]
#[test]
fn the_probe_names_heif_turns_as_exif_would() {
    let heic = |name: &str| {
        let bytes = fs::read(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/heic")
                .join(format!("{name}.heic")),
        )
        .expect("fixture");
        let options = ConvertOptions::default();
        let mut sink = NullSink;
        let mut context = Context::new(&mut sink, &options);
        let reader = reader_for("heic").expect("a reader");
        probe_image(reader, &bytes, &mut context).expect("probed")
    };
    let still = heic("turn0");
    let turned = heic("turn1");
    // A quarter turn anticlockwise (irot 1) is Exif's 8.
    assert_eq!(turned.orientation, Some(8));
    assert_eq!((turned.width, turned.height), (still.height, still.width));
    assert_eq!(
        (turned.stored_width, turned.stored_height),
        (still.width, still.height)
    );
    // imir axis 0 flips top to bottom (4), axis 1 left to right (2).
    assert_eq!(heic("mirror0").orientation, Some(4));
    assert_eq!(heic("mirror1").orientation, Some(2));
    assert_eq!(heic("x265-tiny").orientation, None);
}

#[cfg(any(feature = "pdf", not(feature = "trimmed")))]
#[test]
fn a_turned_jpeg_goes_onto_a_pdf_page_upright() {
    // Not copied as it is (a PDF viewer would show it as stored): decoded,
    // turned, and drawn, so the page is the displayed shape.
    let jpeg = fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/jpeg/edges-100x75-q75-420.jpg"),
    )
    .expect("fixture");
    let mut tiff = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06".to_vec();
    tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let mut turned = jpeg[..2].to_vec();
    turned.extend_from_slice(&[0xFF, 0xE1]);
    turned.extend_from_slice(&((tiff.len() + 8) as u16).to_be_bytes());
    turned.extend_from_slice(b"Exif\0\0");
    turned.extend_from_slice(&tiff);
    turned.extend_from_slice(&jpeg[2..]);
    let scratch =
        std::env::temp_dir().join(format!("sublime-orientation-pdf-{}", std::process::id()));
    fs::create_dir_all(&scratch).expect("scratch");
    let input = scratch.join("turned.jpg");
    fs::write(&input, &turned).expect("write");
    let pdf = scratch.join("turned.pdf");
    run(&input, &pdf, &[]);
    let back = scratch.join("back.ppm");
    run(&pdf, &back, &[]);
    let (width, height, _) = read_ppm(&fs::read(&back).expect("back"));
    let _ = fs::remove_dir_all(&scratch);
    assert_eq!((width, height), (75, 100));
}
