//! The streaming decoder (`audio::decode`) against the conversion's own
//! readers: every WAV, AIFF and FLAC fixture decodes to the samples
//! `read_audio` reads, bit for bit at full scale; every MP3 fixture to
//! what the conversion writes once rounded to its 16 bits; every AAC,
//! ALAC, Vorbis and Opus fixture to what `sublime convert` writes of it
//! as a WAV (`codecs`); a span cut out is the same frames as the whole
//! file's; the containers' FLAC checks against its own MD5; codecs
//! without a decoder are refused by name; and no damaged file panics.
#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::decode::{self, DecodeError, Info, Options, Planar, Reading, Step};
use sublime::audio::{Collect, SampleFormat, Source};
use sublime::converters::audio::{AudioFormat, read_audio};
#[cfg(any(feature = "media", not(feature = "trimmed")))]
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

/// A long ADTS stream's length is estimated from frames spread through
/// it, not from its first frame alone: a stream that starts quiet (its
/// first frames a few bytes) was guessed far off. A short
/// one's frames are counted.
#[test]
fn an_adts_length_is_estimated_from_its_whole_stretch() {
    use sublime::converter::ConvertOptions;
    use sublime::converters::audio::{Samples, encode_samples};
    use sublime::event::{CollectingSink, Context};
    let rate = 22_050u32;
    let seconds = 40usize;
    // Two seconds of silence, then a chord with a little noise: the
    // first frames are a few bytes, the rest a few hundred.
    let mut noise = 1u32;
    let samples: Vec<f32> = (0..rate as usize * seconds)
        .map(|index| {
            if index < rate as usize * 2 {
                return 0.0;
            }
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let time = index as f32 / rate as f32;
            let tones = [220.0f32, 331.0, 587.0, 1201.0, 3107.0]
                .iter()
                .map(|pitch| (time * pitch * std::f32::consts::TAU).sin())
                .sum::<f32>();
            tones * 0.12 + (noise >> 8) as f32 / (1u32 << 24) as f32 * 0.2 - 0.1
        })
        .collect();
    let options = ConvertOptions::default();
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, &options);
    let mut bytes = Vec::new();
    let aac = sublime::format::find_by_id("aac", &sublime::registry::all_formats()).expect("aac");
    encode_samples(
        aac,
        rate,
        1,
        &Samples::Float32(&samples),
        &mut bytes,
        &mut context,
    )
    .expect("encodes");
    assert!(bytes.len() > 300_000, "{}", bytes.len());
    // The frames the stream decodes to: 1024 a frame's header says.
    let mut at = 0;
    let mut frames = 0u64;
    while let Some(header) = sublime::io::aac::AdtsHeader::parse(&bytes[at..]) {
        frames += header.blocks as u64 * 1024;
        at += header.frame_bytes;
    }
    assert_eq!(at, bytes.len());
    let first = sublime::io::aac::AdtsHeader::parse(&bytes).expect("a frame");
    let from_first = bytes.len() as f64 / first.frame_bytes as f64 * 1024.0;
    // The first frame alone says something far off.
    let first_off = (from_first - frames as f64).abs() / frames as f64;
    assert!(first_off > 0.5, "{first_off}");
    let info = decode::probe_slice(&bytes).expect("probe");
    assert!(info.estimated);
    let estimate = info.frames.expect("an estimate") as f64;
    let off = (estimate - frames as f64).abs() / frames as f64;
    assert!(off < 0.03, "{estimate} for {frames}: {off}");
    // Counted where the file is short: the first half second.
    let short = &bytes[..60_000];
    let info = decode::probe_slice(short).expect("probe");
    let decoded = decode(short);
    assert!(!info.estimated);
    assert_eq!(info.frames, Some(decoded.channels[0].len() as u64));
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
    // A FLAC that does not say how long it is: an estimate, flagged, in
    // seconds and in frames alike.
    let info = decode::probe_slice(&fixture("flac/piped-unknown-length.flac")).expect("probe");
    assert!(info.estimated);
    let seconds = info.duration.expect("an estimate");
    assert!(seconds > 0.0);
    assert_eq!(info.frames, Some((seconds * 44_100.0).round() as u64));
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

#[cfg(any(feature = "media", not(feature = "trimmed")))]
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

#[cfg(any(feature = "media", not(feature = "trimmed")))]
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

// The containers come with the media family.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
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

// The containers come with the media family.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
#[test]
fn one_flac_stream_in_two_containers_is_the_same_samples() {
    // `tone-flac.oga` states no MD5; its stream is `flac-only.mka`'s.
    let ogg = decode(&fixture("containers/tone-flac.oga"));
    let matroska = decode(&fixture("containers/flac-only.mka"));
    same_bits(&ogg.channels, &matroska.channels, "tone-flac.oga");
}

// The containers come with the media family.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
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

// The containers come with the media family.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
#[test]
fn mp3_in_matroska_is_the_mp3_s_frames() {
    // The same stream in its own file and in Matroska: the samples of
    // the one are the samples of the other from the codec delay on.
    let alone = decode(&fixture("containers/mp3-only.mka"));
    let laced = decode(&fixture("containers/laced-mp3.mka"));
    same_bits(&laced.channels, &alone.channels, "laced");
}

