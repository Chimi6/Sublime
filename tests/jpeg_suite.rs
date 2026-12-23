//! The JPEG reader against files Pillow (libjpeg-turbo) wrote in every
//! baseline shape we read: every image decodes to the pixels Pillow
//! decodes (`.pix` beside it), and every corrupt image is refused.
#![cfg(any(feature = "images", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::image::{ColorType, Image};
use sublime::io::jpeg::{read_jpeg, write_jpeg};

fn fixture_dir(sub: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/jpeg")
        .join(sub)
}

fn fixtures(sub: &str) -> Vec<(String, Vec<u8>)> {
    let mut paths: Vec<PathBuf> = fs::read_dir(fixture_dir(sub))
        .expect("fixture dir")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jpg"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no jpeg fixtures in {sub:?}");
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
    let bytes = fs::read(fixture_dir("").join(format!("{name}.pix"))).expect("pix beside the jpg");
    let newline = bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .expect("header line");
    let header = String::from_utf8_lossy(&bytes[..newline]).to_string();
    let fields: Vec<&str> = header.split(' ').collect();
    let color = match fields[3] {
        "g" => ColorType::Gray,
        _ => ColorType::Rgb,
    };
    Image {
        width: fields[1].parse().unwrap(),
        height: fields[2].parse().unwrap(),
        color,
        pixels: bytes[newline + 1..].to_vec(),
    }
}

#[test]
fn every_image_decodes_to_the_pixels_pillow_decodes() {
    let mut checked = 0;
    for (name, jpg) in fixtures("") {
        let (image, _) = read_jpeg(&jpg).unwrap_or_else(|error| panic!("{name}: {error}"));
        let want = expected(&name);
        assert_eq!(
            (image.width, image.height, image.color),
            (want.width, want.height, want.color),
            "{name}"
        );
        if image.pixels != want.pixels {
            let (mut worst, mut count) = (0u8, 0usize);
            let mut first = None;
            for (index, (a, b)) in image.pixels.iter().zip(&want.pixels).enumerate() {
                let diff = a.abs_diff(*b);
                if diff > 0 {
                    count += 1;
                    if first.is_none() {
                        first = Some(index);
                    }
                }
                worst = worst.max(diff);
            }
            panic!(
                "{name}: {count} of {} bytes differ, worst by {worst}, first at byte {:?}",
                want.pixels.len(),
                first
            );
        }
        checked += 1;
    }
    assert!(checked > 100, "only {checked} images checked");
}

#[test]
fn every_corrupt_image_is_refused() {
    for (name, jpg) in fixtures("invalid") {
        assert!(read_jpeg(&jpg).is_err(), "{name} was accepted");
    }
}

/// Peak signal-to-noise ratio of `candidate` against `original`, in dB.
fn psnr(original: &[u8], candidate: &[u8]) -> f64 {
    let squares: f64 = original
        .iter()
        .zip(candidate)
        .map(|(a, b)| {
            let diff = f64::from(*a) - f64::from(*b);
            diff * diff
        })
        .sum();
    let mean = squares / original.len() as f64;
    if mean == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (255.0 * 255.0 / mean).log10()
}

