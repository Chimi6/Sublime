//! MP3 files and ADTS streams copied into the containers, not decoded:
//! `.mp3` and `.aac` into Matroska, MP4, MOV and M4A are the file's
//! frames byte for byte, and play to the samples the file plays to, no
//! more and no fewer (ours, and ffmpeg's where it is installed). Cuts
//! play the stretch asked for to the sample; damaged files are copied
//! around the damage, which is said; a stream the copy declines is
//! decoded and held as FLAC. The same copy fed in slices, as the
//! browser's `remux` runs it, writes the same bytes and says the same.
#![cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;

use sublime::audio::decode::{self, Options, Planar};
use sublime::converter::{ConvertError, ConvertOptions, FidelityKind, Input};
use sublime::converters::media::{Container, read_media};
use sublime::converters::sliced::{Progress, Settings, Sliced};
use sublime::event::{Amendment, CollectingSink, Context, Event, amend_bytes};
use sublime::format::Format;
use sublime::io::aac::AdtsHeader;
use sublime::io::isobmff::demux::Mp4Demuxer;
use sublime::io::mp3::header::{Header, read_info};
use sublime::media::options::{AudioCodec, Layout};
use sublime::media::stream::Collect;
use sublime::media::{Data, Demuxer};

const TARGETS: [&str; 4] = ["mkv", "mp4", "mov", "m4a"];

/// LAME's fixtures but the free-format one.
const MP3: [&str; 13] = [
    "cbr-128-44-joint",
    "cbr-320-32-stereo",
    "cbr-64-48-mono",
    "checked-96-44",
    "mpeg2-16-stereo",
    "mpeg2-22-stereo",
    "mpeg2-24-mono",
    "mpeg25-11-mono",
    "mpeg25-12-stereo",
    "mpeg25-8-mono",
    "tagged",
    "vbr-v2-44-joint",
    "vbr-v7-44-mono",
];

/// AAC-LC, with a program configuration, HE-AAC and its second version.
const AAC: [&str; 10] = [
    "fdk-24-16-mono",
    "fdk-96-44-stereo",
    "lc-128-44-stereo",
    "lc-320-48-surround",
    "lc-48-22-mono",
    "lc-96-32-stereo",
    "pce-96-44-quad",
    "he-24-32-mono",
    "he-48-44-stereo",
    "he2-24-48",
];

fn fixture(path: &str) -> Vec<u8> {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path);
    fs::read(&full).unwrap_or_else(|_| panic!("fixture {}", full.display()))
}

/// Every sound file: its name, its format and its bytes.
fn sounds() -> Vec<(String, &'static str, Vec<u8>)> {
    let mp3 = MP3.iter().map(|name| {
        (
            name.to_string(),
            "mp3",
            fixture(&format!("mp3/lame/{name}.mp3")),
        )
    });
    let aac = AAC
        .iter()
        .map(|name| (name.to_string(), "aac", fixture(&format!("aac/{name}.aac"))));
    mp3.chain(aac).collect()
}

fn format(id: &str) -> &'static Format {
    sublime::format::find_by_id(id, &sublime::registry::all_formats()).expect(id)
}

/// What a conversion wrote and said.
#[derive(Debug, PartialEq, Eq)]
struct Converted {
    bytes: Vec<u8>,
    losses: Vec<String>,
    warnings: Vec<String>,
}

/// Converts by the plan the command line takes, which must be one pair;
/// an MP3 into M4A with a copy asked for.
fn try_convert(
    bytes: &[u8],
    from: &str,
    to: &str,
    options: &ConvertOptions,
) -> Result<Converted, ConvertError> {
    let mut options = options.clone();
    if (from, to) == ("mp3", "m4a") {
        options.copy.codec = Some(AudioCodec::Copy);
    }
    let plan = sublime::registry::plan_with(
        format(from),
        format(to),
        &Default::default(),
        options.copy.is_set(),
        &options.copy,
        false,
    )
    .expect("a plan");
    let [hop] = plan.hops.as_slice() else {
        panic!("{from} -> {to} is one pair");
    };
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, &options);
    let mut output = Vec::new();
    let mut cursor = Cursor::new(bytes.to_vec());
    hop.converter
        .convert(Input::Rewindable(&mut cursor), &mut output, &mut context)?;
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    let mut converted = Converted {
        bytes: output,
        losses: Vec::new(),
        warnings: Vec::new(),
    };
    for event in sink.events() {
        match event {
            Event::LossDetected { description, .. } => converted.losses.push(description.clone()),
            Event::Warning { message } => converted.warnings.push(message.clone()),
            _ => {}
        }
    }
    Ok(converted)
}

