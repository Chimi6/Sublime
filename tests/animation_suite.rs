//! Animations read and written a frame at a time: every fixture against what
//! Pillow and ffmpeg compose of it (`scripts/gen-animation-fixtures.py`),
//! frames through each writer and back, whole conversions, and files made to
//! mislead.
#![cfg(any(feature = "images", not(feature = "trimmed")))]

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sublime::converter::{ConvertError, ConvertOptions, Input};
use sublime::converters::frames::{FrameOptions, frame_sink, open_frames};
use sublime::event::{CollectingSink, Context, Event};
use sublime::format::{Dither, Effort, find_by_id};
use sublime::image::animation::{Delay, Frame, FrameSink, FrameSource, Rect};
use sublime::image::size::{Fit, ResizeOptions};
use sublime::io::gif::GifReader;
use sublime::io::png::{ApngReader, read_png};
use sublime::io::zip::crc32::crc32;
use sublime::planner::{PlanOptions, execute};
use sublime::registry;

fn fixtures(extension: &str) -> Vec<PathBuf> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/animation");
    let mut files: Vec<PathBuf> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|found| found == extension))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    files
}

/// An animation held whole, for the tests.
#[derive(Debug, Clone, PartialEq)]
struct Held {
    width: u32,
    height: u32,
    plays: u32,
    frames: Vec<(Vec<u8>, f64)>,
}

fn hold(source: &mut dyn FrameSource) -> Held {
    let info = source.info();
    let mut held = Held {
        width: info.width,
        height: info.height,
        plays: info.plays,
        frames: Vec::new(),
    };
    while let Some(frame) = source
        .next_frame()
        .map_err(|error| format!("{error:?}"))
        .unwrap()
    {
        if let Some((last, _)) = held.frames.last() {
            only_changed_there(last, &frame, info.width);
        }
        let mut pixels = frame.pixels.to_vec();
        for pixel in pixels.chunks_exact_mut(4) {
            if pixel[3] == 0 {
                pixel.fill(0);
            }
        }
        held.frames.push((pixels, frame.delay.milliseconds()));
    }
    held.plays = source.info().plays;
    held
}

/// That a frame is the one before it outside what it says changed.
fn only_changed_there(last: &[u8], frame: &Frame<'_>, width: u32) {
    let Rect { x, y, .. } = frame.changed;
    let (right, bottom) = (x + frame.changed.width, y + frame.changed.height);
    let pairs = last.chunks_exact(4).zip(frame.pixels.chunks_exact(4));
    for (at, (before, after)) in pairs.enumerate() {
        let (column, row) = (at as u32 % width, at as u32 / width);
        let inside = (x..right).contains(&column) && (y..bottom).contains(&row);
        let same = before == after || (before[3] == 0 && after[3] == 0);
        assert!(
            inside || same,
            "{column},{row} changed outside {:?}",
            frame.changed
        );
    }
}

fn read(bytes: &[u8]) -> Held {
    let (_, mut source) = open_frames(bytes).unwrap();
    hold(&mut *source)
}

fn write(format: &str, held: &Held, options: &FrameOptions) -> (Vec<u8>, Vec<String>) {
    let mut file = Vec::new();
    let size = (held.width, held.height);
    let mut sink = frame_sink(format, &mut file, size, options).unwrap();
    for (pixels, delay) in &held.frames {
        sink.frame(&Frame {
            pixels,
            delay: Delay::new((delay * 1000.0).round() as u32, 1_000_000),
            changed: Rect::whole(held.width, held.height),
        })
        .unwrap();
    }
    let patch = sink.finish().unwrap();
    let losses = sink.losses();
    drop(sink);
    if let Some(patch) = patch {
        let start = patch.offset as usize;
        file[start..start + patch.bytes.len()].copy_from_slice(&patch.bytes);
    }
    (file, losses)
}

