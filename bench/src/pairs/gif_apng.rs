//! GIF and APNG decoded frame by frame, ours against the `image` crate
//! (the `gif` and `png` crates, composed): every frame as whole RGBA
//! pixels, one at a time, thrown away.

use std::fs::File;
use std::io::BufReader;
use std::time::Instant;

use image::AnimationDecoder;
use sublime::image::animation::FrameSource;
use sublime::io::gif::GifReader;
use sublime::io::png::ApngReader;

pub fn run(mode: &str, args: &[String]) -> Result<(), String> {
    match (mode, args) {
        ("frames-ours", [input]) => frames(input, true),
        ("frames-crates", [input]) => frames(input, false),
        _ => Err("gif-apng modes: frames-ours, frames-crates <file.gif|file.apng>".to_string()),
    }
}

/// Prints how many frames were decoded, the bytes of their pixels and the
/// milliseconds it took: the median of five runs from memory's cache.
fn frames(input: &str, is_ours: bool) -> Result<(), String> {
    let mut times = Vec::new();
    let mut counted = (0, 0);
    for _ in 0..5 {
        let started = Instant::now();
        counted = if is_ours { ours(input)? } else { crates(input)? };
        times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    times.sort_by(f64::total_cmp);
    println!("{} {} {:.2}", counted.0, counted.1, times[2]);
    Ok(())
}

fn ours(input: &str) -> Result<(usize, usize), String> {
    let file = File::open(input).map_err(|error| error.to_string())?;
    let mut source: Box<dyn FrameSource> = if input.ends_with(".gif") {
        Box::new(GifReader::new(file).map_err(|error| format!("{error:?}"))?)
    } else {
        Box::new(ApngReader::new(file).map_err(|error| format!("{error:?}"))?)
    };
    let mut counted = (0, 0);
    while let Some(frame) = source.next_frame().map_err(|error| format!("{error:?}"))? {
        counted.0 += 1;
        counted.1 += std::hint::black_box(frame.pixels).len();
    }
    Ok(counted)
}

fn crates(input: &str) -> Result<(usize, usize), String> {
    let file = BufReader::new(File::open(input).map_err(|error| error.to_string())?);
    let failed = |error: image::ImageError| error.to_string();
    let frames = if input.ends_with(".gif") {
        image::codecs::gif::GifDecoder::new(file).map_err(failed)?.into_frames()
    } else {
        image::codecs::png::PngDecoder::new(file).map_err(failed)?.apng().map_err(failed)?.into_frames()
    };
    let mut counted = (0, 0);
    for frame in frames {
        let frame = frame.map_err(failed)?;
        counted.0 += 1;
        counted.1 += std::hint::black_box(frame.buffer()).len();
    }
    Ok(counted)
}