fn convert(bytes: &[u8], from: &str, to: &str, options: &ConvertOptions) -> Converted {
    try_convert(bytes, from, to, options)
        .unwrap_or_else(|error| panic!("{from} -> {to} converts: {error}"))
}

fn plain() -> ConvertOptions {
    ConvertOptions::default()
}

fn cut(start: Option<f64>, end: Option<f64>) -> ConvertOptions {
    let mut options = plain();
    let microseconds = |seconds: f64| (seconds * 1e6) as u64;
    options.copy.start = start.map(microseconds);
    options.copy.end = end.map(microseconds);
    options
}

/// The frames of a sound file as a container is to hold them: an MP3's
/// but the one that describes the rest, an ADTS stream's access units.
fn frames_of(bytes: &[u8], from: &str) -> Vec<Vec<u8>> {
    let mut at = sublime::io::id3::tag_length(bytes).unwrap_or(0);
    let mut frames = Vec::new();
    while let Some(rest) = bytes.get(at..).filter(|rest| rest.len() > 7) {
        if from == "aac" {
            let Some(header) = AdtsHeader::parse(rest) else {
                break;
            };
            frames.push(rest[header.payload_start()..header.frame_bytes].to_vec());
            at += header.frame_bytes;
            continue;
        }
        let Some(header) = Header::parse(rest[..4].try_into().unwrap()) else {
            break;
        };
        let length = header.frame_bytes().expect("a stated rate");
        let Some(frame) = rest.get(..length) else {
            break;
        };
        if !frames.is_empty() || read_info(&header, frame).is_none() {
            frames.push(frame.to_vec());
        }
        at += length;
    }
    frames
}

/// The packets of the one track of a file, by the stream copies'
/// demuxers.
fn packets_of(bytes: &[u8], container: &str) -> Vec<Vec<u8>> {
    if container == "mkv" {
        let mut collect = Collect::default();
        let mut cursor = Cursor::new(bytes);
        let mut source = sublime::audio::Source::seekable(&mut cursor);
        read_media(Container::Matroska, &mut source, &mut collect).expect("demuxes");
        assert_eq!(collect.header.tracks.len(), 1);
        return collect
            .packets
            .into_iter()
            .map(|packet| packet.data)
            .collect();
    }
    let mut source: &[u8] = bytes;
    let mut demuxer = Mp4Demuxer::open(&mut source).expect("an MP4 file");
    assert_eq!(demuxer.media().tracks.len(), 1);
    let mut found = Vec::new();
    while let Some(packet) = demuxer.next_packet().expect("a packet") {
        found.push(match packet.data {
            Data::Bytes(data) => data,
            Data::Range { offset, length } => {
                bytes[offset as usize..(offset + length) as usize].to_vec()
            }
        });
    }
    found
}

/// Every channel of a decode, by our decoder.
fn decoded(bytes: &[u8], start: Option<f64>, end: Option<f64>) -> Vec<Vec<f32>> {
    let options = Options {
        start,
        end,
        ..Options::default()
    };
    let mut channels: Vec<Vec<f32>> = Vec::new();
    decode::decode_slice(bytes, options, &mut |chunk: &Planar, _| {
        channels.resize(chunk.channels.len(), Vec::new());
        for (all, part) in channels.iter_mut().zip(&chunk.channels) {
            all.extend_from_slice(part);
        }
    })
    .expect("decodes");
    channels
}

