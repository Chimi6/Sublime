//! The streaming decoder (`audio::decode`) against the conversion's own
//! readers: every WAV, AIFF and FLAC fixture decodes to the samples
//! `read_audio` reads, bit for bit at full scale; every MP3 fixture to
//! what the conversion writes once rounded to its 16 bits; a span cut
//! out is the same frames as the whole file's; the containers' FLAC
//! checks against its own MD5; codecs without a decoder are refused by
//! name; and no damaged file panics.
#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::decode::{self, DecodeError, Info, Options, Planar, Reading, Step};
use sublime::audio::{Collect, SampleFormat, Source};
use sublime::converters::audio::{AudioFormat, read_audio};
use sublime::io::flac::md5::Md5;

fn fixture(path: &str) -> Vec<u8> {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path);
    fs::read(&full).unwrap_or_else(|_| panic!("fixture {}", full.display()))
}

fn listing(set: &str, extensions: &[&str]) -> Vec<String> {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(set);
    let mut names: Vec<String> = fs::read_dir(directory)
        .expect("fixture directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_file())
        .filter_map(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
        .filter(|name| extensions.iter().any(|extension| name.ends_with(extension)))
        .map(|name| format!("{set}/{name}"))
        .collect();
    names.sort();
    names
}

/// The whole decode: the description, the frames of each channel, and
/// where each chunk started.
struct Decoded {
    info: Info,
    channels: Vec<Vec<f32>>,
    starts: Vec<u64>,
    sizes: Vec<usize>,
}

fn decode_with(bytes: &[u8], options: Options) -> Result<Decoded, DecodeError> {
    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut starts = Vec::new();
    let mut sizes = Vec::new();
    let info = decode::decode_slice(bytes, options, &mut |chunk: &Planar, at| {
        if channels.is_empty() {
            channels = vec![Vec::new(); chunk.channels.len()];
        }
        for (all, part) in channels.iter_mut().zip(&chunk.channels) {
            all.extend_from_slice(part);
        }
        starts.push(at);
        sizes.push(chunk.frames());
    })?;
    if channels.is_empty() {
        channels = vec![Vec::new(); usize::from(info.channels)];
    }
    Ok(Decoded {
        info,
        channels,
        starts,
        sizes,
    })
}

fn decode(bytes: &[u8]) -> Decoded {
    decode_with(bytes, Options::default()).expect("decodes")
}

/// Every read made to wait once, a small slice a time, odd chunks.
fn awkward() -> Options {
    Options {
        chunk_frames: 777,
        source_chunk: 4096,
        reluctant: true,
        ..Options::default()
    }
}

fn span(start: f64, end: Option<f64>) -> Options {
    Options {
        start: Some(start),
        end,
        chunk_frames: 1000,
        source_chunk: 8192,
        ..Options::default()
    }
}

/// What the conversion reads, as planar samples at full scale.
fn reference(format: AudioFormat, bytes: &[u8]) -> (Collect, Vec<Vec<f32>>) {
    let mut cursor = Cursor::new(bytes.to_vec());
    let mut source = Source::seekable(&mut cursor);
    let mut collect = Collect::default();
    read_audio(format, &mut source, &mut collect).expect("the conversion reads it");
    let spec = collect.spec.expect("spec");
    let channels = usize::from(spec.channels);
    let mut planar = vec![Vec::new(); channels];
    match spec.format {
        SampleFormat::Int(bits) => {
            let scale = decode::full_scale(u32::from(bits));
            for (index, sample) in collect.ints.iter().enumerate() {
                planar[index % channels].push(*sample as f32 * scale);
            }
        }
        SampleFormat::Float32 => {
            for (index, sample) in collect.floats.iter().enumerate() {
                planar[index % channels].push(*sample);
            }
        }
        SampleFormat::Float64 => {
            for (index, sample) in collect.doubles.iter().enumerate() {
                planar[index % channels].push(*sample as f32);
            }
        }
    }
    (collect, planar)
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

fn lossless() -> Vec<(String, AudioFormat)> {
    let mut all = Vec::new();
    for name in listing("wav", &[".wav"]) {
        all.push((name, AudioFormat::Wav));
    }
    for name in listing("aiff", &[".aiff", ".aifc"]) {
        all.push((name, AudioFormat::Aiff));
    }
    for name in listing("flac", &[".flac"]) {
        all.push((name, AudioFormat::Flac));
    }
    all
}

#[test]
fn every_lossless_fixture_decodes_to_what_the_conversion_reads() {
    for (name, format) in lossless() {
        let bytes = fixture(&name);
        let (collect, expected) = reference(format, &bytes);
        let spec = collect.spec.expect("spec");
        for options in [Options::default(), awkward()] {
            let decoded = decode_with(&bytes, options).unwrap_or_else(|error| {
                panic!("{name}: {error} ({})", error.code());
            });
            same_bits(&decoded.channels, &expected, &name);
            assert_eq!(decoded.info.sample_rate, spec.sample_rate, "{name}");
            assert_eq!(decoded.info.channels, spec.channels, "{name}");
            assert!(decoded.info.decodable);
            // Every chunk but the last is the size asked for, and they
            // follow one another.
            let mut next = 0;
            for (index, (start, size)) in decoded.starts.iter().zip(&decoded.sizes).enumerate() {
                assert_eq!(*start, next, "{name}: chunk {index}");
                if index + 1 < decoded.sizes.len() {
                    assert_eq!(*size, options.chunk_frames, "{name}: chunk {index}");
                }
                next += *size as u64;
            }
        }
    }
}

#[test]
fn a_probe_describes_without_decoding() {
    let info = decode::probe_slice(&fixture("wav/pcm24-stereo.wav")).expect("probe");
    assert_eq!(info.container, "wav");
    assert_eq!(info.codec, "pcm");
    assert_eq!(info.bits, Some(24));
    assert_eq!(info.channels, 2);
    assert!(!info.estimated);
    let info = decode::probe_slice(&fixture("aiff/float64.aifc")).expect("probe");
    assert_eq!((info.container, info.bits), ("aiff", Some(64)));
    let info = decode::probe_slice(&fixture("flac/stereo24-96k.flac")).expect("probe");
    assert_eq!((info.container, info.codec.as_str()), ("flac", "flac"));
    assert_eq!(info.sample_rate, 96_000);
    assert!(info.frames.is_some());
    // A FLAC that does not say how long it is: an estimate, flagged.
    let info = decode::probe_slice(&fixture("flac/piped-unknown-length.flac")).expect("probe");
    assert_eq!(info.frames, None);
    assert!(info.estimated);
    assert!(info.duration.is_some_and(|seconds| seconds > 0.0));
    // A probe reads the file's start, not its samples.
    let bytes = fixture("flac/level8.flac");
    let mut reading = Reading::new(
        bytes.len() as u64,
        Options {
            probe: true,
            source_chunk: 4096,
            ..Options::default()
        },
    );
    loop {
        match reading.advance().expect("probe") {
            Step::Need { offset, length } => {
                let end = (offset + length) as usize;
                reading
                    .feed(offset, bytes[offset as usize..end].to_vec())
                    .expect("feed");
            }
            Step::Done => break,
            _ => {}
        }
    }
    assert!(reading.read().0 <= 8192, "{:?}", reading.read());
}

#[test]
fn a_span_of_a_lossless_file_is_those_frames_of_the_whole() {
    for (name, format) in lossless() {
        let bytes = fixture(&name);
        let (collect, expected) = reference(format, &bytes);
        let spec = collect.spec.expect("spec");
        let frames = expected[0].len();
        if frames < 64 {
            continue;
        }
        let rate = f64::from(spec.sample_rate);
        for (from, to) in [
            (frames / 3, Some(frames * 2 / 3)),
            (frames - 5, None),
            (1, Some(2)),
            (frames / 2, Some(frames + 1000)),
        ] {
            let options = span(from as f64 / rate, to.map(|to| to as f64 / rate));
            let decoded = decode_with(&bytes, options).unwrap_or_else(|error| {
                panic!("{name} {from}..{to:?}: {error}");
            });
            let want = cut(&expected, from, to.unwrap_or(frames));
            same_bits(&decoded.channels, &want, &format!("{name} {from}..{to:?}"));
            if !decoded.starts.is_empty() {
                assert_eq!(decoded.starts[0], from as u64, "{name}");
            }
        }
    }
}

/// The MP3 fixtures the conversion reads.
fn mp3s() -> Vec<String> {
    let mut all = listing("mp3/lame", &[".mp3"]);
    all.extend(listing("mp3/conformance", &[".bit"]));
    all
}

fn rounded(channels: &[Vec<f32>]) -> Vec<i32> {
    let frames = channels.first().map_or(0, Vec::len);
    let mut interleaved = Vec::with_capacity(frames * channels.len());
    for frame in 0..frames {
        for channel in channels {
            let sample = (channel[frame] * 32768.0).round().clamp(-32768.0, 32767.0);
            interleaved.push(sample as i32);
        }
    }
    interleaved
}

#[test]
fn every_mp3_decodes_to_what_the_conversion_writes_once_rounded() {
    let mut checked = 0;
    for name in mp3s() {
        let bytes = fixture(&name);
        let mut cursor = Cursor::new(bytes.clone());
        let mut source = Source::seekable(&mut cursor);
        let mut collect = Collect::default();
        if read_audio(AudioFormat::Mp3, &mut source, &mut collect).is_err() {
            assert!(decode_with(&bytes, Options::default()).is_err(), "{name}");
            continue;
        }
        let spec = collect.spec.expect("spec");
        for options in [Options::default(), awkward()] {
            let decoded = decode_with(&bytes, options).unwrap_or_else(|error| {
                panic!("{name}: {error}");
            });
            assert_eq!(decoded.info.channels, spec.channels, "{name}");
            assert_eq!(decoded.info.sample_rate, spec.sample_rate, "{name}");
            assert_eq!(rounded(&decoded.channels), collect.ints, "{name}");
        }
        checked += 1;
    }
    assert!(checked >= 20, "{checked}");
}

#[test]
fn a_span_of_an_mp3_is_those_frames_of_the_whole() {
    for name in [
        "mp3/lame/cbr-128-44-joint.mp3",
        "mp3/lame/checked-96-44.mp3",
        "mp3/lame/cbr-64-48-mono.mp3",
        "mp3/conformance/l3-compl.bit",
    ] {
        let bytes = fixture(name);
        let whole = decode(&bytes);
        let frames = whole.channels[0].len();
        let rate = f64::from(whole.info.sample_rate);
        for (from, to) in [
            (frames / 3, Some(frames * 2 / 3)),
            (frames - 100, None),
            (1152 * 5 + 7, Some(1152 * 9)),
            (3, Some(4)),
        ] {
            let options = span(from as f64 / rate, to.map(|to| to as f64 / rate));
            let decoded = decode_with(&bytes, options).expect("decodes");
            let want = cut(&whole.channels, from, to.unwrap_or(frames));
            same_bits(&decoded.channels, &want, &format!("{name} {from}..{to:?}"));
        }
    }
}

/// The MD5 FLAC's stream description holds, of samples back in their
/// integers.
fn flac_md5(channels: &[Vec<f32>], bits: u32) -> [u8; 16] {
    let scale = 1.0 / decode::full_scale(bits);
    let bytes = bits.div_ceil(8) as usize;
    let mut md5 = Md5::default();
    let frames = channels.first().map_or(0, Vec::len);
    for frame in 0..frames {
        for channel in channels {
            let sample = (channel[frame] * scale) as i32;
            md5.update(&sample.to_le_bytes()[..bytes]);
        }
    }
    md5.finish()
}

fn stated_md5(bytes: &[u8]) -> [u8; 16] {
    let find = |marker: &[u8]| bytes.windows(4).position(|window| window == marker);
    // In MP4 the description follows `dfLa`, its version and flags and
    // a block header; elsewhere `fLaC` and a block header. The MD5 ends
    // its 34 bytes.
    let info = match find(b"dfLa") {
        Some(at) => at + 12,
        None => find(b"fLaC").expect("a stream description") + 8,
    };
    let start = info + 18;
    let mut md5 = [0u8; 16];
    md5.copy_from_slice(&bytes[start..start + 16]);
    md5
}

#[test]
fn flac_in_every_container_checks_against_its_own_md5() {
    for name in [
        "containers/flac-only.mka",
        "containers/hevc-flac.mkv",
        "containers/tone-flac.oga",
        "containers/cover-flac.oga",
        "mp4/flac.mp4",
    ] {
        let bytes = fixture(name);
        for options in [Options::default(), awkward()] {
            let decoded = decode_with(&bytes, options).unwrap_or_else(|error| {
                panic!("{name}: {error}");
            });
            assert_eq!(decoded.info.codec, "flac", "{name}");
            let bits = u32::from(decoded.info.bits.expect("bits"));
            let stated = stated_md5(&bytes);
            if stated != [0; 16] {
                assert_eq!(flac_md5(&decoded.channels, bits), stated, "{name}");
            }
            assert_eq!(
                decoded.info.frames,
                Some(decoded.channels[0].len() as u64),
                "{name}"
            );
        }
    }
}

#[test]
fn one_flac_stream_in_two_containers_is_the_same_samples() {
    // `tone-flac.oga` states no MD5; its stream is `flac-only.mka`'s.
    let ogg = decode(&fixture("containers/tone-flac.oga"));
    let matroska = decode(&fixture("containers/flac-only.mka"));
    same_bits(&ogg.channels, &matroska.channels, "tone-flac.oga");
}

#[test]
fn mp3_and_pcm_in_containers_decode_and_cut() {
    for name in [
        "containers/mp3-only.mka",
        "containers/laced-mp3.mka",
        "mp4/h264-mp3.mp4",
        "mp4/h264-pcm.mov",
        "mp4/pcm24be.mov",
    ] {
        let bytes = fixture(name);
        let whole = decode_with(&bytes, Options::default()).unwrap_or_else(|error| {
            panic!("{name}: {error}");
        });
        let frames = whole.channels[0].len();
        assert!(frames > 1000, "{name}: {frames}");
        let slow = decode_with(&bytes, awkward()).expect("decodes");
        same_bits(&slow.channels, &whole.channels, name);
        let rate = f64::from(whole.info.sample_rate);
        let (from, to) = (frames / 3, frames * 2 / 3);
        let decoded =
            decode_with(&bytes, span(from as f64 / rate, Some(to as f64 / rate))).expect("decodes");
        same_bits(&decoded.channels, &cut(&whole.channels, from, to), name);
    }
}

#[test]
fn mp3_in_matroska_is_the_mp3_s_frames() {
    // The same stream in its own file and in Matroska: the samples of
    // the one are the samples of the other from the codec delay on.
    let alone = decode(&fixture("containers/mp3-only.mka"));
    let laced = decode(&fixture("containers/laced-mp3.mka"));
    same_bits(&laced.channels, &alone.channels, "laced");
}

#[test]
fn codecs_without_a_decoder_are_refused_by_name() {
    for (name, codec) in [
        ("mp4/aac-tags-cover.m4a", "aac"),
        ("mp4/alac.m4a", "alac"),
        ("containers/tone.opus", "opus"),
        ("containers/tone-vorbis.ogg", "vorbis"),
        ("containers/ac3-only.mka", "ac3"),
        ("ts/aac.ts", "aac"),
    ] {
        let bytes = fixture(name);
        let error = decode_with(&bytes, Options::default())
            .err()
            .unwrap_or_else(|| panic!("{name} decoded"));
        assert_eq!(error.code(), "codec-unsupported", "{name}: {error}");
        assert_eq!(error.codec(), Some(codec), "{name}");
        // Described all the same.
        let info = decode::probe_slice(&bytes).expect("probe");
        assert_eq!(info.codec, codec, "{name}");
        assert!(!info.decodable);
        assert!(info.sample_rate > 0 && info.channels > 0, "{name}");
    }
    let info = decode::probe_slice(&fixture("containers/tone.opus")).expect("probe");
    assert!(
        info.duration
            .is_some_and(|seconds| (seconds - 2.0).abs() < 0.05),
        "{info:?}"
    );
}

#[test]
fn what_is_not_audio_and_spans_that_are_none_are_named() {
    let error = decode_with(b"hello, this is not audio at all", Options::default())
        .err()
        .expect("refused");
    assert_eq!(error.code(), "not-audio");
    let error = decode_with(&fixture("png/basi0g01.png"), Options::default())
        .err()
        .expect("refused");
    assert_eq!(error.code(), "not-audio", "{error}");
    let bytes = fixture("wav/pcm16-stereo.wav");
    for (start, end) in [
        (Some(-1.0), None),
        (Some(f64::NAN), None),
        (Some(2.0), Some(1.0)),
        (Some(100.0), None),
        (None, Some(0.0)),
    ] {
        let options = Options {
            start,
            end,
            ..Options::default()
        };
        let error = decode_with(&bytes, options).err().expect("refused");
        assert_eq!(error.code(), "range-invalid", "{start:?} {end:?}: {error}");
    }
    let mut cut_short = bytes.clone();
    cut_short.truncate(30);
    let error = decode_with(&cut_short, Options::default())
        .err()
        .expect("refused");
    assert_eq!(error.code(), "damaged", "{error}");
}

#[test]
fn damaged_and_hostile_files_end_in_an_error_or_samples() {
    let mut files = Vec::new();
    for set in ["hostile", "wav", "aiff", "flac", "containers", "mp4", "ts"] {
        files.extend(listing(set, &[""]));
    }
    files.extend(mp3s());
    for name in files {
        if name.ends_with(".txt") || name.ends_with(".pcm") {
            continue;
        }
        let bytes = fixture(&name);
        let _ = decode_with(&bytes, awkward());
        // Cut short and with bytes flipped.
        for length in [bytes.len() / 2, bytes.len() * 9 / 10] {
            let _ = decode_with(&bytes[..length], Options::default());
        }
        let mut flipped = bytes.clone();
        for index in (7..flipped.len()).step_by(97) {
            flipped[index] ^= 0x5A;
        }
        let _ = decode_with(&flipped, Options::default());
    }
}

#[test]
fn hostile_files_made_for_the_decoder_end_as_they_should() {
    // Each with what decoding the whole of it, and from its middle, ends
    // in: an error's code, or samples ("ok").
    for (name, whole, from_middle) in [
        ("decode-wav-fmt-4gib.wav", "damaged", "damaged"),
        ("decode-wav-data-without-format.wav", "damaged", "damaged"),
        (
            "decode-aiff-ssnd-offset-past-end.aiff",
            "ok",
            "range-invalid",
        ),
        ("decode-flac-seektable-lies.flac", "ok", "ok"),
        ("decode-flac-endless-blocks.flac", "damaged", "damaged"),
        ("decode-mp3-id3-past-end.mp3", "not-audio", "not-audio"),
    ] {
        let bytes = fixture(&format!("hostile/{name}"));
        for (options, expected) in [(awkward(), whole), (span(0.05, Some(0.1)), from_middle)] {
            let ended = match decode_with(&bytes, options) {
                Ok(_) => "ok",
                Err(error) => error.code(),
            };
            println!("{name}: {ended}");
            assert_eq!(ended, expected, "{name}");
        }
    }
}

/// A file the encoders write from `seconds` of stereo sound at 44.1 kHz:
/// a sweep under noise, so that every FLAC frame differs.
fn encoded(format: &'static sublime::format::Format, seconds: usize) -> Vec<u8> {
    use sublime::converter::ConvertOptions;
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
    let options = ConvertOptions::default();
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, &options);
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

#[test]
fn a_span_deep_in_a_long_file_is_found_and_exact() {
    // Long enough that a FLAC seek bisects, and an MP3's runs through
    // thousands of frame headers; read in small slices so that the
    // window is fed many times.
    for (format, name) in [
        (&sublime::format::formats::FLAC, "flac"),
        (&sublime::format::formats::MP3, "mp3"),
    ] {
        let bytes = encoded(format, 40);
        let whole = decode(&bytes);
        let frames = whole.channels[0].len();
        assert!(frames >= 44_100 * 39, "{name}: {frames}");
        for (from, to) in [
            (44_100 * 31 + 123, 44_100 * 32),
            (44_100 * 3 + 5, 44_100 * 3 + 6),
        ] {
            let options = Options {
                source_chunk: 16_384,
                ..span(from as f64 / 44_100.0, Some(to as f64 / 44_100.0))
            };
            let decoded = decode_with(&bytes, options).expect("decodes");
            let want = cut(&whole.channels, from, to);
            same_bits(&decoded.channels, &want, &format!("{name} {from}..{to}"));
        }
        // A seek reads a little of what lies before the span.
        let mut reading = Reading::new(
            bytes.len() as u64,
            Options {
                source_chunk: 16_384,
                ..span(35.0, Some(35.5))
            },
        );
        loop {
            match reading.advance().expect("decodes") {
                Step::Need { offset, length } => {
                    let end = (offset + length) as usize;
                    reading
                        .feed(offset, bytes[offset as usize..end].to_vec())
                        .expect("feed");
                }
                Step::Done => break,
                _ => {}
            }
        }
        let (read, held) = reading.read();
        println!("{name}: {read} of {} bytes read, {held} held", bytes.len());
        if name == "flac" {
            assert!(
                read < bytes.len() as u64 / 4,
                "{name}: {read} of {}",
                bytes.len()
            );
        }
        assert!(held <= 1 << 20, "{name}: {held}");
    }
}