// The containers come with the media family.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
#[test]
fn codecs_without_a_decoder_are_refused_by_name() {
    for (name, codec) in [
        ("containers/ac3-only.mka", "ac3"),
        ("mp4/h264-ac3.mp4", "ac3"),
        ("ts/eac3.ts", "eac3"),
        ("ts/mpeg2-mp2.ts", "mp2"),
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
}

#[test]
fn mpeg_layer_two_and_later_wma_files_are_refused_by_name_not_as_no_audio() {
    for (name, codec, container, rate, channels) in [
        ("refused/tone.mp2", "mp2", "mp2", 48_000, 2),
        ("refused/tone-mpeg2.mp2", "mp2", "mp2", 24_000, 1),
        ("refused/id3-tone.mp2", "mp2", "mp2", 48_000, 2),
    ] {
        let bytes = fixture(name);
        let error = decode_with(&bytes, Options::default())
            .err()
            .unwrap_or_else(|| panic!("{name} decoded"));
        assert_eq!(error.code(), "codec-unsupported", "{name}: {error}");
        assert_eq!(error.codec(), Some(codec), "{name}");
        // Described all the same, from the header.
        let info = decode::probe_slice(&bytes).expect("probe");
        let described = (
            info.container,
            info.codec.as_str(),
            info.sample_rate,
            info.channels,
            info.decodable,
            info.bits,
        );
        assert_eq!(
            described,
            (container, codec, rate, channels, false, None),
            "{name}"
        );
        let seconds = info
            .duration
            .unwrap_or_else(|| panic!("{name}: no duration"));
        assert!((seconds - 0.3).abs() < 0.1, "{name}: {seconds} s");
        assert!(info.frames.is_some(), "{name}");
    }
    // The WMA ffmpeg does not write, named by the stream's format tag in
    // the Stream Properties Object (its type-specific data, 78 bytes in).
    let wma = fixture("refused/tone-v2.wma");
    let stream_properties = [
        0x91, 0x07, 0xDC, 0xB7, 0xB7, 0xA9, 0xCF, 0x11, 0x8E, 0xE6, 0x00, 0xC0, 0x0C, 0x20, 0x53,
        0x65,
    ];
    let object = wma
        .windows(16)
        .position(|window| window == stream_properties)
        .expect("a Stream Properties Object");
    let tag_at = object + 78;
    assert_eq!(wma[tag_at..tag_at + 2], [0x61, 0x01], "WMA 2's tag");
    for (tag, codec, words) in [
        (0x0162, "wma", "Windows Media Audio 9 Professional"),
        (0x0163, "wma", "Windows Media Audio 9 Lossless"),
        (0x000A, "wma", "Windows Media Audio 9 Voice"),
        (0x0055, "asf", "ASF"),
    ] {
        let mut bytes = wma.clone();
        bytes[tag_at..tag_at + 2].copy_from_slice(&u16::to_le_bytes(tag));
        let error = decode_with(&bytes, Options::default())
            .err()
            .expect("refused");
        assert_eq!(error.code(), "codec-unsupported", "{tag:#06x}: {error}");
        assert_eq!(error.codec(), Some(codec), "{tag:#06x}");
        let info = decode::probe_slice(&bytes).expect("probe");
        assert_eq!((info.codec.as_str(), info.container), (codec, "asf"));
        assert_eq!((info.sample_rate, info.decodable), (48_000, false));
        assert!(error.to_string().contains(words), "{tag:#06x}: {error}");
    }
    // Without the wma family, Windows Media Audio 2 is refused likewise,
    // and the message says what would decode it.
    #[cfg(all(feature = "trimmed", not(feature = "wma")))]
    {
        let error = decode_with(&wma, Options::default())
            .err()
            .expect("refused");
        assert_eq!(error.code(), "codec-unsupported", "{error}");
        assert_eq!(error.codec(), Some("wma"));
        assert!(
            error
                .to_string()
                .contains("Windows Media Audio 2 (WMA) is not decoded in this build: it comes with the wma family"),
            "{error}"
        );
        let info = decode::probe_slice(&wma).expect("probe");
        assert_eq!((info.codec.as_str(), info.container), ("wma", "asf"));
        assert_eq!((info.sample_rate, info.decodable), (48_000, false));
    }
    // A Layer II frame or two in noise is not taken for a file of them.
    let mut noise: Vec<u8> = (0..4096u32).map(|index| (index * 7 % 251) as u8).collect();
    noise[100..104].copy_from_slice(&[0xFF, 0xFD, 0x84, 0x04]);
    let error = decode_with(&noise, Options::default())
        .err()
        .expect("refused");
    assert_eq!(error.code(), "not-audio", "{error}");
}

/// What every fixture that is audio says of itself: a bit depth only
/// for the codecs that keep the source's (PCM, FLAC, ALAC), and frames
/// and seconds both or neither.
#[test]
fn a_description_has_a_depth_only_for_lossless_codecs_and_frames_with_its_seconds() {
    let mut described = 0;
    for set in [
        "wav",
        "aiff",
        "flac",
        "mp3/lame",
        "aac",
        "alac",
        "vorbis",
        "opus",
        "wma",
        "containers",
        "mp4",
        "ts",
        "refused",
    ] {
        for name in listing(set, &[""]) {
            let Ok(info) = decode::probe_slice(&fixture(&name)) else {
                continue;
            };
            described += 1;
            let lossless = matches!(info.codec.as_str(), "pcm" | "flac" | "alac");
            assert_eq!(info.bits.is_some(), lossless, "{name}: {info:?}");
            assert_eq!(
                info.frames.is_some(),
                info.duration.is_some(),
                "{name}: {info:?}"
            );
            if let (Some(frames), Some(seconds)) = (info.frames, info.duration) {
                let rate = f64::from(info.sample_rate);
                assert!(
                    (frames as f64 - seconds * rate).abs() <= 1.0,
                    "{name}: {info:?}"
                );
            }
        }
    }
    // Without the media family the container fixtures are not read.
    let least = if cfg!(any(feature = "media", not(feature = "trimmed"))) {
        100
    } else {
        80
    };
    assert!(described > least, "only {described} files described");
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
    for set in [
        "hostile",
        "wav",
        "aiff",
        "flac",
        "containers",
        "mp4",
        "ts",
        "aac",
        "alac",
        "opus",
        "vorbis",
    ] {
        files.extend(listing(set, &[""]));
    }
    files.extend(mp3s());
    for name in files {
        let reference = [".txt", ".pcm", ".ref"];
        if reference.iter().any(|extension| name.ends_with(extension)) {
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

/// AAC, ALAC, Vorbis and Opus, in their own files and in the
/// containers: each fixture decodes to what `sublime convert` writes of
/// it as WAV (AAC once rounded to the 16 bits the conversion writes,
/// ALAC, Vorbis and Opus bit for bit), and a span is those frames of
/// the whole.
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
mod codecs {
    use super::*;
    use sublime::converter::{ConvertOptions, Input};
    use sublime::event::{CollectingSink, Context, amend_bytes};

    /// What the command line writes converting `bytes` of format `from`
    /// into WAV, read back as planar samples at full scale.
    fn converted(bytes: &[u8], from: &str) -> (Collect, Vec<Vec<f32>>) {
        let known = sublime::registry::all_formats();
        let from = sublime::format::find_by_id(from, &known).expect("from");
        let to = sublime::format::find_by_id("wav", &known).expect("to");
        let plan = sublime::registry::plan(from, to, &Default::default(), false)
            .unwrap_or_else(|_| panic!("no path from {} to wav", from.id));
        let options = ConvertOptions::default();
        let mut input = bytes.to_vec();
        for hop in &plan.hops {
            let mut sink = CollectingSink::new();
            let mut context = Context::new(&mut sink, &options);
            let mut cursor = Cursor::new(input);
            let mut output = Vec::new();
            hop.converter
                .convert(Input::Rewindable(&mut cursor), &mut output, &mut context)
                .unwrap_or_else(|error| panic!("{} converts: {error}", from.id));
            let amendments = std::mem::take(&mut context.amendments);
            amend_bytes(&mut output, &amendments);
            input = output;
        }
        reference(AudioFormat::Wav, &input)
    }

    /// Samples rounded to 16 bits as the AAC conversion rounds them.
    fn sixteen(channels: &[Vec<f32>]) -> Vec<i32> {
        let frames = channels.first().map_or(0, Vec::len);
        let mut interleaved = Vec::with_capacity(frames * channels.len());
        for frame in 0..frames {
            for channel in channels {
                let sample = (channel[frame] * 32768.0)
                    .round_ties_even()
                    .clamp(-32768.0, 32767.0);
                interleaved.push(sample as i32);
            }
        }
        interleaved
    }

    /// How a span of a codec's decoding compares with the same frames
    /// of the whole.
    #[derive(Clone, Copy)]
    enum Agreement {
        /// Bit for bit: packets stand alone, or the reading decodes from
        /// the start.
        Exact,
        /// The same but for AAC's perceptual noise substitution, whose
        /// generator runs through the whole stream: after a seek its
        /// noise is another draw of the same spectrum. The frames are
        /// still those of the whole: what differs is noise a few
        /// hundredths of the signal (this share of its power's root, at
        /// most), where the span a frame off differs by far more.
        Noise(f64),
    }

    /// The root of the power of `left` less `right` over that of
    /// `right`, with `right` read `shift` frames early.
    fn relative_difference(left: &[Vec<f32>], right: &[Vec<f32>], shift: usize) -> f64 {
        let mut difference = 0f64;
        let mut power = 0f64;
        for (left, right) in left.iter().zip(right) {
            for index in shift..left.len().min(right.len()) {
                let wanted = f64::from(right[index - shift]);
                difference += (f64::from(left[index]) - wanted).powi(2);
                power += wanted.powi(2);
            }
        }
        (difference / power.max(f64::MIN_POSITIVE)).sqrt()
    }

    /// Spans of `bytes` against the whole: their frames, where they
    /// start, and their samples as `agreement` says.
    fn spans_agree(name: &str, bytes: &[u8], agreement: Agreement) {
        let whole = decode(bytes);
        let frames = whole.channels[0].len();
        assert!(frames > 2048, "{name}: {frames}");
        let rate = f64::from(whole.info.sample_rate);
        for (from, to) in [
            (frames / 3, Some(frames * 2 / 3)),
            (frames - 100, None),
            (1024 * 5 + 7, Some(1024 * 9)),
            (3, Some(4)),
        ] {
            let options = span(from as f64 / rate, to.map(|to| to as f64 / rate));
            let decoded = decode_with(bytes, options).unwrap_or_else(|error| {
                panic!("{name} {from}..{to:?}: {error}");
            });
            assert_eq!(decoded.starts.first(), Some(&(from as u64)), "{name}");
            let want = cut(&whole.channels, from, to.unwrap_or(frames));
            let label = format!("{name} {from}..{to:?}");
            match agreement {
                Agreement::Exact => same_bits(&decoded.channels, &want, &label),
                Agreement::Noise(most) => {
                    let aligned = relative_difference(&decoded.channels, &want, 0);
                    let early = relative_difference(&decoded.channels, &want, 1);
                    println!("{label}: {aligned:.4} (a frame off: {early:.4})");
                    if want[0].len() > 1000 {
                        assert!(aligned <= most, "{label}: {aligned}");
                        assert!(aligned < early, "{label}: {aligned} {early}");
                    }
                }
            }
        }
    }

    #[test]
    fn every_adts_file_decodes_to_what_the_conversion_writes() {
        let names = listing("aac", &[".aac"]);
        assert!(names.len() >= 9, "{names:?}");
        for name in names {
            let bytes = fixture(&name);
            let (collect, _) = converted(&bytes, "aac");
            let spec = collect.spec.expect("spec");
            for options in [Options::default(), awkward()] {
                let decoded = decode_with(&bytes, options).unwrap_or_else(|error| {
                    panic!("{name}: {error}");
                });
                assert_eq!(decoded.info.container, "aac", "{name}");
                assert_eq!(decoded.info.codec, "aac", "{name}");
                assert_eq!(decoded.info.channels, spec.channels, "{name}");
                assert_eq!(decoded.info.sample_rate, spec.sample_rate, "{name}");
                // A short file's frames are counted: its length is
                // exact, what the decoding gives.
                assert!(!decoded.info.estimated, "{name}");
                let length = decoded.channels[0].len() as u64;
                assert_eq!(decoded.info.frames, Some(length), "{name}");
                assert_eq!(sixteen(&decoded.channels), collect.ints, "{name}");
            }
        }
    }

    #[test]
    fn adts_whose_channels_a_program_configuration_arranges_decodes() {
        // ffmpeg's encoder, four channels (quad): no numbered
        // configuration says front pair and back pair, so the ADTS
        // headers state 0 and each frame starts with the arrangement.
        let name = "aac/pce-96-44-quad.aac";
        let bytes = fixture(name);
        let configuration = ((bytes[2] & 1) << 2) | (bytes[3] >> 6);
        assert_eq!(configuration, 0);
        let info = decode::probe_slice(&bytes).expect("probe");
        assert!(info.decodable, "{info:?}");
        assert_eq!((info.channels, info.sample_rate), (4, 44_100));
        let (collect, _) = converted(&bytes, "aac");
        for options in [Options::default(), awkward()] {
            let decoded = decode_with(&bytes, options).expect("decodes");
            assert_eq!(decoded.channels.len(), 4);
            assert_eq!(sixteen(&decoded.channels), collect.ints, "{name}");
        }
        spans_agree(name, &bytes, Agreement::Noise(0.1));
        // A program configuration cut short is damage, not a panic.
        let header = sublime::io::aac::AdtsHeader::parse(&bytes).expect("header");
        let mut short = bytes[..header.payload_start() + 2].to_vec();
        short.extend_from_slice(&bytes[header.frame_bytes..]);
        let _ = decode::probe_slice(&short);
    }

    #[test]
    fn he_aac_decodes_at_twice_its_core_rate() {
        for (name, from, rate, channels) in [
            ("aac/he-48-44-stereo.aac", "aac", 44_100, 2),
            ("aac/he-24-32-mono.aac", "aac", 32_000, 1),
            ("aac/he2-24-48.aac", "aac", 48_000, 2),
            ("aac/he2-32-44.m4a", "m4a", 44_100, 2),
            ("aac/he-64-48-stereo.m4a", "m4a", 48_000, 2),
        ] {
            let bytes = fixture(name);
            let (collect, _) = converted(&bytes, from);
            let decoded = decode(&bytes);
            assert_eq!(sixteen(&decoded.channels), collect.ints, "{name}");
            assert_eq!(decoded.info.sample_rate, rate, "{name}");
            assert_eq!(decoded.info.channels, channels, "{name}");
            assert!(
                decoded.info.warnings.is_empty(),
                "{name}: {:?}",
                decoded.info.warnings
            );
            // A probe says as much before anything is decoded: an ADTS
            // stream's first frame is looked at for it.
            let info = decode::probe_slice(&bytes).expect("probe");
            assert_eq!(
                (info.sample_rate, info.channels),
                (rate, channels),
                "{name}"
            );
            spans_agree(name, &bytes, Agreement::Noise(0.15));
        }
        // The v2 stream in MPEG-TS, whose setup says AAC-LC at the core's
        // rate: the first packet settles it, and the samples are the
        // ADTS file's.
        let carried = decode_with(&fixture("aac/he2-24-48.ts"), awkward()).expect("decodes");
        let alone = decode(&fixture("aac/he2-24-48.aac"));
        assert_eq!(carried.info.container, "mpegts");
        assert_eq!(
            (carried.info.sample_rate, carried.info.channels),
            (48_000, 2)
        );
        same_bits(&carried.channels, &alone.channels, "he2-24-48.ts");
        // Spans of it: the first packet primes the decoder before the
        // seek, as in the ADTS file.
        spans_agree(
            "aac/he2-24-48.ts",
            &fixture("aac/he2-24-48.ts"),
            Agreement::Noise(0.15),
        );
    }

    #[test]
    fn every_m4a_decodes_to_what_the_conversion_writes() {
        let mut names = listing("aac", &[".m4a"]);
        names.extend(listing("alac", &[".m4a"]));
        names.push("mp4/aac-tags-cover.m4a".to_string());
        names.push("mp4/alac.m4a".to_string());
        for name in names {
            let bytes = fixture(&name);
            let (collect, planar) = converted(&bytes, "m4a");
            let spec = collect.spec.expect("spec");
            let alac = name.starts_with("alac/") || name.ends_with("alac.m4a");
            for options in [Options::default(), awkward()] {
                let decoded = decode_with(&bytes, options).unwrap_or_else(|error| {
                    panic!("{name}: {error}");
                });
                assert_eq!(decoded.info.container, "mp4", "{name}");
                assert_eq!(decoded.info.channels, spec.channels, "{name}");
                assert_eq!(decoded.info.sample_rate, spec.sample_rate, "{name}");
                assert_eq!(
                    decoded.info.frames,
                    Some(decoded.channels[0].len() as u64),
                    "{name}"
                );
                if alac {
                    assert_eq!(decoded.info.codec, "alac", "{name}");
                    same_bits(&decoded.channels, &planar, &name);
                } else {
                    assert_eq!(decoded.info.codec, "aac", "{name}");
                    assert_eq!(sixteen(&decoded.channels), collect.ints, "{name}");
                }
            }
        }
    }

    #[test]
    fn every_vorbis_and_opus_file_decodes_to_what_the_conversion_writes() {
        let mut names = listing("vorbis", &[".ogg"]);
        names.extend(listing("opus", &[".opus", ".webm"]));
        for extra in [
            "containers/tone.opus",
            "containers/tone-vorbis.ogg",
            "containers/opusenc.opus",
            "containers/trimmed-end.opus",
            "containers/opus-only.webm",
            "containers/vp9-vorbis.webm",
            "containers/mkvmerge-vp9-vorbis.mkv",
            "containers/av1-opus.webm",
        ] {
            names.push(extra.to_string());
        }
        for name in names {
            let bytes = fixture(&name);
            let from = match name.rsplit('.').next() {
                Some("ogg") => "ogg",
                Some("opus") => "opus",
                Some("webm") => "webm",
                _ => "mkv",
            };
            let (collect, planar) = converted(&bytes, from);
            let spec = collect.spec.expect("spec");
            let opus = name.contains("opus");
            for options in [Options::default(), awkward()] {
                let decoded = decode_with(&bytes, options).unwrap_or_else(|error| {
                    panic!("{name}: {error}");
                });
                let codec = if opus { "opus" } else { "vorbis" };
                assert_eq!(decoded.info.codec, codec, "{name}");
                assert_eq!(decoded.info.channels, spec.channels, "{name}");
                assert_eq!(decoded.info.sample_rate, spec.sample_rate, "{name}");
                same_bits(&decoded.channels, &planar, &name);
            }
        }
        // An Ogg file's length is its last page's position less the
        // pre-skip, exactly.
        let bytes = fixture("containers/tone.opus");
        let info = decode::probe_slice(&bytes).expect("probe");
        let decoded = decode(&bytes);
        assert_eq!(info.frames, Some(decoded.channels[0].len() as u64));
        assert!(
            info.duration
                .is_some_and(|seconds| (seconds - 2.0).abs() < 0.05),
            "{info:?}"
        );
    }

    #[test]
    fn aac_and_alac_in_matroska_and_mpeg_ts_decode() {
        // The same streams copied into Matroska by the stream copy: the
        // samples of the M4A's, the edit list become a codec delay.
        for name in [
            "aac/lc-96-44.m4a",
            "aac/he-64-48-stereo.m4a",
            "alac/24-48-stereo.m4a",
            "alac/16-44-mono.m4a",
        ] {
            let bytes = fixture(name);
            let known = sublime::registry::all_formats();
            let from = sublime::format::find_by_id("m4a", &known).expect("m4a");
            let to = sublime::format::find_by_id("mkv", &known).expect("mkv");
            let plan = sublime::registry::plan(from, to, &Default::default(), false).expect("plan");
            let options = ConvertOptions::default();
            let mut sink = CollectingSink::new();
            let mut context = Context::new(&mut sink, &options);
            let mut output = Vec::new();
            plan.hops[0]
                .converter
                .convert(
                    Input::Rewindable(&mut Cursor::new(bytes.clone())),
                    &mut output,
                    &mut context,
                )
                .expect("copies");
            let amendments = std::mem::take(&mut context.amendments);
            amend_bytes(&mut output, &amendments);
            let alone = decode(&bytes);
            let carried = decode(&output);
            assert_eq!(carried.info.container, "matroska", "{name}");
            assert_eq!(carried.info.codec, alone.info.codec, "{name}");
            let frames = alone.channels[0].len();
            // Matroska keeps times to the millisecond: the end may be a
            // packet's padding long.
            let shared = frames.min(carried.channels[0].len());
            assert!(carried.channels[0].len() + 2048 >= frames, "{name}");
            same_bits(
                &cut(&carried.channels, 0, shared),
                &cut(&alone.channels, 0, shared),
                name,
            );
            let agreement = if name.starts_with("alac") {
                Agreement::Exact
            } else {
                Agreement::Noise(0.1)
            };
            spans_agree(&format!("{name} in mkv"), &output, agreement);
        }
        for name in [
            "containers/h264-aac-srt.mkv",
            "mp4/h264-aac.mp4",
            "mp4/h264-aac-fragmented.mp4",
            "ts/aac.ts",
            "ts/h264-aac.ts",
        ] {
            let bytes = fixture(name);
            let decoded = decode_with(&bytes, awkward()).unwrap_or_else(|error| {
                panic!("{name}: {error}");
            });
            assert_eq!(decoded.info.codec, "aac", "{name}");
            assert!(decoded.channels[0].len() > 4096, "{name}");
            let whole = decode(&bytes);
            same_bits(&decoded.channels, &whole.channels, name);
            spans_agree(name, &bytes, Agreement::Noise(0.1));
        }
    }

    /// A Matroska file's Duration (milliseconds, counting the last
    /// block whole) times the rate is not the frames its packets decode
    /// to: an hour of ffmpeg's AAC said 158,761,014 and decoded to
    /// 158,760,960. The probe says so: its frames are an estimate.
    #[test]
    fn a_matroska_duration_is_an_estimate() {
        for name in [
            "aac/ffmpeg-32-44-mono.mka",
            "containers/h264-aac-srt.mkv",
            "containers/mp3-only.mka",
            "containers/opus-only.webm",
        ] {
            let bytes = fixture(name);
            let probed = decode::probe_slice(&bytes).expect("probe");
            let decoded = decode(&bytes);
            assert_eq!(probed.container, "matroska", "{name}");
            assert!(probed.estimated, "{name}: {probed:?}");
            let frames = decoded.channels[0].len() as u64;
            let stated = probed.frames.expect("frames");
            // Within a packet of what is decoded.
            assert!(stated.abs_diff(frames) <= 2048, "{name}: {stated} {frames}");
            assert!(decoded.info.estimated, "{name}");
        }
        // ffmpeg's: the Duration and the packets disagree.
        let bytes = fixture("aac/ffmpeg-32-44-mono.mka");
        let probed = decode::probe_slice(&bytes).expect("probe");
        assert_ne!(probed.frames, Some(decode(&bytes).channels[0].len() as u64));
        // A FLAC track states its length: exact.
        let probed = decode::probe_slice(&fixture("containers/flac-only.mka")).expect("probe");
        assert!(!probed.estimated);
    }

    #[test]
    fn a_span_of_each_codec_is_those_frames_of_the_whole() {
        for (name, agreement) in [
            ("aac/lc-128-44-stereo.aac", Agreement::Noise(0.1)),
            ("aac/lc-320-48-surround.aac", Agreement::Noise(0.1)),
            ("aac/lc-96-44.m4a", Agreement::Noise(0.1)),
            ("alac/24-48-stereo.m4a", Agreement::Exact),
            ("alac/16-96-8ch.m4a", Agreement::Exact),
            ("vorbis/stereo-44k-q5.ogg", Agreement::Exact),
            ("vorbis/surround-48k-q3.ogg", Agreement::Exact),
            ("opus/celt-stereo.opus", Agreement::Exact),
            ("opus/silk-stereo.opus", Agreement::Exact),
            ("opus/hybrid-stereo.opus", Agreement::Exact),
            ("opus/ffmpeg-stereo.webm", Agreement::Exact),
            ("opus/hybrid-10ms.opus", Agreement::Exact),
            ("opus/celt-2.5ms.opus", Agreement::Exact),
            ("opus/surround-5.1.opus", Agreement::Exact),
        ] {
            spans_agree(name, &fixture(name), agreement);
        }
    }

    /// Runs the conversion's plan from `from` to `to` on `bytes` with
    /// `options`: the output and what it reported.
    fn convert_with(
        bytes: &[u8],
        from: &str,
        to: &str,
        options: &ConvertOptions,
    ) -> Result<(Vec<u8>, Vec<String>), String> {
        let known = sublime::registry::all_formats();
        let from = sublime::format::find_by_id(from, &known).expect("from");
        let to = sublime::format::find_by_id(to, &known).expect("to");
        let plan = sublime::registry::plan(from, to, &Default::default(), false)
            .map_err(|_| format!("no path from {} to {}", from.id, to.id))?;
        let mut input = bytes.to_vec();
        let mut said = Vec::new();
        for hop in &plan.hops {
            let mut sink = CollectingSink::new();
            let mut context = Context::new(&mut sink, options);
            let mut cursor = Cursor::new(input);
            let mut output = Vec::new();
            hop.converter
                .convert(Input::Rewindable(&mut cursor), &mut output, &mut context)
                .map_err(|error| error.to_string())?;
            let amendments = std::mem::take(&mut context.amendments);
            amend_bytes(&mut output, &amendments);
            drop(context);
            said.extend(sink.events().iter().map(|event| format!("{event:?}")));
            input = output;
        }
        Ok((input, said))
    }

    /// The command line's sound out of every container agrees with
    /// what `decodeAudio` decodes of the same file: AAC and MP3 once
    /// rounded to the 16 bits the conversion writes, the rest bit for
    /// bit. The pairs are direct: no copy is planned on the way.
    #[test]
    fn every_container_s_sound_converts_to_what_decode_audio_decodes() {
        for (name, from, codec) in [
            ("mp4/h264-aac.mp4", "mp4", "aac"),
            ("mp4/h264-aac-fragmented.mp4", "mp4", "aac"),
            ("mp4/hevc-aac.mp4", "mp4", "aac"),
            ("mp4/h264-aac.mov", "mov", "aac"),
            ("mp4/phone.3gp", "3gp", "aac"),
            ("mp4/h264-mp3.mp4", "mp4", "mp3"),
            ("mp4/h264-pcm.mov", "mov", "pcm"),
            ("mp4/pcm24be.mov", "mov", "pcm"),
            ("mp4/flac.mp4", "mp4", "flac"),
            ("mp4/av1-opus.mp4", "mp4", "opus"),
            ("mp4/vp9-opus.mp4", "mp4", "opus"),
            ("containers/h264-aac-srt.mkv", "mkv", "aac"),
            ("containers/zlib-h264-aac.mkv", "mkv", "aac"),
            ("containers/mp3-only.mka", "mkv", "mp3"),
            ("containers/hevc-flac.mkv", "mkv", "flac"),
            ("ts/aac.ts", "ts", "aac"),
            ("ts/h264-aac.ts", "ts", "aac"),
            ("ts/h264-bframes-mp3.ts", "ts", "mp3"),
        ] {
            let bytes = fixture(name);
            let known = sublime::registry::all_formats();
            let source = sublime::format::find_by_id(from, &known).expect("from");
            for to in ["wav", "aiff", "flac", "mp3"] {
                let target = sublime::format::find_by_id(to, &known).expect("to");
                let plan = sublime::registry::plan(source, target, &Default::default(), false)
                    .unwrap_or_else(|_| panic!("{name}: no path to {to}"));
                assert_eq!(plan.hops.len(), 1, "{name} -> {to}");
            }
            let (collect, planar) = converted(&bytes, from);
            let decoded = decode(&bytes);
            assert_eq!(decoded.info.codec, codec, "{name}");
            let spec = collect.spec.expect("spec");
            assert_eq!(spec.channels, decoded.info.channels, "{name}");
            assert_eq!(spec.sample_rate, decoded.info.sample_rate, "{name}");
            match codec {
                "aac" => assert_eq!(sixteen(&decoded.channels), collect.ints, "{name}"),
                "mp3" => assert_eq!(rounded(&decoded.channels), collect.ints, "{name}"),
                _ => same_bits(&decoded.channels, &planar, name),
            }
        }
    }

    /// Into FLAC, a FLAC track is copied as it is (the stream copy's
    /// pair stands aside for this one, and is handed the file), and
    /// AAC out of an MP4 with video is decoded.
    #[test]
    fn into_flac_a_flac_track_is_copied_and_the_rest_decoded() {
        let options = ConvertOptions::default();
        let bytes = fixture("mp4/flac.mp4");
        let (flac, _) = convert_with(&bytes, "mp4", "flac", &options).expect("converts");
        let (_, copied) = reference(AudioFormat::Flac, &flac);
        same_bits(&copied, &decode(&bytes).channels, "flac.mp4");
        let bytes = fixture("mp4/h264-aac.mp4");
        let (flac, said) = convert_with(&bytes, "mp4", "flac", &options).expect("converts");
        let (collect, _) = reference(AudioFormat::Flac, &flac);
        assert_eq!(sixteen(&decode(&bytes).channels), collect.ints);
        assert!(
            said.iter().any(|event| event.contains("video track")),
            "{said:?}"
        );
    }

    /// `--audio-track` picks the track decoded, in MP4 as in Matroska;
    /// one past the last is refused by name; a cut is the frames of the
    /// whole.
    #[test]
    fn the_audio_track_and_a_cut_are_honoured() {
        let bytes = fixture("mp4/two-audio.mp4");
        let first = decode(&bytes);
        let second = decode_with(
            &bytes,
            Options {
                track: Some(2),
                ..Options::default()
            },
        )
        .expect("the second track");
        let mut options = ConvertOptions::default();
        options.copy.audio_track = Some(2);
        let (wav, _) = convert_with(&bytes, "mp4", "wav", &options).expect("converts");
        let (collect, planar) = reference(AudioFormat::Wav, &wav);
        if second.info.codec == "aac" {
            assert_eq!(sixteen(&second.channels), collect.ints);
        } else {
            same_bits(&second.channels, &planar, "the second track");
        }
        assert_ne!(first.channels, second.channels);
        options.copy.audio_track = Some(9);
        let refused = convert_with(&bytes, "mp4", "wav", &options).expect_err("no ninth");
        assert!(refused.contains("--audio-track 9"), "{refused}");
        let refused = decode_with(
            &bytes,
            Options {
                track: Some(9),
                ..Options::default()
            },
        );
        assert!(matches!(refused, Err(DecodeError::RangeInvalid(_))));
        // A cut, in microseconds on the command line.
        let bytes = fixture("ts/aac.ts");
        let whole = decode(&bytes);
        let rate = f64::from(whole.info.sample_rate);
        let mut options = ConvertOptions::default();
        options.copy.start = Some(250_000);
        options.copy.end = Some(750_000);
        let (wav, _) = convert_with(&bytes, "ts", "wav", &options).expect("converts");
        let (collect, _) = reference(AudioFormat::Wav, &wav);
        let span = decode_with(&bytes, span(0.25, Some(0.75))).expect("span");
        assert_eq!(sixteen(&span.channels), collect.ints);
        let channels = usize::from(whole.info.channels);
        assert_eq!(collect.ints.len() / channels, (0.5 * rate).round() as usize);
    }

    /// An Ogg file with every page's serial number set to `serial`, its
    /// checksums made again: a link to chain after another.
    fn reserialed(bytes: &[u8], serial: u32) -> Vec<u8> {
        let mut out = bytes.to_vec();
        let mut at = 0;
        while at + 27 <= out.len() {
            assert_eq!(&out[at..at + 4], b"OggS");
            let segments = usize::from(out[at + 26]);
            let body: usize = out[at + 27..at + 27 + segments]
                .iter()
                .map(|size| usize::from(*size))
                .sum();
            let end = at + 27 + segments + body;
            out[at + 14..at + 18].copy_from_slice(&serial.to_le_bytes());
            let checksum = sublime::io::ogg::page::page_crc(&out[at..end]);
            out[at + 22..at + 26].copy_from_slice(&checksum.to_le_bytes());
            at = end;
        }
        out
    }

    /// Two files end to end, the second's serial another: a chain.
    fn chained(first: &str, second: &str) -> Vec<u8> {
        let mut bytes = fixture(first);
        bytes.extend(reserialed(&fixture(second), 0x5EC0_17D5));
        bytes
    }

    fn joined(first: &[Vec<f32>], second: &[Vec<f32>]) -> Vec<Vec<f32>> {
        first
            .iter()
            .zip(second)
            .map(|(left, right)| left.iter().chain(right).copied().collect())
            .collect()
    }

    /// A chained Ogg file decodes link by link, as libvorbis and
    /// opusfile decode it: each link's headers make its decoder again,
    /// each link's own start (Opus's pre-skip) and end are cut, so the
    /// chain is its links' samples one after the other. Its length is
    /// not known ahead (the last page counts from the last link's
    /// start).
    #[test]
    fn a_chained_ogg_file_decodes_link_by_link() {
        for (first, second) in [
            // Vorbis of two qualities: other codebooks, one rate.
            ("vorbis/stereo-44k-q5.ogg", "vorbis/stereo-44k-q-1.ogg"),
            ("opus/celt-stereo.opus", "opus/silk-stereo.opus"),
            ("opus/hybrid-stereo.opus", "opus/celt-stereo.opus"),
        ] {
            let bytes = chained(first, second);
            let want = joined(
                &decode(&fixture(first)).channels,
                &decode(&fixture(second)).channels,
            );
            let label = format!("{first} + {second}");
            // The command line's conversion decodes it the same.
            let (_, planar) = converted(&bytes, "ogg");
            same_bits(&planar, &want, &label);
            for options in [Options::default(), awkward()] {
                let decoded = decode_with(&bytes, options).expect("decodes");
                assert_eq!(decoded.info.frames, None, "{label}");
                same_bits(&decoded.channels, &want, &label);
            }
            // A span across the links is those frames of the chain.
            let rate = f64::from(decode(&bytes).info.sample_rate);
            let frames = want[0].len();
            let (from, to) = (frames / 3, frames * 2 / 3);
            let options = span(from as f64 / rate, Some(to as f64 / rate));
            let decoded = decode_with(&bytes, options).expect("span");
            same_bits(&decoded.channels, &cut(&want, from, to), &label);
        }
        // Another rate: the chain is decoded to where it changes, and
        // says so.
        let bytes = chained("vorbis/stereo-44k-q5.ogg", "vorbis/stereo-48k-q9.ogg");
        let decoded = decode(&bytes);
        let first = decode(&fixture("vorbis/stereo-44k-q5.ogg"));
        same_bits(&decoded.channels, &first.channels, "a rate changed");
        assert!(
            decoded
                .info
                .warnings
                .iter()
                .any(|warning| warning.contains("chained")),
            "{:?}",
            decoded.info.warnings
        );
    }

    /// A Vorbis stream whose first page's position is less than its
    /// packets decode to starts that much later, as libvorbis cuts it:
    /// oggdec writes 26,360 frames of this file, the fixture's 26,460
    /// less the 100 its first page says to cut (`vorbis-cut/start-100
    /// .ogg`: `stereo-44k-q5.ogg` with its first page holding two
    /// packets and every position 100 less).
    #[test]
    fn a_vorbis_stream_s_first_page_cuts_its_start() {
        let bytes = fixture("vorbis-cut/start-100.ogg");
        let whole = decode(&fixture("vorbis/stereo-44k-q5.ogg"));
        let frames = whole.channels[0].len();
        assert_eq!(frames, 26_460);
        for options in [Options::default(), awkward()] {
            let decoded = decode_with(&bytes, options).expect("decodes");
            assert_eq!(decoded.info.frames, Some(26_360));
            same_bits(
                &decoded.channels,
                &cut(&whole.channels, 100, frames),
                "start-trim-100",
            );
        }
        spans_agree("start-trim-100", &bytes, Agreement::Exact);
        let (_, planar) = converted(&bytes, "ogg");
        same_bits(&planar, &cut(&whole.channels, 100, frames), "converted");
    }

    #[test]
    fn opus_counts_from_its_pre_skip_at_48_khz() {
        let bytes = fixture("containers/tone.opus");
        let info = decode::probe_slice(&bytes).expect("probe");
        assert_eq!((info.container, info.codec.as_str()), ("ogg", "opus"));
        assert_eq!(info.sample_rate, 48_000);
        // The span from the start is the conversion's first frames: the
        // pre-skip is dropped once.
        let (_, planar) = converted(&bytes, "opus");
        let first = decode_with(&bytes, span(0.0, Some(0.25))).expect("decodes");
        same_bits(
            &first.channels,
            &cut(&planar, 0, 12_000),
            "the first quarter second",
        );
        // Opus in MP4: its `dOps` read as the `OpusHead` it stands for.
        for name in ["mp4/av1-opus.mp4", "mp4/vp9-opus.mp4"] {
            let bytes = fixture(name);
            let decoded = decode_with(&bytes, awkward()).unwrap_or_else(|error| {
                panic!("{name}: {error}");
            });
            assert_eq!(decoded.info.codec, "opus", "{name}");
            assert_eq!(decoded.info.sample_rate, 48_000, "{name}");
            assert!(decoded.channels[0].len() > 4800, "{name}");
            spans_agree(name, &bytes, Agreement::Exact);
        }
    }
}