fn whole(bytes: &[u8]) -> Vec<Vec<f32>> {
    decoded(bytes, None, None)
}

/// Only the tags QuickTime has no place for are lost, and those of one
/// file.
fn check_losses(made: &Converted, name: &str, to: &str) {
    let expected = if (name, to) == ("tagged", "mov") {
        2
    } else {
        0
    };
    assert_eq!(
        made.losses.len(),
        expected,
        "{name} -> {to}: {:?}",
        made.losses
    );
    assert!(
        made.losses
            .iter()
            .all(|loss| loss.contains("no place in a QuickTime file"))
    );
}

/// How far `ours` is from `expected`, in decibels below it: infinite
/// when they are the same.
fn likeness(ours: &[Vec<f32>], expected: &[Vec<f32>]) -> f64 {
    let pairs = || {
        ours.iter()
            .zip(expected)
            .flat_map(|(ours, expected)| ours.iter().zip(expected))
    };
    let square = |value: f32| f64::from(value) * f64::from(value);
    let error: f64 = pairs().map(|(left, right)| square(left - right)).sum();
    let signal: f64 = pairs().map(|(_, right)| square(*right)).sum();
    if error == 0.0 {
        return f64::INFINITY;
    }
    10.0 * (signal / error).log10()
}

#[test]
fn every_frame_is_copied_and_plays_as_the_file_does() {
    for (name, from, bytes) in sounds() {
        let frames = frames_of(&bytes, from);
        assert!(frames.len() > 5, "{name}");
        let sound = whole(&bytes);
        for to in TARGETS {
            let made = convert(&bytes, from, to, &plain());
            assert!(packets_of(&made.bytes, to) == frames, "{name} -> {to}");
            assert!(whole(&made.bytes) == sound, "{name} -> {to}: the samples");
            check_losses(&made, &name, to);
            let primed = made
                .warnings
                .iter()
                .any(|warning| warning.contains("does not say how many samples of priming"));
            assert_eq!(primed, from == "aac", "{name}: {:?}", made.warnings);
            // Out again: the frames, the samples and the edges come back.
            let back = convert(&made.bytes, to, from, &plain());
            assert!(frames_of(&back.bytes, from) == frames, "{name} by {to}");
            assert!(whole(&back.bytes) == sound, "{name} by {to}: the samples");
        }
        let mut pieces = plain();
        pieces.copy.layout = Some(Layout::Fragmented);
        let made = convert(&bytes, from, "mp4", &pieces);
        assert!(packets_of(&made.bytes, "mp4") == frames, "{name} in pieces");
        assert!(whole(&made.bytes) == sound, "{name} in pieces");
    }
}

/// A cut holds whole frames, a run of the file's, and plays exactly the
/// stretch: what decoding the file over it gives.
#[test]
fn a_cut_plays_the_stretch_to_the_sample() {
    for (name, from, bytes) in sounds() {
        let frames = frames_of(&bytes, from);
        let info = decode::probe_slice(&bytes).unwrap();
        let length = info.frames.unwrap() as f64 / f64::from(info.sample_rate);
        let replicated = name.starts_with("he");
        for (start, end) in [
            (Some(0.0), None),
            (Some(length * 0.3), Some(length * 0.6)),
            (Some(length * 0.51), None),
            (None, Some(length * 0.47)),
            (Some(length * 0.9), Some(length * 2.0)),
        ] {
            let options = cut(start, end);
            let seconds = |time: Option<u64>| time.map(|time| time as f64 / 1e6);
            let copy = &options.copy;
            let expected = decoded(&bytes, seconds(copy.start), seconds(copy.end));
            for to in TARGETS {
                let what = format!("{name} -> {to}, {start:?} to {end:?}");
                let made = convert(&bytes, from, to, &options);
                let part = packets_of(&made.bytes, to);
                assert!(frames.windows(part.len()).any(|run| run == part), "{what}");
                let ours = whole(&made.bytes);
                assert_eq!(ours[0].len(), expected[0].len(), "{what}: the length");
                // AAC's noise is made as it is decoded, from where the
                // decoding starts, and band replication settles over the
                // first frames.
                let least = match (from, replicated) {
                    ("mp3", _) => f64::INFINITY,
                    (_, false) => 20.0,
                    (_, true) => 7.0,
                };
                assert!(likeness(&ours, &expected) >= least, "{what}: the samples");
                let said = made.warnings.iter().any(|warning| {
                    warning.contains("cut at whole") && warning.contains("has a player play")
                });
                assert!(said, "{what}: {:?}", made.warnings);
                check_losses(&made, &name, to);
            }
        }
        for to in TARGETS {
            let past = try_convert(&bytes, from, to, &cut(Some(1e4), None));
            let error = past.expect_err("nothing there").to_string();
            assert!(error.contains("past the end"), "{error}");
        }
    }
}

