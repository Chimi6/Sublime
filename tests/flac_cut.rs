//! A FLAC file cut with `--start` and `--end` into FLAC: exact to the
//! sample and lossless (the frames at the edges decoded and encoded
//! again, every frame between them copied byte for byte), its stream
//! description restated (length and MD5 of the samples kept), the start
//! reached by the seek table and a bisection rather than by reading the
//! file up to it, and the same bytes from `remux`'s copy in slices.
#![cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]

use std::io::{Cursor, Read};
use std::process::Command;

use sublime::audio::{Collect, Source};
use sublime::converter::{ConvertOptions, Input, RewindableRead};
use sublime::converters::audio::{AudioFormat, Samples, encode_samples, read_audio};
use sublime::event::{CollectingSink, Context, Event, amend_bytes};
use sublime::io::flac::header::parse_header;
use sublime::io::flac::md5::Md5;
use sublime::io::flac::meta::StreamInfo;

fn fixture(path: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{path}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect(path)
}

/// A source that counts the bytes read of it.
struct Counting {
    inner: Cursor<Vec<u8>>,
    read: u64,
}

impl Read for Counting {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.read += read as u64;
        Ok(read)
    }
}

impl RewindableRead for Counting {
    fn rewind(&mut self) -> std::io::Result<()> {
        self.inner.set_position(0);
        Ok(())
    }

    fn seek_to(&mut self, position: u64) -> std::io::Result<()> {
        self.inner.set_position(position);
        Ok(())
    }

    fn length(&self) -> Option<u64> {
        Some(self.inner.get_ref().len() as u64)
    }
}

struct Cut {
    bytes: Vec<u8>,
    read: u64,
    losses: Vec<String>,
    warnings: Vec<String>,
}

fn cut(bytes: &[u8], start: Option<f64>, end: Option<f64>) -> Cut {
    let known = sublime::registry::all_formats();
    let flac = sublime::format::find_by_id("flac", &known).expect("flac");
    let plan = sublime::registry::plan(flac, flac, &Default::default(), true).expect("a plan");
    let [hop] = plan.hops.as_slice() else {
        panic!("flac -> flac is one pair");
    };
    let mut options = ConvertOptions::default();
    options.copy.start = start.map(|seconds| (seconds * 1e6).round() as u64);
    options.copy.end = end.map(|seconds| (seconds * 1e6).round() as u64);
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, &options);
    let mut source = Counting {
        inner: Cursor::new(bytes.to_vec()),
        read: 0,
    };
    let mut output = Vec::new();
    hop.converter
        .convert(Input::Rewindable(&mut source), &mut output, &mut context)
        .expect("cuts");
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    let mut losses = Vec::new();
    let mut warnings = Vec::new();
    for event in sink.events() {
        match event {
            Event::LossDetected { description, .. } => losses.push(description.clone()),
            Event::Warning { message } => warnings.push(message.clone()),
            _ => {}
        }
    }
    Cut {
        bytes: output,
        read: source.read,
        losses,
        warnings,
    }
}

/// The samples of a FLAC file, interleaved, and its bits.
fn decoded(bytes: &[u8]) -> (Vec<i32>, u16, u32) {
    let mut collect = Collect::default();
    let mut cursor = Cursor::new(bytes);
    let mut source = Source::seekable(&mut cursor);
    read_audio(AudioFormat::Flac, &mut source, &mut collect).expect("decodes");
    let spec = collect.spec.expect("a spec");
    let bits = match spec.format {
        sublime::audio::SampleFormat::Int(bits) => u32::from(bits),
        _ => 32,
    };
    (collect.ints, spec.channels, bits)
}

fn stream_info(bytes: &[u8]) -> StreamInfo {
    StreamInfo::parse(&bytes[8..8 + StreamInfo::BYTES]).expect("a stream description")
}