/// Converts `bytes` as the command line does; the output and the losses.
fn convert(
    from: &str,
    to: &str,
    bytes: &[u8],
    resize: ResizeOptions,
    streams: bool,
) -> Result<(Vec<u8>, Vec<String>), ConvertError> {
    let known = registry::all_formats();
    let (from, to) = (
        find_by_id(from, &known).unwrap(),
        find_by_id(to, &known).unwrap(),
    );
    let resizes = resize.resizes();
    let plan = registry::plan(from, to, &PlanOptions::default(), resizes).unwrap();
    let options = ConvertOptions {
        resize,
        ..Default::default()
    };
    let mut events = CollectingSink::new();
    let mut context = Context::new(&mut events, &options);
    let mut output = Vec::new();
    let mut stream = bytes;
    let mut file = Cursor::new(bytes);
    let input = if streams {
        Input::Stream(&mut stream)
    } else {
        Input::Rewindable(&mut file)
    };
    execute(&plan, input, &mut output, &mut context)?;
    let losses = events
        .into_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::LossDetected { description, .. } => Some(description),
            _ => None,
        })
        .collect();
    Ok((output, losses))
}

fn plain() -> ResizeOptions {
    ResizeOptions::default()
}

#[test]
fn fixtures_compose_as_pillow_and_ffmpeg_have_them() {
    for extension in ["gif", "apng", "webp"] {
        for path in fixtures(extension) {
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let expected = format!("{}.expected", path.display());
            let expected = std::fs::read_to_string(expected).unwrap();
            let mut lines = expected.lines();
            let held = read(&std::fs::read(&path).unwrap());
            let size = format!("{} {} {}", held.width, held.height, held.plays);
            assert_eq!(lines.next(), Some(size.as_str()), "{name}");
            let found: Vec<String> = held
                .frames
                .iter()
                .map(|(pixels, delay)| format!("{delay:.3} {:08x}", crc32(pixels)))
                .collect();
            assert_eq!(found, lines.collect::<Vec<_>>(), "{name}");
        }
    }
}

#[test]
fn skipping_counts_the_frames_and_their_time() {
    for extension in ["gif", "apng", "webp"] {
        for path in fixtures(extension) {
            let bytes = std::fs::read(&path).unwrap();
            let delays: Vec<f64> = read(&bytes).frames.iter().map(|frame| frame.1).collect();
            let (_, mut source) = open_frames(bytes).unwrap();
            let mut skipped = Vec::new();
            while let Ok(Some(delay)) = source.skip_frame() {
                skipped.push(delay.milliseconds());
            }
            assert_eq!(skipped, delays, "{}", path.display());
        }
    }
}

/// Every fixture into every format and back: the same frames, for GIF those
/// it can hold.
#[test]
fn fixtures_go_through_every_format_unchanged() {
    let mut exact = 0;
    for extension in ["gif", "apng", "webp"] {
        for path in fixtures(extension) {
            let bytes = std::fs::read(&path).unwrap();
            let held = read(&bytes);
            let is_binary = held.frames.iter().all(|(pixels, _)| {
                pixels
                    .chunks_exact(4)
                    .all(|pixel| matches!(pixel[3], 0 | 255))
            });
            for to in ["gif", "apng", "webp"] {
                if to == extension || (to == "gif" && !is_binary) {
                    continue;
                }
                for streams in [false, true] {
                    let (file, losses) = convert(extension, to, &bytes, plain(), streams).unwrap();
                    if losses.iter().any(|loss| loss.contains("more colours")) {
                        continue;
                    }
                    exact += 1;
                    let back = read(&file);
                    let what = format!("{} -> {to}", path.display());
                    assert_eq!(back.frames.len(), held.frames.len(), "{what}");
                    assert!(back.plays == held.plays || held.frames.len() == 1, "{what}");
                    for (index, (one, other)) in held.frames.iter().zip(&back.frames).enumerate() {
                        assert!(one.0 == other.0, "{what}: frame {index}");
                    }
                }
            }
        }
    }
    assert!(exact > 90, "{exact} conversions");
}