#[test]
fn our_writer_round_trips_through_our_reader_at_every_quality() {
    // A smooth source (the decoded gradient) gets closer to itself as
    // quality rises; a noisy one is bounded by chroma subsampling below
    // 90 and must still clear a floor.
    let smooth = expected("gradient-200x130-q75-420");
    // Two runs of qualities, one per subsampling (4:2:0 below 90, 4:4:4
    // from 90): the ratio rises within each.
    for qualities in [[10u8, 50, 85], [90, 95, 100]] {
        let mut last = 0.0;
        for quality in qualities {
            let mut encoded = Vec::new();
            write_jpeg(&smooth, &mut encoded, quality).unwrap();
            let (back, _) =
                read_jpeg(&encoded).unwrap_or_else(|error| panic!("q{quality}: {error}"));
            assert_eq!(
                (back.width, back.height, back.color),
                (smooth.width, smooth.height, smooth.color)
            );
            let ratio = psnr(&smooth.pixels, &back.pixels);
            assert!(
                ratio > last,
                "q{quality}: {ratio:.1} dB is not above the quality below's {last:.1}"
            );
            last = ratio;
        }
        assert!(
            last > 45.0,
            "q{} only reached {last:.1} dB on a smooth image",
            qualities[2]
        );
    }
    let noisy = expected("photo-200x130-q100-444");
    for quality in [50u8, 85, 100] {
        let mut encoded = Vec::new();
        write_jpeg(&noisy, &mut encoded, quality).unwrap();
        let (back, _) = read_jpeg(&encoded).unwrap();
        let ratio = psnr(&noisy.pixels, &back.pixels);
        assert!(ratio > 28.0, "q{quality}: {ratio:.1} dB on a noisy image");
    }
}

#[test]
fn gray_and_alpha_images_write_as_gray_and_flattened_rgb() {
    let gray = expected("photo-64x64-gray-q75");
    let mut encoded = Vec::new();
    write_jpeg(&gray, &mut encoded, 85).unwrap();
    let (back, _) = read_jpeg(&encoded).unwrap();
    assert_eq!(back.color, ColorType::Gray);
    assert!(psnr(&gray.pixels, &back.pixels) > 35.0);

    // Half-transparent red over white reads back as pink.
    let rgba = Image {
        width: 16,
        height: 16,
        color: ColorType::Rgba,
        pixels: [255u8, 0, 0, 128].repeat(256),
    };
    let mut encoded = Vec::new();
    write_jpeg(&rgba, &mut encoded, 95).unwrap();
    let (back, _) = read_jpeg(&encoded).unwrap();
    assert_eq!(back.color, ColorType::Rgb);
    let pixel = &back.pixels[..3];
    assert!(
        pixel[0] > 240 && (120..=136).contains(&pixel[1]) && (120..=136).contains(&pixel[2]),
        "{pixel:?}"
    );
}

/// A JPEG with an Exif segment saying `orientation` put after its SOI.
fn with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let mut tiff = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01".to_vec();
    tiff.extend_from_slice(&orientation.to_be_bytes());
    tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((tiff.len() + 8) as u16).to_be_bytes());
    out.extend_from_slice(b"Exif\0\0");
    out.extend_from_slice(&tiff);
    out.extend_from_slice(&jpeg[2..]);
    out
}

#[test]
fn exif_orientation_turns_the_image_upright() {
    let jpeg = fs::read(fixture_dir("").join("edges-100x75-q100-444.jpg")).expect("fixture");
    let (stored, _) = read_jpeg(&jpeg).expect("stored");
    let (w, h) = (stored.width as usize, stored.height as usize);
    let at = |image: &Image, x: usize, y: usize| {
        let i = (y * image.width as usize + x) * 3;
        image.pixels[i..i + 3].to_vec()
    };
    // 6: a quarter turn clockwise, the stored left column on top.
    let (turned, notes) = read_jpeg(&with_orientation(&jpeg, 6)).expect("turned");
    assert_eq!(notes.orientation, Some(6));
    assert_eq!((turned.width as usize, turned.height as usize), (h, w));
    for y in 0..w {
        for x in 0..h {
            assert_eq!(at(&turned, x, y), at(&stored, y, h - 1 - x), "({x}, {y})");
        }
    }
    // 3: half a turn.
    let (half, _) = read_jpeg(&with_orientation(&jpeg, 3)).expect("half");
    assert_eq!(at(&half, 0, 0), at(&stored, w - 1, h - 1));
}

