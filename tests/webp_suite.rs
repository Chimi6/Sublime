//! The WebP reader against files Pillow's libwebp wrote: every image
//! decodes to the pixels libwebp decodes (`.pix` beside it), and every
//! corrupt file is refused.
#![cfg(any(feature = "images", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::image::{ColorType, Image};
use sublime::io::webp::read_webp;

fn fixture_dir(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/webp")
        .join(sub)
}

fn fixtures(sub: &str) -> Vec<(String, Vec<u8>)> {
    let mut paths: Vec<PathBuf> = fs::read_dir(fixture_dir(sub))
        .expect("fixture dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "webp"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no webp fixtures in {sub:?}");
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

fn expected(name: &str) -> Image {
    let bytes = fs::read(fixture_dir("").join(format!("{name}.pix"))).expect("pix beside the webp");
    let newline = bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .expect("header line");
    let header = String::from_utf8_lossy(&bytes[..newline]).to_string();
    let fields: Vec<&str> = header.split(' ').collect();
    let color = match fields[3] {
        "rgb" => ColorType::Rgb,
        _ => ColorType::Rgba,
    };
    Image {
        width: fields[1].parse().unwrap(),
        height: fields[2].parse().unwrap(),
        color,
        pixels: bytes[newline + 1..].to_vec(),
    }
}

fn check(filter: impl Fn(&str) -> bool) -> usize {
    let mut checked = 0;
    for (name, webp) in fixtures("") {
        if !filter(&name) {
            continue;
        }
        let (image, _) = read_webp(&webp).unwrap_or_else(|error| panic!("{name}: {error}"));
        let want = expected(&name);
        assert_eq!(
            (image.width, image.height, image.color),
            (want.width, want.height, want.color),
            "{name}"
        );
        if image.pixels != want.pixels {
            let mut count = 0usize;
            let mut worst = 0u8;
            let mut first = None;
            for (index, (a, b)) in image.pixels.iter().zip(&want.pixels).enumerate() {
                let difference = a.abs_diff(*b);
                if difference > 0 {
                    count += 1;
                    first.get_or_insert(index);
                }
                worst = worst.max(difference);
            }
            panic!(
                "{name}: {count} of {} bytes differ, worst by {worst}, first at byte {first:?}",
                want.pixels.len()
            );
        }
        checked += 1;
    }
    checked
}

#[test]
fn every_lossless_image_decodes_to_the_pixels_libwebp_decodes() {
    let checked = check(|name| name.contains("lossless"));
    assert!(checked > 100, "only {checked} lossless images checked");
}

#[test]
fn every_corrupt_file_is_refused() {
    for (name, webp) in fixtures("invalid") {
        assert!(read_webp(&webp).is_err(), "{name} was accepted");
    }
}

#[test]
fn every_lossy_image_decodes_to_the_pixels_libwebp_decodes() {
    let checked = check(|name| name.contains("lossy"));
    assert!(checked > 90, "only {checked} lossy images checked");
}

#[test]
#[ignore]
fn list_lossy_mismatches() {
    for (name, webp) in fixtures("") {
        if !name.contains("lossy") {
            continue;
        }
        let want = expected(&name);
        match read_webp(&webp) {
            Err(error) => eprintln!("ERR  {name}: {error}"),
            Ok((image, _)) => {
                let count = image
                    .pixels
                    .iter()
                    .zip(&want.pixels)
                    .filter(|(a, b)| a != b)
                    .count();
                let first = image
                    .pixels
                    .iter()
                    .zip(&want.pixels)
                    .position(|(a, b)| a != b);
                let channels = want.color.channels();
                let where_ = first.map(|i| {
                    (
                        i / channels % want.width as usize,
                        i / channels / want.width as usize,
                    )
                });
                eprintln!(
                    "{} {name}: {count} differ, first (x, y) {where_:?}",
                    if count == 0 { "ok  " } else { "BAD " }
                );
            }
        }
    }
}

#[test]
fn every_image_survives_our_lossless_writer_and_reader() {
    use sublime::io::webp::{Effort, write_webp_with};
    let mut checked = 0;
    for (name, webp) in fixtures("") {
        let (image, _) = read_webp(&webp).unwrap_or_else(|error| panic!("{name}: {error}"));
        for effort in [Effort::Fast, Effort::Balanced, Effort::Max] {
            let name = format!("{name} at {effort:?}");
            let mut encoded = Vec::new();
            write_webp_with(&image, &mut encoded, effort)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            let (back, _) =
                read_webp(&encoded).unwrap_or_else(|error| panic!("{name} (ours): {error}"));
            assert_eq!(
                (back.width, back.height),
                (image.width, image.height),
                "{name}"
            );
            let want: Vec<u8> = if back.color == image.color {
                image.pixels.clone()
            } else {
                // Our writer marks alpha only when a pixel is not opaque.
                image
                    .pixels
                    .chunks_exact(4)
                    .flat_map(|p| [p[0], p[1], p[2]])
                    .collect()
            };
            if back.pixels != want {
                let count = back
                    .pixels
                    .iter()
                    .zip(&want)
                    .filter(|(a, b)| a != b)
                    .count();
                let first = back
                    .pixels
                    .iter()
                    .zip(&want)
                    .position(|(a, b)| a != b)
                    .unwrap_or(0);
                let channels = back.color.channels();
                panic!(
                    "{name}: {count} of {} bytes changed through our writer, first at pixel ({}, {}): ours {:?} want {:?}",
                    want.len(),
                    first / channels % back.width as usize,
                    first / channels / back.width as usize,
                    &back.pixels
                        [first / channels * channels..first / channels * channels + channels],
                    &want[first / channels * channels..first / channels * channels + channels]
                );
            }
            checked += 1;
        }
    }
    assert!(checked > 600);
}

/// A picture with smooth parts, edges and texture, in any kind of pixels.
fn drawn(width: u32, height: u32, color: ColorType) -> Image {
    let mut pixels = Vec::new();
    let mut noise = 7u32;
    for y in 0..height {
        for x in 0..width {
            noise = noise.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let grain = (noise >> 24) as i32 % 9 - 4;
            let on_disc = (x as i32 - 40).pow(2) + (y as i32 - 30).pow(2) < 500;
            let shade = (x * 2 + y) as i32 % 230 + 12;
            let red = if on_disc { 200 } else { shade } + grain;
            let green = if on_disc { 60 } else { 240 - shade / 2 } + grain;
            let blue = if on_disc { 40 } else { 90 + y as i32 % 64 } + grain;
            let alpha = if (x / 9 + y / 7) % 4 == 0 {
                0
            } else {
                (x * 7 % 256) as u8
            };
            let rgb = [red, green, blue].map(|value| value.clamp(0, 255) as u8);
            match color {
                ColorType::Gray => pixels.push(rgb[0]),
                ColorType::GrayAlpha => pixels.extend_from_slice(&[rgb[0], alpha]),
                ColorType::Rgb => pixels.extend_from_slice(&rgb),
                ColorType::Rgba => {
                    pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], alpha]);
                }
            }
        }
    }
    Image {
        width,
        height,
        color,
        pixels,
    }
}