/// Animations of the kinds that call for each disposal: a sprite over
/// nothing, one over a picture, one that leaves holes, a cut, and stillness.
fn made(kind: u32) -> Held {
    let (width, height) = (61u32, 43u32);
    let mut frames = Vec::new();
    for step in 0..9u32 {
        let mut pixels = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let (left, top) = (5 + step * 5, 30 - step * 3);
                let on_sprite = x.wrapping_sub(left) < 12 && y.wrapping_sub(top) < 10;
                let in_hole = x.wrapping_sub(left + 4) < 3 && y.wrapping_sub(top + 3) < 3;
                let picture = [(x / 6 * 20) as u8, (y / 5 * 24) as u8, 80, 255];
                let sprite = [250, (step * 9) as u8, 20, 255];
                pixels.extend_from_slice(&match kind {
                    0 if on_sprite && !in_hole => sprite,
                    0 => [0; 4],
                    1 if on_sprite && !in_hole => sprite,
                    1 => picture,
                    2 if on_sprite => [0; 4],
                    2 => picture,
                    3 if step == 5 => [picture[1], picture[0], 9, 255],
                    3 => picture,
                    _ if step % 2 == 0 && x % 7 == step % 7 => sprite,
                    _ => [0, 0, step as u8 / 3 * 40, 255],
                });
            }
        }
        frames.push((pixels, 20.0 + f64::from(step) * 10.0));
    }
    Held {
        width,
        height,
        plays: 0,
        frames,
    }
}

#[test]
fn made_animations_come_back_from_every_writer_at_every_effort() {
    for kind in 0..5 {
        let held = made(kind);
        for format in ["gif", "apng", "webp"] {
            for effort in [Effort::Fast, Effort::Balanced, Effort::Max] {
                let options = FrameOptions {
                    effort,
                    ..FrameOptions::default()
                };
                let (file, losses) = write(format, &held, &options);
                assert_eq!(losses, Vec::<String>::new());
                assert!(read(&file) == held, "kind {kind} as {format}, {effort:?}");
            }
        }
    }
}

/// A frame of many colours that drifts, partly transparent when asked.
fn photographic(width: u32, height: u32, step: u32, has_alpha: bool) -> Vec<u8> {
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let red = ((x + step) * 255 / (width + 10)) as u8;
            let green = (y * 255 / height) as u8;
            let blue = ((x * y / 7 + step * 3) % 256) as u8;
            let alpha = if has_alpha { (x * 5 % 256) as u8 } else { 255 };
            pixels.extend_from_slice(&[red, green, blue, alpha]);
        }
    }
    pixels
}

#[test]
fn many_colours_are_exact_in_apng_and_webp_and_close_in_gif() {
    let (width, height) = (90, 70);
    for has_alpha in [false, true] {
        let held = Held {
            width,
            height,
            plays: 3,
            frames: (0..5)
                .map(|step| (photographic(width, height, step, has_alpha), 50.0))
                .collect(),
        };
        let options = FrameOptions {
            plays: 3,
            ..FrameOptions::default()
        };
        for format in ["apng", "webp"] {
            let back = read(&write(format, &held, &options).0);
            assert_eq!(back.plays, 3);
            for (one, other) in held.frames.iter().zip(&back.frames) {
                for (one, other) in one.0.chunks_exact(4).zip(other.0.chunks_exact(4)) {
                    assert!(one == other || (one[3] == 0 && other[3] == 0), "{format}");
                }
            }
        }
        for dither in Dither::ALL {
            let options = FrameOptions {
                dither,
                ..options.clone()
            };
            let (file, losses) = write("gif", &held, &options);
            assert_eq!(losses.len(), if has_alpha { 2 } else { 1 }, "{losses:?}");
            assert!(losses[0].contains("more colours"), "{losses:?}");
            let back = read(&file);
            for (one, other) in held.frames.iter().zip(&back.frames) {
                let mut error = 0.0;
                for (one, other) in one.0.chunks_exact(4).zip(other.0.chunks_exact(4)) {
                    assert_eq!(other[3], if one[3] >= 128 { 255 } else { 0 });
                    for channel in 0..3 {
                        if other[3] == 255 {
                            let apart = f64::from(one[channel]) - f64::from(other[channel]);
                            error += apart * apart;
                        }
                    }
                }
                let mean = error / f64::from(width * height * 3);
                assert!(mean < 90.0, "{dither:?}: a mean squared error of {mean}");
            }
        }
    }
}