fn names(from: &str, to: &str) -> Vec<&'static str> {
    let plan = sublime::registry::plan(format(from), format(to), &Default::default(), false);
    plan.map_or(Vec::new(), |plan| {
        plan.hops.iter().map(|hop| hop.name).collect()
    })
}

/// The copies are the plans of their own formats, and no other
/// conversion goes by them.
#[test]
fn the_planner_copies_and_goes_no_other_way_by_it() {
    let copies: Vec<String> = ["mp3", "aac"]
        .iter()
        .flat_map(|from| ["mkv", "mp4", "mov"].map(|to| format!("{from}-to-{to}")))
        .collect();
    for name in &copies {
        let (from, to) = name.split_once("-to-").unwrap();
        assert_eq!(names(from, to), [name.as_str()]);
        let plan = sublime::registry::plan(format(from), format(to), &Default::default(), false)
            .expect("a plan");
        assert_eq!(plan.hops[0].fidelity.kind(), FidelityKind::Conditional);
    }
    let formats = sublime::registry::all_formats();
    for from in &formats {
        for to in &formats {
            let own = format!("{}-to-{}", from.id, to.id);
            for name in names(from.id, to.id) {
                assert!(
                    name == own || !copies.iter().any(|copy| copy == name),
                    "{own} goes by {name}"
                );
            }
        }
    }
    // Neither codec is one a WebM file holds.
    assert!(names("mp3", "webm").is_empty() && names("aac", "webm").is_empty());
}

/// Into M4A an MP3 is encoded as AAC, which is what players take an M4A
/// file to hold, unless a copy is asked for or nothing may be encoded.
#[test]
fn an_mp3_goes_into_m4a_as_the_codec_says() {
    let plan = |codec: Option<AudioCodec>, copying: bool| {
        let mut copy = plain().copy;
        copy.codec = codec;
        let (from, to) = (format("mp3"), format("m4a"));
        sublime::registry::plan_with(from, to, &Default::default(), false, &copy, copying)
            .map(|plan| {
                let kind = plan.worst_fidelity();
                (
                    plan.hops.iter().map(|hop| hop.name).collect::<Vec<_>>(),
                    kind,
                )
            })
            .map_err(|error| error.to_string())
    };
    let encoded = Ok((vec!["mp3-to-m4a"], FidelityKind::Lossy));
    let copied = Ok((vec!["mp3-to-m4a"], FidelityKind::Conditional));
    assert_eq!(plan(None, false), encoded);
    assert_eq!(plan(Some(AudioCodec::Auto), false), encoded);
    assert_eq!(plan(Some(AudioCodec::Aac), false), encoded);
    assert_eq!(plan(Some(AudioCodec::Copy), false), copied);
    assert_eq!(plan(Some(AudioCodec::Copy), true), copied);
    assert_eq!(plan(None, true), copied);
    let refused = plan(Some(AudioCodec::Aac), true).expect_err("refused");
    assert!(refused.contains("never encodes"), "{refused}");
    let flac = plan(Some(AudioCodec::Flac), false).expect("a plan").0;
    assert_eq!(flac, ["mp3-to-flac", "flac-to-m4a"]);
}

