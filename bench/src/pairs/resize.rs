//! Resizing against the `image` crate (`imageops::resize` with Lanczos3,
//! and Triangle as context) and ImageMagick (spawned by the run script).
//! The crate's pipeline is the one a Rust program writes: decode the
//! whole picture, resize it, encode the result.

use std::fs::File;
use std::io::BufWriter;

use image::imageops::FilterType;

pub fn run(mode: &str, args: &[String]) -> Result<(), String> {
    match (mode, args) {
        ("gen-photo", [width, height, path]) => generate(width, height, path),
        ("crates", [filter, input, output, width, height]) => {
            crates_resize(filter, input, output, width, height)
        }
        ("size", [input]) => size(input),
        ("psnr", [reference, candidate]) => psnr(reference, candidate),
        _ => Err(
            "resize modes: gen-photo <width> <height> <png>, crates lanczos3|triangle <in> <out> <width> <height>, size <file>, psnr <reference> <candidate>"
                .to_string(),
        ),
    }
}

/// A photograph's kinds of detail without a photograph: smooth light
/// across the frame, discs with hard edges, fine stripes whose frequency
/// rises across the frame up to a pixel's width (what aliases when a
/// downscale filters badly), and a little sensor noise. Written as an RGB
/// PNG by the png crate.
fn generate(width: &str, height: &str, path: &str) -> Result<(), String> {
    let width: u32 = width.parse().map_err(|_| "bad width".to_string())?;
    let height: u32 = height.parse().map_err(|_| "bad height".to_string())?;
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 3);
    let mut seed: u32 = 0x2545_f491;
    let (fw, fh) = (f64::from(width), f64::from(height));
    for y in 0..height {
        for x in 0..width {
            let (u, v) = (f64::from(x) / fw, f64::from(y) / fh);
            let light = 0.25 + 0.5 * u * (1.0 - 0.4 * v);
            // A chirp: the stripes' period falls from 64 pixels to 2.
            let period = 64.0 * (1.0 - u) + 2.0 * u;
            let stripes = (std::f64::consts::TAU * f64::from(y) / period).sin();
            let band = if ((v * 8.0).floor() as u32).is_multiple_of(2) {
                0.12
            } else {
                0.03
            };
            let mut channels = [light, light * 0.9 + 0.05, light * 0.7 + 0.1];
            for (index, value) in channels.iter_mut().enumerate() {
                *value += band * stripes * (1.0 - 0.2 * index as f64);
            }
            for (cx, cy, radius, color) in [
                (0.3, 0.4, 0.15, [0.9, 0.2, 0.15]),
                (0.7, 0.6, 0.2, [0.1, 0.3, 0.8]),
                (0.5, 0.15, 0.08, [0.95, 0.9, 0.3]),
            ] {
                let distance = ((u - cx) * fw).hypot((v - cy) * fh) / fh;
                if distance < radius {
                    channels = color;
                }
            }
            for value in channels {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = f64::from((seed >> 24) as i32 % 7 - 3) / 255.0;
                pixels.push(((value + noise) * 255.0).round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    let file = File::create(path).map_err(|error| error.to_string())?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
    writer
        .write_image_data(&pixels)
        .map_err(|error| error.to_string())
}

/// Decodes `input`, resizes it to exactly `width` by `height` with the
/// image crate's filter, and saves it in the format the output's
/// extension names (the crate's own PNG and PNM encoders).
fn crates_resize(
    filter: &str,
    input: &str,
    output: &str,
    width: &str,
    height: &str,
) -> Result<(), String> {
    let filter = match filter {
        "lanczos3" => FilterType::Lanczos3,
        "triangle" => FilterType::Triangle,
        _ => return Err("filter: lanczos3 or triangle".to_string()),
    };
    let width: u32 = width.parse().map_err(|_| "bad width".to_string())?;
    let height: u32 = height.parse().map_err(|_| "bad height".to_string())?;
    let decoded = image::open(input)
        .map_err(|error| error.to_string())?
        .into_rgb8();
    let resized = image::imageops::resize(&decoded, width, height, filter);
    if !output.ends_with(".png") {
        return resized.save(output).map_err(|error| error.to_string());
    }
    // The deflate level every image pair holds the crates to (png-bmp,
    // jpeg-png): the image crate's own default is its fastest, which
    // writes a larger file and would make this a race of compressors.
    let file = File::create(output).map_err(|error| error.to_string())?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Default);
    let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
    writer
        .write_image_data(resized.as_raw())
        .map_err(|error| error.to_string())
}

fn decode(path: &str) -> Result<image::RgbImage, String> {
    Ok(image::open(path)
        .map_err(|error| error.to_string())?
        .into_rgb8())
}

fn size(input: &str) -> Result<(), String> {
    let decoded = decode(input)?;
    println!("{} {}", decoded.width(), decoded.height());
    Ok(())
}

/// PSNR of a candidate against a reference of the same size, in dB.
fn psnr(reference: &str, candidate: &str) -> Result<(), String> {
    let reference = decode(reference)?;
    let candidate = decode(candidate)?;
    if reference.dimensions() != candidate.dimensions() {
        return Err(format!(
            "sizes differ: {:?} and {:?}",
            reference.dimensions(),
            candidate.dimensions()
        ));
    }
    let squares: f64 = reference
        .as_raw()
        .iter()
        .zip(candidate.as_raw())
        .map(|(left, right)| {
            let difference = f64::from(*left) - f64::from(*right);
            difference * difference
        })
        .sum();
    let mean = squares / reference.as_raw().len() as f64;
    if mean == 0.0 {
        println!("inf");
    } else {
        println!("{:.2}", 10.0 * (255.0 * 255.0 / mean).log10());
    }
    Ok(())
}