#[test]
fn exif_is_carried_with_its_orientation_reset() {
    let jpeg = fs::read(fixture_dir("").join("edges-100x75-q100-444.jpg")).expect("fixture");
    let mut png = Vec::new();
    let mut rows = sublime::io::png::PngRows::new(&mut png);
    sublime::io::jpeg::read_jpeg_rows(&mut &with_orientation(&jpeg, 8)[..], &mut rows)
        .expect("read");
    let at = png
        .windows(4)
        .position(|window| window == b"eXIf")
        .expect("eXIf");
    let length = u32::from_be_bytes(png[at - 4..at].try_into().unwrap()) as usize;
    let exif = &png[at + 4..at + 4 + length];
    assert_eq!(sublime::io::orient::exif_orientation(exif), Some(1));
}

#[test]
fn ycbcr_rows_encode_as_they_come() {
    use sublime::io::png::RowSink;
    // A 37 by 21 gradient (odd sizes, partial blocks) with neutral chroma
    // on the left half and blue-ish on the right.
    let (width, height) = (37usize, 21usize);
    let mut jpeg = Vec::new();
    {
        let mut rows = sublime::io::jpeg::JpegRows::new(&mut jpeg, 95);
        assert!(rows.accept_ycbcr());
        rows.start(width as u32, height as u32, ColorType::Rgb)
            .expect("start");
        let chroma_width = width.div_ceil(2);
        let blue: Vec<u8> = (0..chroma_width)
            .map(|x| if x < chroma_width / 2 { 128 } else { 180 })
            .collect();
        let red = vec![128u8; chroma_width];
        for y in 0..height {
            let luma: Vec<u8> = (0..width).map(|x| (x * 3 + y * 2) as u8).collect();
            let chroma = (y % 2 == 0).then_some((&blue[..], &red[..]));
            rows.ycbcr_row(&luma, chroma).expect("row");
        }
    }
    let (image, _) = read_jpeg(&jpeg).expect("decodes");
    assert_eq!(
        (image.width as usize, image.height as usize),
        (width, height)
    );
    // Neutral chroma decodes gray at the luma; blue-ish chroma raises blue.
    for y in 0..height {
        let at = |x: usize| &image.pixels[(y * width + x) * 3..(y * width + x) * 3 + 3];
        let left = at(2);
        let expected = (2 * 3 + y * 2) as i32;
        assert!(
            left.iter().all(|&v| (i32::from(v) - expected).abs() <= 3),
            "row {y}: {left:?}"
        );
        let right = at(width - 2);
        assert!(
            i32::from(right[2]) > i32::from(right[0]) + 40,
            "row {y}: {right:?}"
        );
    }
}

/// A small deterministic generator (xorshift64*), so a failure repeats.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound.max(1) as u64) as usize
    }

    fn pick<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[self.below(choices.len())]
    }
}

/// A file cut where its segments begin: each piece is a marker and its
/// payload, with the entropy-coded data after a scan header a piece of
/// its own.
fn pieces(jpeg: &[u8]) -> Vec<Vec<u8>> {
    let mut found = vec![jpeg[..2].to_vec()];
    let mut at = 2;
    while at + 4 <= jpeg.len() {
        let length = usize::from(u16::from_be_bytes([jpeg[at + 2], jpeg[at + 3]]));
        let end = (at + 2 + length).min(jpeg.len());
        found.push(jpeg[at..end].to_vec());
        let was_scan = jpeg[at + 1] == 0xDA;
        at = end;
        if was_scan {
            while at + 1 < jpeg.len()
                && !(jpeg[at] == 0xFF && !matches!(jpeg[at + 1], 0 | 0xD0..=0xD7 | 0xFF))
            {
                at += 1;
            }
            found.push(jpeg[end..at].to_vec());
        }
    }
    found.push(jpeg[at.min(jpeg.len())..].to_vec());
    found
}