#[test]
fn delays_are_kept_as_stated_and_round_without_drifting() {
    let held = |delay: f64, count: usize| Held {
        width: 2,
        height: 2,
        plays: 0,
        frames: vec![(vec![255; 16], delay); count],
    };
    // Thirty a second for a second: 33.33 ms each come out 30, 30, 40.
    let (file, losses) = write("gif", &held(100.0 / 3.0, 30), &FrameOptions::default());
    let delays: Vec<f64> = read(&file).frames.iter().map(|frame| frame.1).collect();
    assert_eq!(delays[..4], [30.0, 40.0, 30.0, 30.0]);
    assert_eq!(delays.iter().sum::<f64>(), 1000.0);
    assert_eq!(losses.len(), 1);
    // Sixty a second would round to 10 ms now and then, which browsers show
    // for 100: 20 is the least.
    let (file, _) = write("gif", &held(1000.0 / 60.0, 30), &FrameOptions::default());
    assert!(read(&file).frames.iter().all(|frame| frame.1 == 20.0));
    // What is stated as 0 or 10 ms stays so.
    for stated in [0.0, 10.0, 20.0, 655_350.0] {
        let (file, losses) = write("gif", &held(stated, 3), &FrameOptions::default());
        assert!(read(&file).frames.iter().all(|frame| frame.1 == stated));
        assert!(losses.is_empty());
    }
    assert_eq!(Delay::from_hundredths(1).milliseconds(), 10.0);
    assert_eq!(Delay::from_hundredths(1).shown_milliseconds(), 100.0);
    assert_eq!(Delay::from_hundredths(2).shown_milliseconds(), 20.0);
    // An APNG holds any fraction of 16 bits.
    let (file, _) = write("apng", &held(1000.0 / 64.0, 2), &FrameOptions::default());
    assert_eq!(read(&file).frames[0].1, 15.625);
}