/// Red, green, blue and alpha of a pixel, whatever it is held as.
fn wide(pixel: &[u8]) -> [u8; 4] {
    match *pixel {
        [gray] => [gray, gray, gray, 255],
        [gray, alpha] => [gray, gray, gray, alpha],
        [red, green, blue] => [red, green, blue, 255],
        [red, green, blue, alpha] => [red, green, blue, alpha],
        _ => panic!("no such pixel"),
    }
}

fn write_lossy(image: &Image, quality: u8, effort: sublime::io::webp::Effort) -> Vec<u8> {
    use sublime::io::png::RowSink;
    let mut out = Vec::new();
    let mut rows = sublime::io::webp::WebpRows::new(&mut out)
        .with_effort(effort)
        .with_quality(Some(quality));
    rows.start(image.width, image.height, image.color)
        .expect("start");
    for y in 0..image.height {
        rows.row(image.row(y)).expect("row");
    }
    drop(rows);
    out
}

/// The mean squared error of what is seen, and that alpha is the same.
fn lossy_error(image: &Image, webp: &[u8], what: &str) -> f64 {
    let (back, _) = read_webp(webp).unwrap_or_else(|error| panic!("{what}: {error}"));
    assert_eq!(
        (back.width, back.height),
        (image.width, image.height),
        "{what}"
    );
    let mut error = 0.0;
    let before = image.pixels.chunks_exact(image.color.channels());
    let after = back.pixels.chunks_exact(back.color.channels());
    for (before, after) in before.zip(after) {
        let (before, after) = (wide(before), wide(after));
        assert_eq!(before[3], after[3], "{what}: alpha");
        if before[3] > 0 {
            for channel in 0..3 {
                error += f64::from(before[channel].abs_diff(after[channel])).powi(2);
            }
        }
    }
    error / f64::from(image.width * image.height * 3)
}

#[test]
fn lossy_pictures_of_every_kind_and_size_come_back_near() {
    use sublime::io::webp::Effort;
    let sizes = [
        (1, 1),
        (2, 3),
        (15, 17),
        (16, 16),
        (17, 1),
        (1, 33),
        (100, 75),
        (270, 180),
    ];
    let kinds = [
        ColorType::Gray,
        ColorType::GrayAlpha,
        ColorType::Rgb,
        ColorType::Rgba,
    ];
    for (width, height) in sizes {
        for color in kinds {
            let image = drawn(width, height, color);
            for effort in [Effort::Fast, Effort::Balanced, Effort::Max] {
                let mut last = f64::MAX;
                // cwebp has 193, 96, 88 and 71 on the picture of 100 by 75:
                // the disc's edge at half the colour.
                for (quality, most) in [(1, 900.0), (50, 200.0), (75, 150.0), (100, 100.0)] {
                    let what = format!("{width}x{height} {color:?} {effort:?} {quality}");
                    let webp = write_lossy(&image, quality, effort);
                    let error = lossy_error(&image, &webp, &what);
                    assert!(error < most, "{what}: a mean squared error of {error}");
                    if width >= 100 {
                        assert!(error < last, "{what}: {error} after {last}");
                    }
                    last = error;
                }
            }
        }
    }
}

#[test]
fn a_flat_lossy_picture_is_tiny_and_hidden_colour_costs_nothing() {
    use sublime::io::webp::Effort;
    let flat = Image {
        width: 640,
        height: 480,
        color: ColorType::Rgb,
        pixels: [30, 90, 200].repeat(640 * 480),
    };
    let webp = write_lossy(&flat, 75, Effort::Balanced);
    assert!(webp.len() < 700, "{} bytes", webp.len());
    assert!(lossy_error(&flat, &webp, "flat") < 4.0);
    // Noise under full transparency.
    let mut hidden = drawn(320, 240, ColorType::Rgba);
    for pixel in hidden.pixels.chunks_exact_mut(4) {
        pixel[3] = 0;
    }
    let webp = write_lossy(&hidden, 75, Effort::Balanced);
    assert!(webp.len() < 600, "{} bytes", webp.len());
}