/// One change to one piece, by what the piece is: extreme tables, other
/// samplings and bands, noise in the coded data, restart markers.
fn damage(noise: &mut Noise, pieces: &mut Vec<Vec<u8>>) {
    let index = 1 + noise.below(pieces.len() - 1);
    let marker = match pieces[index].get(..2) {
        Some([0xFF, marker]) if pieces[index].len() > 4 => *marker,
        _ => 0,
    };
    let length = pieces[index].len();
    match noise.below(12) {
        0 => {
            pieces.remove(index);
            return;
        }
        1 => {
            let copy = pieces[index].clone();
            let to = 1 + noise.below(pieces.len() - 1);
            pieces.insert(to, copy);
            return;
        }
        2 if length > 0 => {
            let at = noise.below(length);
            pieces[index][at] = noise.next() as u8;
            return;
        }
        3 => {
            let to = noise.below(length + 1);
            pieces[index].truncate(to);
            return;
        }
        _ => {}
    }
    let piece = &mut pieces[index];
    match marker {
        // Quantisation: one table of sixteen-bit entries, or bytes.
        0xDB => {
            let id = noise.below(4) as u8;
            let extreme = noise.pick(&[0xFFFFu16, 0x8000, 0x7FFF, 255, 1, 0]);
            let mut table = vec![0xFF, 0xDB, 0, 131, 0x10 | id];
            for _ in 0..64 {
                let entry = if noise.below(8) == 0 {
                    noise.next() as u16
                } else {
                    extreme
                };
                table.extend(entry.to_be_bytes());
            }
            pieces.insert(index + 1, table);
        }
        // Huffman: another symbol, or every symbol the same.
        0xC4 if length > 21 => {
            if noise.below(4) == 0 {
                let symbol = noise.pick(&[0x0Bu8, 0x0F, 0xF0, 0xE0, 0x01, 0xF1, 0xFF, 0x1F]);
                piece[21..].fill(symbol);
            } else {
                let at = 4 + noise.below(length - 4);
                piece[at] = noise.pick(&[0, 1, 0x0B, 0x0F, 0x10, 0x11, 0xF0, 0xE0, 0xFF]);
            }
        }
        0xC0..=0xC2 if length > 11 => match noise.below(4) {
            0 => piece[1] = noise.pick(&[0xC0, 0xC1, 0xC2]),
            1 => {
                let side = 1 + noise.below(300) as u16;
                let at = noise.pick(&[5usize, 7]);
                piece[at..at + 2].copy_from_slice(&side.to_be_bytes());
            }
            _ => {
                let component = noise.below(usize::from(piece[9]));
                let sampling = noise.pick(&[0x11u8, 0x21, 0x12, 0x22, 0x41, 0x14, 0x44, 0x42]);
                if let Some(slot) = piece.get_mut(11 + component * 3) {
                    *slot = sampling;
                }
            }
        },
        // A scan header: the band, the bit position, the tables, or one
        // component of the three.
        0xDA if length > 9 => match noise.below(5) {
            0 => piece[length - 1] = noise.next() as u8,
            1 => piece[length - 1] = noise.pick(&[0x0D, 0x0A, 0x10, 0x1D, 0xD0, 0x21]),
            2 => {
                let start = noise.below(64) as u8;
                piece[length - 3] = start;
                piece[length - 2] = start + noise.below(64 - usize::from(start)) as u8;
            }
            3 => piece[6] = noise.pick(&[0x00, 0x11, 0x01, 0x10, 0x22, 0x33]),
            _ => {
                let component = piece[5];
                *piece = vec![0xFF, 0xDA, 0, 8, 1, component, 0x00, 0, 63, 0];
                piece[9] = noise.pick(&[0, 0, 0x10, 0x01]);
            }
        },
        0xDD if length > 5 => piece[4..6].copy_from_slice(&(noise.below(9) as u16).to_be_bytes()),
        0xE1 => {
            let at = noise.below(length);
            piece[at] = noise.pick(&[0, 0xFF, 0x7F, 0x80]);
        }
        // Coded data: runs of one bit or the other, noise, markers.
        _ if length > 0 => {
            let from = noise.below(length);
            let to = (from + 1 + noise.below(64)).min(length);
            match noise.below(5) {
                0 => piece[from..to].fill(0),
                1 => piece[from..to].fill(0xFE),
                2 => {
                    let marker = 0xD0 + noise.below(8) as u8;
                    piece.splice(from..from, [0xFF, marker]);
                }
                3 => pieces.insert(index, vec![0xFF, 0xDD, 0, 4, 0, 1 + noise.below(5) as u8]),
                _ => {
                    for byte in &mut piece[from..to] {
                        *byte = noise.next() as u8;
                    }
                }
            }
        }
        _ => {}
    }
}