#[test]
fn a_still_format_takes_the_first_frame_and_says_what_it_drops() {
    for (from, name, frames) in [
        ("gif", "keep.gif", 5),
        ("apng", "dispose0-blend1.apng", 5),
        ("webp", "clears0-blends1.webp", 5),
    ] {
        let path = format!(
            "{}/tests/fixtures/animation/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        let bytes = std::fs::read(path).unwrap();
        let (file, losses) = convert(from, "bmp", &bytes, plain(), false).unwrap();
        assert!(file.starts_with(b"BM"));
        assert_eq!(losses.len(), 1, "{losses:?}");
        let dropped = format!("the first frame is kept and {frames} more are dropped");
        assert!(losses[0].contains(&dropped), "{losses:?}");
        let (png, _) = convert(from, "png", &bytes, plain(), false).unwrap();
        assert!(!png.windows(4).any(|chunk| chunk == b"acTL"));
        let (image, _) = read_png(&png).unwrap();
        let first = &read(&bytes).frames[0].0;
        let channels = image.color.channels();
        for (one, other) in image
            .pixels
            .chunks_exact(channels)
            .zip(first.chunks_exact(4))
        {
            assert_eq!(one, &other[..channels]);
        }
    }
}

#[test]
fn a_plain_png_stays_a_plain_png() {
    let mut png = Vec::new();
    let mut image = sublime::image::Image::new(33, 21, sublime::image::ColorType::Rgb);
    for (at, byte) in image.pixels.iter_mut().enumerate() {
        *byte = ((at as u32).wrapping_mul(2_654_435_761) >> 24) as u8;
    }
    sublime::io::png::write_png(&image, &mut png).unwrap();
    for streams in [false, true] {
        let (file, losses) = convert("png", "apng", &png, plain(), streams).unwrap();
        assert!(!file.windows(4).any(|chunk| chunk == b"acTL"));
        assert_eq!(read_png(&file).unwrap().0, image);
        assert!(losses.is_empty());
        let (gif, losses) = convert("png", "gif", &png, plain(), streams).unwrap();
        assert!(!gif.windows(11).any(|name| name == b"NETSCAPE2.0"));
        assert_eq!(losses.len(), 1, "{losses:?}");
        assert_eq!(read(&gif).frames.len(), 1);
    }
    // One frame, whatever wrote it, is a still image too.
    let one = Held {
        frames: made(1).frames[..1].to_vec(),
        ..made(1)
    };
    let (file, _) = write("apng", &one, &FrameOptions::default());
    assert!(!file.windows(4).any(|chunk| chunk == b"acTL"));
    let (file, _) = write("webp", &one, &FrameOptions::default());
    assert_eq!(&file[12..16], b"VP8L");
}

#[test]
fn every_frame_is_resized() {
    let held = made(1);
    let (gif, _) = write("gif", &held, &FrameOptions::default());
    let (apng, _) = write("apng", &held, &FrameOptions::default());
    let (webp, _) = write("webp", &held, &FrameOptions::default());
    let resize = ResizeOptions {
        width: Some(30),
        height: Some(30),
        fit: Some(Fit::Cover),
        ..ResizeOptions::default()
    };
    // An animated PNG named `.png` stays animated when it is resized.
    for (from, to, file) in [
        ("gif", "gif", &gif),
        ("gif", "apng", &gif),
        ("apng", "gif", &apng),
        ("apng", "apng", &apng),
        ("png", "png", &apng),
        ("webp", "webp", &webp),
    ] {
        let (small, losses) = convert(from, to, file, resize.clone(), false).unwrap();
        let back = read(&small);
        assert_eq!((back.width, back.height), (30, 30), "{from} -> {to}");
        assert_eq!(back.frames.len(), 9, "{from} -> {to}");
        assert!(losses[0].starts_with("resized from 61x43 to 30x30"));
        let delays = |held: &Held| held.frames.iter().map(|frame| frame.1).collect::<Vec<_>>();
        assert_eq!(delays(&back), delays(&held));
        assert_ne!(back.frames[0].0, back.frames[8].0);
    }
}

/// Every fixture cut at every byte, and with every byte damaged: an error or
/// frames, never a panic, and the frames before a cut are still given.
#[test]
fn cut_and_damaged_files_end_cleanly() {
    let drain = |bytes: &[u8]| -> usize {
        let Ok((_, mut source)) = open_frames(bytes) else {
            return 0;
        };
        let mut count = 0;
        while let Ok(Some(_)) = source.next_frame() {
            count += 1;
            assert!(count < 1000);
        }
        count
    };
    for extension in ["gif", "apng", "webp"] {
        for path in fixtures(extension) {
            let bytes = std::fs::read(&path).unwrap();
            let whole = drain(&bytes);
            let mut last = 0;
            for end in 0..bytes.len() {
                let count = drain(&bytes[..end]);
                assert!(
                    count >= last && count <= whole,
                    "{} at {end}",
                    path.display()
                );
                last = if extension == "webp" { 0 } else { count };
            }
            for at in 0..bytes.len() {
                for flip in [0x01, 0x80, 0xff] {
                    let mut damaged = bytes.clone();
                    damaged[at] ^= flip;
                    // A damaged size may ask for a large canvas: not here.
                    if extension != "webp" && at < 24 {
                        continue;
                    }
                    drain(&damaged);
                }
            }
        }
    }
}

/// A GIF of `frames` images that each cover a screen of `side` pixels a side
/// and hold next to no data.
fn hollow(side: u16, frames: usize, disposal: u8) -> Vec<u8> {
    let [low, high] = side.to_le_bytes();
    let mut gif = b"GIF89a".to_vec();
    gif.extend_from_slice(&[low, high, low, high, 0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
    for _ in 0..frames {
        gif.extend_from_slice(&[0x21, 0xf9, 4, disposal << 2, 1, 0, 0, 0]);
        gif.extend_from_slice(&[0x2c, 0, 0, 0, 0, low, high, low, high, 0]);
        gif.extend_from_slice(&[2, 1, 0x2c, 0]);
    }
    gif.push(0x3b);
    gif
}

#[test]
fn work_and_memory_are_bounded() {
    let started = Instant::now();
    // A canvas of 4 billion pixels.
    assert!(GifReader::new(&hollow(65_535, 1, 1)[..]).is_err());
    // Twenty thousand frames that each clear 67 million pixels.
    let bytes = hollow(8192, 20_000, 2);
    let mut gif = GifReader::new(&bytes[..]).unwrap();
    let mut frames = 0;
    let refused = loop {
        match gif.next_frame() {
            Ok(Some(_)) => frames += 1,
            Ok(None) => break false,
            Err(_) => break true,
        }
    };
    assert!(refused && frames < 40, "{frames} frames");
    // Many frames are no trouble in themselves.
    let bytes = hollow(16, 50_000, 1);
    assert_eq!(read_count(&bytes), 50_000);
    // Data without end, past an image's last row, is passed over.
    let mut endless = hollow(4, 1, 1);
    endless.truncate(endless.len() - 5);
    endless.push(2);
    for _ in 0..100_000 {
        endless.push(255);
        endless.extend(std::iter::repeat_n(0x24, 255));
    }
    endless.extend_from_slice(&[0, 0x3b]);
    assert_eq!(read_count(&endless), 1);
    assert!(started.elapsed() < Duration::from_secs(60));
}

fn read_count(bytes: &[u8]) -> usize {
    let mut gif = GifReader::new(bytes).unwrap();
    let mut count = 0;
    while gif.next_frame().unwrap().is_some() {
        count += 1;
    }
    count
}

#[test]
fn an_apng_that_breaks_its_rules_is_refused() {
    let held = made(1);
    let (file, _) = write("apng", &held, &FrameOptions::default());
    let second = file
        .windows(4)
        .enumerate()
        .filter(|(_, kind)| kind == b"fcTL")
        .nth(1)
        .unwrap()
        .0;
    let spoiled = |offset: usize, value: u32| {
        let mut file = file.clone();
        let start = second + 4 + offset;
        file[start..start + 4].copy_from_slice(&value.to_be_bytes());
        let checksum = crc32(&file[second..second + 30]);
        file[second + 30..second + 34].copy_from_slice(&checksum.to_be_bytes());
        let mut source = ApngReader::new(Cursor::new(file)).unwrap();
        loop {
            match source.next_frame() {
                Ok(Some(_)) => {}
                Ok(None) => return false,
                Err(_) => return true,
            }
        }
    };
    // Its number, its width, its left edge.
    assert!(spoiled(0, 7));
    assert!(spoiled(4, 4_000_000_000));
    assert!(spoiled(12, 60));
}

#[test]
fn writers_refuse_what_is_not_a_frame() {
    let mut sink = frame_sink("gif", Vec::new(), (4, 4), &FrameOptions::default()).unwrap();
    let refused = |sink: &mut dyn FrameSink, length: usize, changed: Rect| {
        let frame = Frame {
            pixels: &vec![0; length],
            delay: Delay::ZERO,
            changed,
        };
        sink.frame(&frame).is_err()
    };
    assert!(refused(&mut *sink, 63, Rect::whole(4, 4)));
    assert!(refused(&mut *sink, 64, Rect::whole(5, 4)));
    assert!(!refused(&mut *sink, 64, Rect::whole(4, 4)));
    let too_large = [("gif", 65_536), ("webp", 16_385), ("apng", 0)];
    for (format, side) in too_large {
        assert!(frame_sink(format, Vec::new(), (side, 1), &FrameOptions::default()).is_err());
    }
    assert!(frame_sink("bmp", Vec::new(), (1, 1), &FrameOptions::default()).is_err());
}