#[test]
fn tags_and_cover_art_go_along() {
    use sublime::audio::TagKey;
    let mut bytes = fixture("mp3/lame/tagged.mp3");
    let expected = sublime::io::id3::read_id3(&bytes, &mut Default::default());
    assert!(expected.first(&TagKey::Title).is_some() && !expected.pictures.is_empty());
    // An ID3v1 tag at the end adds what the first does not say.
    let mut old = [0u8; 128];
    old[..3].copy_from_slice(b"TAG");
    old[97..104].copy_from_slice(b"at last");
    bytes.extend_from_slice(&old);
    let mut adts = bytes[..sublime::io::id3::tag_length(&bytes).unwrap()].to_vec();
    adts.extend_from_slice(&fixture("aac/lc-128-44-stereo.aac"));
    for (from, bytes) in [("mp3", &bytes), ("aac", &adts)] {
        for to in ["mkv", "mp4", "m4a"] {
            let made = convert(bytes, from, to, &plain());
            let back = convert(&made.bytes, to, "mp3", &plain());
            let found = sublime::io::id3::read_id3(&back.bytes, &mut Default::default());
            for tag in &expected.tags {
                let value = found.first(&tag.key);
                assert_eq!(value, Some(tag.value.as_str()), "{from} -> {to}");
            }
            let cover = &expected.pictures[0].data;
            if to == "mkv" {
                // Held as an attached file.
                let mut collect = Collect::default();
                let mut cursor = Cursor::new(&made.bytes);
                let mut source = sublime::audio::Source::seekable(&mut cursor);
                read_media(Container::Matroska, &mut source, &mut collect).expect("demuxes");
                assert!(collect.header.attachments[0].data == *cover, "{from}");
            } else {
                assert!(found.pictures[0].data == *cover, "{from} -> {to}");
            }
            assert!(made.losses.is_empty(), "{from} -> {to}: {:?}", made.losses);
            let mut options = plain();
            options.copy.strip_metadata = true;
            let bare = convert(bytes, from, to, &options);
            assert_eq!(bare.losses, ["tags and other metadata were removed"]);
            assert!(bare.bytes.len() < made.bytes.len());
        }
    }
}

/// QuickTime has no place for a cover nor for most tags: a loss from
/// whatever file they come.
#[test]
fn tags_quicktime_does_not_hold_are_a_loss() {
    let bytes = fixture("flac/tags-and-pictures.flac");
    let made = convert(&bytes, "flac", "mov", &plain());
    let cover = |loss: &String| loss.starts_with("cover art has no place in a QuickTime");
    assert!(made.losses.iter().any(cover), "{:?}", made.losses);
    let made = convert(&bytes, "flac", "mp4", &plain());
    assert_eq!(made.losses, Vec::<String>::new());
}

/// Bytes that are no frame are left out and a last frame cut short is
/// dropped, both said; every other frame is the file's.
#[test]
fn damage_is_copied_around_and_said() {
    for (name, from) in [
        ("mp3/lame/cbr-128-44-joint.mp3", "mp3"),
        ("aac/lc-128-44-stereo.aac", "aac"),
    ] {
        let bytes = fixture(name);
        let frames = frames_of(&bytes, from);
        let header = if from == "aac" { 7 } else { 0 };
        let last = frames.last().unwrap().len() + header;
        // Where the sixth frame from the end starts.
        let tail: usize = frames[frames.len() - 6..]
            .iter()
            .map(|frame| frame.len() + header)
            .sum();
        let at = bytes.len() - tail;
        let mut damaged = bytes[..at].to_vec();
        damaged.extend_from_slice(&[0x55; 300]);
        damaged.extend_from_slice(&bytes[at..bytes.len() - last / 2]);
        for to in TARGETS {
            let made = convert(&damaged, from, to, &plain());
            assert!(packets_of(&made.bytes, to) == frames[..frames.len() - 1]);
            for said in [
                "300 bytes between the",
                "frame is cut short and is left out",
            ] {
                let found = made.losses.iter().any(|loss| loss.contains(said));
                assert!(found, "{from} -> {to}: {said}: {:?}", made.losses);
            }
            // The stated end lies past what is left of an MP3.
            assert!(whole(&made.bytes) == whole(&damaged), "{from} -> {to}");
        }
        // Files cut anywhere and with bytes changed: a file or an error.
        for part in 1..24 {
            let options = if part % 2 == 0 {
                plain()
            } else {
                cut(Some(0.1), Some(0.4))
            };
            let mut changed = bytes.clone();
            for step in 0..40 {
                let at = (step * 7919 + part * 104_729) % changed.len();
                changed[at] ^= (part * 37 + step) as u8;
            }
            for to in TARGETS {
                let _ = try_convert(&bytes[..bytes.len() * part / 24], from, to, &options);
                if let Ok(made) = try_convert(&changed, from, to, &options) {
                    decode::probe_slice(&made.bytes).expect("a file that is read");
                }
            }
        }
        for to in TARGETS {
            for nothing in [&b""[..], b"ID3", &[0u8; 5000], &bytes[..40]] {
                assert!(try_convert(nothing, from, to, &plain()).is_err());
            }
        }
    }
}

