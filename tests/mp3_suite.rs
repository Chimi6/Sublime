//! The MP3 decoder against the conformance streams of ISO/IEC 11172-4
//! and 13818-4 with the reference decoder's output for each
//! (`tests/fixtures/mp3/conformance`, as minimp3 ships them), and against
//! files LAME wrote with what `lame --decode` makes of them
//! (`tests/fixtures/mp3/lame`, `scripts/gen-mp3-fixtures.sh`).
//!
//! The standard calls a decoder fully accurate when the root mean square
//! of its difference from the reference is under 2^-15 / sqrt(12) of full
//! scale and no sample is further than 2^-14: 0.2887 and 2 in the 16-bit
//! steps these tests count in. The references here are themselves
//! rounded to 16 bits, so a difference of one step is rounding.

#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::{Collect, Metadata, Notes, Source, TagKey};
use sublime::converter::ConvertError;
use sublime::converters::audio::{AudioFormat, read_audio};
use sublime::io::mp3::decode::Decoder;
use sublime::io::mp3::header::Header;
use sublime::io::mp3::{Trim, read_mp3_with};

/// The standard's limit on the root mean square difference, in 16-bit
/// steps.
const ACCURATE: f64 = 0.2887;

fn fixtures(set: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/mp3")
        .join(set)
}

fn bytes_of(set: &str, name: &str) -> Vec<u8> {
    fs::read(fixtures(set).join(name)).unwrap_or_else(|error| panic!("{set}/{name}: {error}"))
}

fn reference(set: &str, name: &str) -> Vec<i32> {
    bytes_of(set, name)
        .chunks_exact(2)
        .map(|pair| i32::from(i16::from_le_bytes([pair[0], pair[1]])))
        .collect()
}

fn decode(bytes: &[u8], trim: Trim) -> (Collect, Notes) {
    let mut collect = Collect::default();
    let mut cursor = Cursor::new(bytes);
    let mut source = Source::seekable(&mut cursor);
    let notes = read_mp3_with(&mut source, &mut collect, trim).expect("an MP3");
    (collect, notes)
}

/// The root mean square and the largest difference between two
/// decodings, over the samples both have.
fn difference(ours: &[i32], theirs: &[i32]) -> (f64, i32) {
    let count = ours.len().min(theirs.len()).max(1);
    let mut squares = 0f64;
    let mut worst = 0;
    for (one, other) in ours.iter().zip(theirs) {
        let apart = (one - other).abs();
        worst = worst.max(apart);
        squares += f64::from(apart) * f64::from(apart);
    }
    ((squares / count as f64).sqrt(), worst)
}

/// Every conformance stream decodes to the reference decoder's samples.
/// `lead` is how many more samples we give at the front: the reference
/// decoder drops a frame whose data starts before the stream does, where
/// we give its silence.
#[test]
fn the_conformance_streams_decode_as_the_reference_does() {
    let streams = [
        ("l3-compl", 0),
        ("l3-si", 0),
        ("l3-si_block", 0),
        ("l3-si_huff", 0),
        ("l3-hecommon", 0),
        ("l3-he_free", 0),
        ("l3-he_48khz", 0),
        ("M2L3_compl24", 0),
        ("M2L3_bitrate_16_all", 0),
    ];
    for (name, lead) in streams {
        let bytes = bytes_of("conformance", &format!("{name}.bit"));
        let theirs = reference("conformance", &format!("{name}.pcm"));
        let (collect, _) = decode(&bytes, Trim::Nothing);
        let ours = &collect.ints[lead..];
        // The reference stops a frame or two before the stream does.
        assert!(ours.len() >= theirs.len(), "{name}: too few samples");
        assert!(
            ours.len() - theirs.len() <= 2304,
            "{name}: too many samples"
        );
        let (rms, worst) = difference(ours, &theirs);
        assert!(worst <= 1, "{name}: a sample is {worst} steps off");
        assert!(rms < ACCURATE, "{name}: root mean square {rms}");
    }
}

