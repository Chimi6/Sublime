//! Seeks of the streaming decoder (`audio::decode`) that jump instead
//! of reading from the start: a constant-rate MP3 by arithmetic,
//! Matroska and WebM by their cues or cluster headers, MPEG-TS by its
//! times, a fragmented MP4 by its fragment index or its fragments'
//! times. Each reads a small part of a long file for a span 75% in,
//! and the span is the frames the whole decode gives there, bit for
//! bit.
#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use sublime::audio::decode::{self, Options, Planar, Reading, Step};
use sublime::converter::ConvertOptions;

/// `seconds` of stereo sound at 44.1 kHz encoded as `format`: a sweep
/// under noise, so that no two frames are alike.
fn encoded(
    format: &'static sublime::format::Format,
    seconds: usize,
    options: &ConvertOptions,
) -> Vec<u8> {
    use sublime::converters::audio::{Samples, encode_samples};
    use sublime::event::{CollectingSink, Context, amend_bytes};
    let frames = 44_100 * seconds;
    let mut seed = 1u32;
    let mut phase = 0f32;
    let mut samples = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        phase += 0.01 + (frame % 44_100) as f32 * 1e-6;
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        let noise = (seed >> 16) as f32 / 65_536.0 - 0.5;
        samples.push((phase.sin() * 0.4 + noise * 0.1) * 32_767.0);
        samples.push(((phase * 1.5).sin() * 0.4 + noise * 0.1) * 32_767.0);
    }
    let samples: Vec<i16> = samples.iter().map(|sample| *sample as i16).collect();
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, options);
    let mut output = Vec::new();
    encode_samples(
        format,
        44_100,
        2,
        &Samples::Int16(&samples),
        &mut output,
        &mut context,
    )
    .expect("encodes");
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    output
}

/// Every frame of the file.
fn whole(bytes: &[u8]) -> Vec<Vec<f32>> {
    let mut channels: Vec<Vec<f32>> = Vec::new();
    decode::decode_slice(bytes, Options::default(), &mut |chunk: &Planar, _| {
        if channels.is_empty() {
            channels = vec![Vec::new(); chunk.channels.len()];
        }
        for (all, part) in channels.iter_mut().zip(&chunk.channels) {
            all.extend_from_slice(part);
        }
    })
    .expect("decodes");
    channels
}

/// Frames `from..to` of the audio as a reading fed only what it asks
/// for gives them, and the bytes of the file it was fed.
fn span(bytes: &[u8], from: usize, to: usize, rate: f64) -> (Vec<Vec<f32>>, u64) {
    let options = Options {
        start: Some(from as f64 / rate),
        end: Some(to as f64 / rate),
        source_chunk: 64 << 10,
        ..Options::default()
    };
    let mut reading = Reading::new(bytes.len() as u64, options);
    let mut channels: Vec<Vec<f32>> = Vec::new();
    loop {
        match reading.advance().expect("decodes") {
            Step::Need { offset, length } => {
                let end = (offset + length).min(bytes.len() as u64) as usize;
                reading
                    .feed(offset, bytes[offset as usize..end].to_vec())
                    .expect("feed");
            }
            Step::Info => {}
            Step::Chunk => {
                let (chunk, _) = reading.chunk();
                if channels.is_empty() {
                    channels = vec![Vec::new(); chunk.channels.len()];
                }
                for (all, part) in channels.iter_mut().zip(&chunk.channels) {
                    all.extend_from_slice(part);
                }
            }
            Step::Done => break,
        }
    }
    (channels, reading.read().0)
}

/// What a probe says of the file, and the bytes of it it was fed.
#[allow(dead_code)]
fn probe(bytes: &[u8]) -> (decode::Info, u64) {
    let options = Options {
        probe: true,
        source_chunk: 64 << 10,
        ..Options::default()
    };
    let mut reading = Reading::new(bytes.len() as u64, options);
    loop {
        match reading.advance().expect("probes") {
            Step::Need { offset, length } => {
                let end = (offset + length).min(bytes.len() as u64) as usize;
                reading
                    .feed(offset, bytes[offset as usize..end].to_vec())
                    .expect("feed");
            }
            Step::Done => break,
            _ => {}
        }
    }
    let info = reading.info().expect("described").clone();
    (info, reading.read().0)
}

fn same_bits(left: &[Vec<f32>], right: &[Vec<f32>], name: &str) {
    assert_eq!(left.len(), right.len(), "{name}: channels");
    for (channel, (left, right)) in left.iter().zip(right).enumerate() {
        assert_eq!(
            left.len(),
            right.len(),
            "{name}: frames of channel {channel}"
        );
        let differ = left
            .iter()
            .zip(right)
            .position(|(left, right)| left.to_bits() != right.to_bits());
        assert_eq!(differ, None, "{name}: channel {channel} differs");
    }
}

fn cut(channels: &[Vec<f32>], from: usize, to: usize) -> Vec<Vec<f32>> {
    channels
        .iter()
        .map(|channel| channel[from.min(channel.len())..to.min(channel.len())].to_vec())
        .collect()
}

/// A span 75% into `bytes` reads at most `most` bytes of the file (the
/// slices of 64 KB a reading asks for at its start, at its jump and
/// for the span), and is the whole decode's frames there.
fn deep_span_is_cheap_and_exact(name: &str, bytes: &[u8], rate: f64, most: u64) {
    let all = whole(bytes);
    let frames = all[0].len();
    let from = frames * 3 / 4 + 321;
    let to = from + rate as usize / 2;
    let (decoded, read) = span(bytes, from, to, rate);
    let share = read as f64 / bytes.len() as f64;
    println!(
        "{name}: {read} of {} bytes read ({:.2}%)",
        bytes.len(),
        share * 100.0
    );
    same_bits(&decoded, &cut(&all, from, to), name);
    assert!(read <= most, "{name}: {read} of {} bytes", bytes.len());
}

#[test]
fn a_constant_rate_mp3_is_sought_by_arithmetic() {
    let options = ConvertOptions {
        bitrate: Some(128),
        ..ConvertOptions::default()
    };
    let bytes = encoded(&sublime::format::formats::MP3, 90, &options);
    assert!(bytes.len() > 1 << 20);
    deep_span_is_cheap_and_exact("mp3 cbr", &bytes, 44_100.0, 160 << 10);
    // A tag after the audio is passed over when the frames are counted.
    let mut tagged = bytes.clone();
    let mut tag = vec![0u8; 128];
    tag[..3].copy_from_slice(b"TAG");
    tagged.extend_from_slice(&tag);
    deep_span_is_cheap_and_exact("mp3 cbr with id3v1", &tagged, 44_100.0, 160 << 10);
    // Bytes the rule does not account for: the frames are counted.
    let mut junk = bytes.clone();
    junk.extend_from_slice(&[0u8; 700]);
    let length = junk.len() as u64;
    deep_span_is_cheap_and_exact("mp3 cbr with junk after", &junk, 44_100.0, length);
}

#[test]
fn a_variable_rate_mp3_is_counted_and_exact() {
    let bytes = encoded(
        &sublime::format::formats::MP3,
        30,
        &ConvertOptions::default(),
    );
    // The frames are counted from the first: most of the file is read.
    let length = bytes.len() as u64;
    deep_span_is_cheap_and_exact("mp3 vbr", &bytes, 44_100.0, length);
}