/// Two files joined: the first's description does not count the second's
/// frames, which are kept.
#[test]
fn files_joined_are_copied_whole() {
    let one = fixture("mp3/lame/cbr-128-44-joint.mp3");
    let two = [one.clone(), one.clone()].concat();
    let made = convert(&two, "mp3", "mkv", &plain());
    let frames = frames_of(&one, "mp3");
    let packets = packets_of(&made.bytes, "mkv");
    assert!(packets.len() > 2 * frames.len() && packets.starts_with(&frames));
    assert!(packets.ends_with(&frames));
    let said = |warning: &String| warning.contains("several files joined");
    assert!(made.warnings.iter().any(said), "{:?}", made.warnings);
}

/// What a container cannot hold as the file has it is decoded and held
/// as FLAC, which is said; a copy asked for into M4A is refused.
#[test]
fn a_declined_stream_is_held_as_flac() {
    let free = fixture("mp3/lame/free-format-44.mp3");
    // Frames that say they hold two raw data blocks.
    let mut blocks = fixture("aac/lc-128-44-stereo.aac");
    let mut at = 0;
    while let Some(header) = blocks.get(at..).and_then(AdtsHeader::parse) {
        blocks[at + 6] = (blocks[at + 6] & !3) | 1;
        at += header.frame_bytes;
    }
    for (bytes, from, why) in [
        (&free, "mp3", "it is free format"),
        (&blocks, "aac", "several raw data blocks"),
    ] {
        let flac = convert(bytes, from, "flac", &plain());
        for to in ["mkv", "mp4", "mov"] {
            let made = convert(bytes, from, to, &plain());
            let info = decode::probe_slice(&made.bytes).unwrap();
            assert_eq!(info.codec, "flac", "{from} -> {to}");
            let said = |loss: &String| loss.contains(why) && loss.contains("written as FLAC");
            assert!(made.losses.iter().any(said), "{:?}", made.losses);
            assert!(whole(&made.bytes) == whole(&flac.bytes), "{from} -> {to}");
        }
        let mut options = plain();
        options.copy.codec = Some(AudioCodec::Copy);
        let refused = try_convert(bytes, from, "m4a", &options);
        let error = refused.expect_err("refused").to_string();
        assert!(
            error.contains("codec copy") && error.contains(why),
            "{error}"
        );
    }
}