/// Fixtures damaged a million ways: each is read or refused, and none
/// panics. Run it with overflow checks and optimised:
///
///     cargo test --test jpeg_suite --config profile.test.opt-level=2 \
///         -- --ignored --nocapture damaged
///
/// `JPEG_FUZZ_SEED` starts it elsewhere, `JPEG_FUZZ_ROUNDS` sets how long
/// it goes on, and `JPEG_FUZZ_KEEP` names a folder for one file of each
/// panic and the slowest.
#[test]
#[ignore = "a fuzzer: about a minute, optimised"]
fn damaged_files_are_read_or_refused_and_never_panic() {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    let number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(default)
    };
    let mut noise = Noise(number("JPEG_FUZZ_SEED", 1).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut seeds = Vec::new();
    for sub in ["", "../hostile", "../dpi"] {
        let small = fixtures(sub)
            .into_iter()
            .filter(|(_, jpeg)| jpeg.len() < 6000);
        for (_, jpeg) in small {
            let mut parts = pieces(&jpeg);
            // An Exif directory of one entry: orientation 6.
            let mut exif = vec![0xFF, 0xE1, 0, 34];
            exif.extend(b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
            parts.insert(1, exif);
            seeds.push(parts);
        }
    }
    let place = Arc::new(Mutex::new(String::new()));
    let noted = Arc::clone(&place);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        *noted.lock().unwrap() = format!("{panic}");
        if !panic
            .location()
            .is_some_and(|at| at.file().starts_with("src"))
        {
            eprintln!("{panic}");
        }
    }));
    let mut panics: BTreeMap<String, usize> = BTreeMap::new();
    let (mut read, mut slowest) = (0u64, std::time::Duration::ZERO);
    let rounds = number("JPEG_FUZZ_ROUNDS", 1_000_000);
    for _ in 0..rounds {
        let mut parts = seeds[noise.below(seeds.len())].clone();
        for _ in 0..1 + noise.below(6) {
            if parts.len() > 2 {
                damage(&mut noise, &mut parts);
            }
        }
        // Sides of at most 511, so that a file takes microseconds.
        for part in &mut parts {
            if part.len() > 9 && part[0] == 0xFF && matches!(part[1], 0xC0..=0xC2) {
                part[5] &= 1;
                part[7] &= 1;
            }
        }
        let jpeg = parts.concat();
        let started = std::time::Instant::now();
        match std::panic::catch_unwind(|| read_jpeg(&jpeg).is_ok()) {
            Ok(done) => read += u64::from(done),
            Err(_) => {
                let place = place.lock().unwrap().clone();
                let count = panics.entry(place).or_default();
                *count += 1;
                if let (1, Ok(folder)) = (*count, std::env::var("JPEG_FUZZ_KEEP")) {
                    let name = format!("{folder}/panic-{}.jpg", panics.len());
                    fs::write(name, &jpeg).unwrap();
                }
            }
        }
        if started.elapsed() > slowest {
            slowest = started.elapsed();
            if let Ok(folder) = std::env::var("JPEG_FUZZ_KEEP") {
                fs::write(format!("{folder}/slowest.jpg"), &jpeg).unwrap();
            }
        }
    }
    std::panic::set_hook(before);
    println!("{read} of {rounds} read, the slowest in {slowest:?}");
    assert!(panics.is_empty(), "{panics:#?}");
}