/// A stream that changes between mono, stereo, joint stereo (mid/side
/// and intensity) and two channels from frame to frame, decoded a frame
/// at a time as the reference gives it: each frame with its own channels.
#[test]
fn every_channel_mode_decodes_as_the_reference_does() {
    let bytes = bytes_of("conformance", "l3-he_mode.bit");
    let theirs = reference("conformance", "l3-he_mode.pcm");
    let mut decoder = Decoder::new();
    let mut floats = Vec::new();
    let mut at = 0;
    let mut modes = Vec::new();
    while at + 4 <= bytes.len() {
        let header = Header::parse([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
            .expect("a frame header");
        let length = header.frame_bytes().expect("a named bitrate");
        let Some(frame) = bytes.get(at..at + length) else {
            break;
        };
        let mode = (header.mode, header.mode_extension);
        if !modes.contains(&mode) {
            modes.push(mode);
        }
        decoder.decode(&header, frame, &mut floats);
        at += length;
    }
    assert!(modes.len() >= 6, "the stream has every mode: {modes:?}");
    let ours: Vec<i32> = floats.iter().map(|sample| sample.round() as i32).collect();
    assert!(ours.len() >= theirs.len());
    let (rms, worst) = difference(&ours, &theirs);
    assert!(worst <= 1, "a sample is {worst} steps off");
    assert!(rms < ACCURATE, "root mean square {rms}");
}

/// LAME's files decode to what LAME's own decoder gives: the same number
/// of samples (what LAME added around the audio is cut away) and the
/// same samples but for rounding. MPEG-1, MPEG-2 and MPEG-2.5, constant
/// and variable bitrate, free format, with a checksum.
#[test]
fn lames_files_decode_as_lame_decodes_them() {
    let names = [
        "cbr-128-44-joint",
        "cbr-64-48-mono",
        "cbr-320-32-stereo",
        "vbr-v2-44-joint",
        "vbr-v7-44-mono",
        "checked-96-44",
        "free-format-44",
        "mpeg2-22-stereo",
        "mpeg2-24-mono",
        "mpeg2-16-stereo",
        "mpeg25-12-stereo",
        "mpeg25-11-mono",
        "mpeg25-8-mono",
        "tagged",
    ];
    for name in names {
        let bytes = bytes_of("lame", &format!("{name}.mp3"));
        let theirs = reference("lame", &format!("{name}.pcm"));
        let (collect, notes) = decode(&bytes, Trim::Stated);
        assert_eq!(notes, Notes::default(), "{name}");
        // A frame too small for LAME's description has none: nothing
        // says what was added, so nothing is cut, where LAME's decoder
        // still drops what its own filters delay.
        let channels = usize::from(collect.spec.expect("a stream").channels);
        let undescribed = ["mpeg2-16-stereo", "mpeg25-8-mono"].contains(&name);
        let lead = if undescribed { 529 * channels } else { 0 };
        let ours = &collect.ints[lead..];
        assert_eq!(ours.len(), theirs.len(), "{name}: samples");
        let (rms, worst) = difference(ours, &theirs);
        assert!(worst <= 1, "{name}: a sample is {worst} steps off");
        assert!(rms < 0.6, "{name}: root mean square {rms}");
        let spec = collect.spec.expect("a stream");
        let frames = (collect.ints.len() / usize::from(spec.channels)) as u64;
        assert_eq!(spec.frames, Some(frames), "{name}: the length is stated");
    }
}

fn read(bytes: &[u8], seekable: bool) -> Result<(Collect, Notes), ConvertError> {
    let mut collect = Collect::default();
    let notes = if seekable {
        let mut cursor = Cursor::new(bytes);
        let mut source = Source::seekable(&mut cursor);
        read_audio(AudioFormat::Mp3, &mut source, &mut collect)?
    } else {
        let mut stream: &[u8] = bytes;
        let mut source = Source::stream(&mut stream);
        read_audio(AudioFormat::Mp3, &mut source, &mut collect)?
    };
    Ok((collect, notes))
}

/// A stream read once gives the samples a file does; only its length is
/// not known beforehand, and the tags at its end are not reached.
#[test]
fn a_stream_decodes_as_a_file_does() {
    for name in [
        "vbr-v2-44-joint",
        "mpeg25-8-mono",
        "tagged",
        "free-format-44",
    ] {
        let bytes = bytes_of("lame", &format!("{name}.mp3"));
        let (file, _) = read(&bytes, true).expect("a file");
        let (stream, _) = read(&bytes, false).expect("a stream");
        assert_eq!(file.ints, stream.ints, "{name}");
        assert!(file.spec.expect("a stream").frames.is_some());
        assert!(stream.spec.expect("a stream").frames.is_none());
    }
}

fn tag<'a>(metadata: &'a Metadata, key: &TagKey) -> Option<&'a str> {
    metadata.first(key)
}