/// The copy fed in slices, as the module's `remux` runs it.
fn sliced(
    bytes: &[u8],
    from: &str,
    to: &str,
    options: &ConvertOptions,
    settings: Settings,
) -> Result<Converted, String> {
    let length = bytes.len() as u64;
    let mut run = Sliced::open(format(from), format(to), &options.copy, length, settings)
        .expect("a copy run in slices");
    let mut output = Vec::new();
    loop {
        let progress = run.advance().map_err(|failed| failed.error.to_string())?;
        output.extend_from_slice(&run.take().1);
        match progress {
            Progress::Need { offset, length } => {
                let range = offset as usize..(offset + length) as usize;
                run.feed(offset, bytes[range].to_vec()).expect("is taken");
            }
            Progress::More => {}
            Progress::Done => break,
        }
    }
    let outcome = run.outcome().expect("an outcome");
    let (fed, peak) = run.read();
    assert!(fed >= length && peak <= length.max(1 << 17), "{fed} {peak}");
    if settings.keep {
        assert_eq!(outcome.size, output.len() as u64);
        let amendments: Vec<Amendment> = outcome
            .amendments
            .into_iter()
            .map(|(offset, bytes)| Amendment {
                offset,
                bytes,
                what: "",
            })
            .collect();
        amend_bytes(&mut output, &amendments);
    }
    Ok(Converted {
        bytes: output,
        losses: outcome.losses,
        warnings: outcome.warnings,
    })
}

#[test]
fn the_copy_in_slices_is_the_conversion() {
    let settings = |chunk, reluctant| Settings {
        keep: true,
        least: 1,
        chunk,
        reluctant,
    };
    let mut faststart = cut(Some(0.21), None);
    faststart.copy.layout = Some(Layout::FastStart);
    faststart.copy.strip_metadata = true;
    for (name, from, bytes) in sounds() {
        for to in TARGETS {
            for options in [&plain(), &cut(Some(0.2), Some(0.7)), &faststart] {
                let expected = convert(&bytes, from, to, options);
                for settings in [settings(1 << 20, false), settings(4096, true)] {
                    let made = sliced(&bytes, from, to, options, settings);
                    assert!(made.as_ref() == Ok(&expected), "{name} -> {to}: {made:?}");
                }
            }
        }
    }
    // A copy never encodes.
    let free = fixture("mp3/lame/free-format-44.mp3");
    let refused = sliced(&free, "mp3", "mkv", &plain(), settings(4096, false));
    let error = refused.expect_err("refused");
    assert!(error.contains("free format") && error.contains("convert decodes it"));
}

/// ffmpeg, where it is installed, finds the same frames in the copy and
/// decodes it to what it decodes the file to.
#[test]
fn ffmpeg_decodes_the_copy_as_the_file() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        return;
    }
    let directory = std::env::temp_dir().join(format!("sublime-sound-copy-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("a scratch directory");
    let ffmpeg = |path: &PathBuf, to: &[&str]| -> Vec<u8> {
        let output = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-i"])
            .arg(path)
            .args(["-vn"])
            .args(to)
            .arg("-")
            .output()
            .expect("ffmpeg runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let pcm = ["-f", "f32le"];
    for (name, from, bytes) in sounds() {
        let source = directory.join(format!("{name}.{from}"));
        fs::write(&source, &bytes).expect("writes");
        let mut expected = ffmpeg(&source, &pcm);
        if name == "he-24-32-mono" {
            // ffmpeg gives two channels, the same, of an ADTS stream that
            // may turn out to have parametric stereo; the copy's
            // description says that it has none.
            let left = expected.chunks_exact(8).flat_map(|pair| &pair[..4]);
            expected = left.copied().collect();
        }
        let width = 4 * whole(&bytes).len();
        for to in TARGETS {
            let copy = directory.join(format!("{name}-copy.{to}"));
            let made = convert(&bytes, from, to, &plain()).bytes;
            fs::write(&copy, &made).expect("writes");
            let packets = ffmpeg(&copy, &["-c", "copy", "-f", "data", "-map", "0:a"]);
            assert!(
                packets == frames_of(&bytes, from).concat(),
                "{name} -> {to}"
            );
            let theirs = ffmpeg(&copy, &pcm);
            if to == "mkv" || from == "aac" {
                assert!(theirs == expected, "{name} -> {to}: the samples");
            } else {
                // ffmpeg plays the last frame of an MP4's edit list to
                // its end, its own files' too: the padding it holds.
                let over = theirs.len() - expected.len();
                assert!(theirs.starts_with(&expected), "{name} -> {to}: the samples");
                assert!(over < 1152 * width, "{name} -> {to}: {over}");
            }
        }
    }
    let _ = fs::remove_dir_all(&directory);
}