/// The frames of a FLAC file: each one's bytes.
fn frames(bytes: &[u8]) -> Vec<Vec<u8>> {
    let info = stream_info(bytes);
    let mut decoder = sublime::io::flac::decode::Decoder::new(&info);
    // Past the metadata blocks.
    let mut at = 4;
    loop {
        let last = bytes[at] & 0x80 != 0;
        let length = u32::from_be_bytes([0, bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
        at += 4 + length;
        if last {
            break;
        }
    }
    let mut frames = Vec::new();
    let mut scratch = Vec::new();
    while at < bytes.len() {
        scratch.clear();
        let frame = decoder.decode(&bytes[at..], &mut scratch).expect("a frame");
        frames.push(bytes[at..at + frame.bytes].to_vec());
        at += frame.bytes;
    }
    frames
}

/// A frame's audio: what follows its header, to its checksum.
fn audio_of(frame: &[u8]) -> Vec<u8> {
    let header = parse_header(frame).expect("a header");
    frame[header.length..frame.len() - 2].to_vec()
}

fn md5_of(samples: &[i32], bits: u32) -> [u8; 16] {
    let width = bits.div_ceil(8) as usize;
    let mut md5 = Md5::default();
    for sample in samples {
        md5.update(&sample.to_le_bytes()[..width]);
    }
    md5.finish()
}

/// Checks a cut of `source` from `start` to `end` seconds: the exact
/// samples, a signature that is theirs, the frames between the edges
/// the source's own.
fn holds(name: &str, source: &[u8], start: f64, end: Option<f64>) -> Cut {
    let made = cut(source, Some(start), end);
    let (all, channels, bits) = decoded(source);
    let channels = usize::from(channels);
    let rate = f64::from(stream_info(source).sample_rate);
    let total = all.len() / channels;
    let first = (start * rate).round() as usize;
    let last = end.map_or(total, |end| ((end * rate).round() as usize).min(total));
    let wanted = &all[first * channels..last * channels];
    let (got, _, _) = decoded(&made.bytes);
    assert_eq!(got.len(), wanted.len(), "{name}: {start}..{end:?}");
    assert!(got == wanted, "{name}: the samples kept differ");
    let info = stream_info(&made.bytes);
    assert_eq!(info.total_samples, (last - first) as u64, "{name}");
    assert_eq!(info.md5, md5_of(wanted, bits), "{name}: the signature");
    // Every frame but those at the edges is the source's: its audio
    // byte for byte, its header numbered for the new stream.
    let theirs: Vec<Vec<u8>> = frames(source).iter().map(|frame| audio_of(frame)).collect();
    let ours = frames(&made.bytes);
    assert!(!ours.is_empty(), "{name}: no frames");
    for frame in &ours[1..ours.len().saturating_sub(1).max(1)] {
        assert!(
            theirs.contains(&audio_of(frame)),
            "{name}: a frame inside the cut was changed"
        );
    }
    // Numbered from zero, by frame or by first sample.
    let mut position = 0u64;
    for (index, frame) in ours.iter().enumerate() {
        let header = parse_header(frame).expect("a header");
        let wanted = if header.variable {
            position
        } else {
            index as u64
        };
        assert_eq!(header.number, wanted, "{name}: frame {index}");
        position += header.block_size as u64;
    }
    // What was done is said: the span as it is, to the sample.
    let said = sublime::media::said::cut(first as f64 / rate, Some(last as f64 / rate));
    assert!(made.losses.contains(&said), "{name}: {:?}", made.losses);
    assert!(
        made.warnings
            .iter()
            .any(|warning| warning.contains("cut to the sample")),
        "{name}: {:?}",
        made.warnings
    );
    made
}

#[test]
fn a_cut_is_exact_to_the_sample_and_lossless() {
    for name in [
        "flac/level8.flac",
        "flac/block-1000.flac",
        "flac/stereo24-96k.flac",
        "flac/mono8.flac",
        "flac/six-channels.flac",
    ] {
        let source = fixture(name);
        let rate = f64::from(stream_info(&source).sample_rate);
        let total = stream_info(&source).total_samples as f64 / rate;
        // Inside frames at both ends, at a frame's first sample, one
        // sample long, to the end, and a first block too short to stand
        // alone.
        for (start, end) in [
            (total * 0.21, Some(total * 0.77)),
            (0.0, Some(total * 0.5)),
            (total * 0.5, None),
            (1000.0 / rate, Some(2000.0 / rate)),
            (5.0 / rate, Some(6.0 / rate)),
            (1007.0 / rate, Some(3001.0 / rate)),
        ] {
            holds(name, &source, start, end);
        }
    }
}

#[test]
fn a_cut_reads_the_span_not_the_file_up_to_it() {
    // A minute at 48 kHz of noise (it does not compress), cut for a
    // second near its end.
    let rate = 48_000u32;
    let mut noise = 7u32;
    let samples: Vec<i16> = (0..rate as usize * 60)
        .map(|_| {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (noise >> 16) as i16
        })
        .collect();
    let options = ConvertOptions::default();
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, &options);
    let mut bytes = Vec::new();
    let flac =
        sublime::format::find_by_id("flac", &sublime::registry::all_formats()).expect("flac");
    encode_samples(
        flac,
        rate,
        1,
        &Samples::Int16(&samples),
        &mut bytes,
        &mut context,
    )
    .expect("encodes");
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut bytes, &amendments);
    let made = holds("a minute of noise", &bytes, 50.0, Some(51.0));
    assert!(
        made.read < bytes.len() as u64 / 4,
        "{} bytes read of {}",
        made.read,
        bytes.len()
    );
}

#[test]
fn flac_reads_the_cut_without_a_word() {
    if Command::new("flac").arg("--version").output().is_err() {
        return;
    }
    let directory = std::env::temp_dir().join(format!("sublime-flac-cut-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("a directory");
    for name in ["flac/level8.flac", "flac/block-1000.flac"] {
        let source = fixture(name);
        let made = cut(&source, Some(0.0313), Some(0.2789));
        let path = directory.join("cut.flac");
        std::fs::write(&path, &made.bytes).expect("written");
        let tested = Command::new("flac")
            .args(["-t", "-s", "-w"])
            .arg(&path)
            .output()
            .expect("flac runs");
        assert!(
            tested.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&tested.stderr)
        );
    }
    let _ = std::fs::remove_dir_all(&directory);
}

#[test]
fn frames_are_numbered_for_the_stream_cut() {
    // The first block cut short: numbered by first sample.
    let source = fixture("flac/block-1000.flac");
    let rate = f64::from(stream_info(&source).sample_rate);
    let made = cut(&source, Some(1500.0 / rate), Some(4200.0 / rate));
    let ours = frames(&made.bytes);
    let first = parse_header(&ours[0]).expect("a header");
    assert!(first.variable);
    assert_eq!((first.number, first.block_size), (0, 500));
    let second = parse_header(&ours[1]).expect("a header");
    assert_eq!((second.number, second.block_size), (500, 1000));
    // At a frame's start: the blocks keep their one size, numbered by
    // frame from zero.
    let made = cut(&source, Some(2000.0 / rate), Some(4200.0 / rate));
    let ours = frames(&made.bytes);
    let headers: Vec<_> = ours
        .iter()
        .map(|frame| parse_header(frame).expect("a header"))
        .collect();
    assert!(headers.iter().all(|header| !header.variable));
    let numbers: Vec<u64> = headers.iter().map(|header| header.number).collect();
    assert_eq!(numbers, [0, 1, 2]);
    assert_eq!(headers[2].block_size, 200);
}