#[test]
fn tags_are_read_from_the_front_and_the_end() {
    let (tagged, _) = read(&bytes_of("lame", "tagged.mp3"), true).expect("a file");
    let metadata = &tagged.metadata;
    assert_eq!(tag(metadata, &TagKey::Title), Some("A Title"));
    assert_eq!(tag(metadata, &TagKey::Artist), Some("An Artist"));
    assert_eq!(tag(metadata, &TagKey::Album), Some("An Album"));
    assert_eq!(tag(metadata, &TagKey::Date), Some("1999"));
    assert_eq!(tag(metadata, &TagKey::Track), Some("7/12"));
    assert_eq!(tag(metadata, &TagKey::Genre), Some("Rock"));
    assert_eq!(tag(metadata, &TagKey::Comment), Some("A comment"));
    assert_eq!(metadata.pictures.len(), 1);
    assert_eq!(metadata.pictures[0].mime, "image/png");
    // A file with nothing but the tags at its end.
    let old = bytes_of("conformance", "l3-nonstandard-id3v1.bit");
    let (collect, _) = read(&old, true).expect("a file");
    assert!(!collect.metadata.tags.is_empty());
    assert_eq!(collect.ints.len(), 1152);
    let ape = bytes_of("conformance", "l3-nonstandard-apetag.bit");
    let (collect, _) = read(&ape, true).expect("a file");
    assert!(!collect.metadata.tags.is_empty(), "{:?}", collect.metadata);
    let both = bytes_of("conformance", "l3-nonstandard-id3v1-apetag.bit");
    let (collect, notes) = read(&both, true).expect("a file");
    assert!(!collect.metadata.tags.is_empty());
    assert_eq!(notes, Notes::default());
    // As a stream the audio is the same and the tags are passed over.
    let (stream, notes) = read(&both, false).expect("a stream");
    assert_eq!(stream.ints, collect.ints);
    assert_eq!(notes, Notes::default());
}

/// Files that are not MP3 audio, or are damaged, are refused or read as
/// far as they go: never a panic.
#[test]
fn damaged_files_are_refused_not_panicked_on() {
    for name in [
        "l3-nonstandard-small.bit",
        "l3-nonstandard-id3v2-only.bit",
        "l3-nonstandard-vbrtag-only.bit",
    ] {
        let bytes = bytes_of("conformance", name);
        assert!(read(&bytes, true).is_err(), "{name}");
        assert!(read(&bytes, false).is_err(), "{name}");
    }
    // A stream whose side information lies about sizes, tables and
    // block types decodes to something.
    for name in [
        "l3-nonstandard-big-iscf.bit",
        "l3-nonstandard-sideinfo-size.bit",
        "l3-nonstandard-vbrtag-oob-read.bit",
    ] {
        let bytes = bytes_of("conformance", name);
        let _ = read(&bytes, true);
        let _ = read(&bytes, false);
    }
    // Cut anywhere, and with any byte changed.
    let whole = bytes_of("lame", "tagged.mp3");
    for length in (0..whole.len()).step_by(7) {
        let _ = read(&whole[..length], true);
        let _ = read(&whole[..length], false);
    }
    let small = bytes_of("lame", "mpeg25-8-mono.mp3");
    let mut state = 0x9E37_79B9u32;
    for _ in 0..600 {
        let mut damaged = small.clone();
        for _ in 0..3 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let at = (state >> 8) as usize % damaged.len();
            damaged[at] ^= (state >> 24) as u8 | 1;
        }
        let _ = read(&damaged, true);
    }
}
