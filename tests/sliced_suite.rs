//! A stream copy fed its source a slice at a time and written as pieces
//! (`converters::sliced`) against the conversion it stands for: for
//! every Matroska, WebM, Ogg and MPEG-TS fixture, every container its
//! pairs write and every stream-copy option, the pieces put together
//! are the conversion's bytes, with its losses, warnings and refusals.
//! Each is run with whole slices, with every read made to wait once (so
//! that each demuxer's step is taken again from each of its reads), and
//! as a pass that only measures. A file made long enough to be read in
//! slices holds the window to a few of them.
#![cfg(any(feature = "media", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::Source;
use sublime::converter::{ConvertOptions, Input};
use sublime::converters::media::{Container, read_media};
use sublime::converters::sliced::{Progress, Settings, Sliced};
use sublime::event::{Amendment, Context, Event, Sink, amend_bytes};
use sublime::format::Format;
use sublime::io::matroska::MatroskaWriter;
use sublime::media::options::{CopyOptions, Layout};
use sublime::media::stream::slices::Piece;
use sublime::media::stream::{Collect, MediaSink, Packet};

/// Every format a stream copy is written in.
const TARGETS: [&str; 8] = ["mkv", "webm", "ogg", "opus", "flac", "mp4", "mov", "m4a"];

#[derive(Default)]
struct Gather {
    losses: Vec<String>,
    warnings: Vec<String>,
}

impl Sink for Gather {
    fn emit(&mut self, event: &Event) {
        match event {
            Event::LossDetected { description, .. } => self.losses.push(description.clone()),
            Event::Warning { message } => self.warnings.push(message.clone()),
            _ => {}
        }
    }
}

/// What a copy came to: its bytes, losses and warnings, or why not.
#[derive(Debug, PartialEq, Eq)]
struct Copied {
    bytes: Vec<u8>,
    losses: Vec<String>,
    warnings: Vec<String>,
}

fn format(id: &str) -> &'static Format {
    let known = sublime::registry::all_formats();
    sublime::format::find_by_id(id, &known).expect("a known format")
}

/// The format id a fixture's name stands for.
fn id_of(name: &str) -> Option<&'static str> {
    Some(match name.rsplit('.').next().unwrap_or("") {
        "mkv" | "mka" => "mkv",
        "webm" => "webm",
        "ogg" | "oga" | "ogv" => "ogg",
        "opus" => "opus",
        "ts" | "m2ts" => "ts",
        "flac" => "flac",
        "mp4" => "mp4",
        "mov" => "mov",
        "m4a" => "m4a",
        "3gp" => "3gp",
        _ => return None,
    })
}

/// Whether a format is of the MP4 family, whose copies among
/// themselves are planned by the index (`io::isobmff::remux`), not
/// made in slices.
fn indexed(format: &Format) -> bool {
    matches!(format.id, "mp4" | "mov" | "m4a" | "3gp")
}

/// Whether one stream copy takes `from` to `to`, and is one made in
/// slices.
fn one_copy(from: &'static Format, to: &'static Format, copy: &CopyOptions) -> bool {
    if indexed(from) && indexed(to) {
        return false;
    }
    // With the audio family M4A into FLAC is the audio pair's, and so
    // is FLAC into M4A, which encodes AAC.
    let audio = cfg!(any(feature = "audio", not(feature = "trimmed")));
    if audio && matches!((from.id, to.id), ("m4a", "flac") | ("flac", "m4a")) {
        return false;
    }
    sublime::registry::plan(from, to, &Default::default(), copy.is_set()).is_ok_and(|plan| {
        plan.hops.len() == 1 && plan.hops[0].converter.copies_streams() && !decodes(plan.hops[0])
    })
}

/// Whether a pair decodes sound (`converters::decode`): it is not a
/// copy, and is never made in slices.
fn decodes(entry: &sublime::converter::Entry) -> bool {
    use sublime::converter::Fidelity;
    match entry.fidelity {
        Fidelity::Conditional(text) | Fidelity::Lossy(text) => text.contains("track is decoded"),
        Fidelity::Lossless => false,
    }
}

/// Whether a copy into FLAC decoded a Vorbis or Opus stream instead, or
/// one into M4A encoded a Vorbis stream as AAC (as they do when the input
/// is a file): the slices refuse it. A refusal by the decoder (an audio
/// track asked for that is not there, as `audio::decode` words it) is
/// not the copy's either.
fn decoded(expected: &Result<Copied, String>) -> bool {
    match expected {
        Ok(copied) => copied.losses.iter().any(|loss| {
            loss.contains("float samples converted") || loss.contains("decoded and encoded as AAC")
        }),
        Err(refusal) => refusal.contains("names no track"),
    }
}

/// The conversion, as the command line and the module run it.
fn whole(
    bytes: &[u8],
    from: &'static Format,
    to: &'static Format,
    copy: &CopyOptions,
) -> Result<Copied, String> {
    let plan =
        sublime::registry::plan_with(from, to, &Default::default(), copy.is_set(), copy, false)
            .map_err(|error| error.to_string())?;
    let options = ConvertOptions {
        copy: copy.clone(),
        ..ConvertOptions::default()
    };
    let mut sink = Gather::default();
    let mut context = Context::new(&mut sink, &options);
    let mut input = Cursor::new(bytes);
    let mut output = Vec::new();
    plan.hops[0]
        .converter
        .convert(Input::Rewindable(&mut input), &mut output, &mut context)
        .map_err(|error| error.to_string())?;
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    Ok(Copied {
        bytes: output,
        losses: sink.losses,
        warnings: sink.warnings,
    })
}

/// What the copy read and planned.
#[derive(Debug, Default, Clone, Copy)]
struct Measured {
    size: u64,
    fed: u64,
    peak: u64,
    ranges: u64,
    range_bytes: u64,
    rounds: u64,
}

/// The same copy, fed from `bytes` as it asks and put together from its
/// pieces.
fn sliced(
    bytes: &[u8],
    from: &'static Format,
    to: &'static Format,
    copy: &CopyOptions,
    settings: Settings,
) -> Result<(Copied, Measured), String> {
    let mut run = Sliced::open(from, to, copy, bytes.len() as u64, settings)
        .ok_or_else(|| "not a copy run in slices".to_string())?;
    let mut output = Vec::new();
    let mut measured = Measured::default();
    loop {
        let progress = run.advance().map_err(|failed| failed.error.to_string())?;
        let (pieces, made) = run.take();
        let mut at = 0usize;
        for piece in pieces {
            match piece {
                Piece::Bytes(length) => {
                    output.extend_from_slice(&made[at..at + length as usize]);
                    at += length as usize;
                }
                Piece::Copy { offset, length } => {
                    let (start, end) = (offset as usize, (offset + length) as usize);
                    output.extend_from_slice(&bytes[start..end]);
                }
            }
        }
        assert_eq!(at, made.len(), "every byte made belongs to a piece");
        match progress {
            Progress::Need { offset, length } => {
                measured.rounds += 1;
                // Every round is a read that gets somewhere: a copy
                // that asks without end would fail here.
                assert!(
                    measured.rounds < 64 * (bytes.len() as u64 + 4096),
                    "the copy asks for the file without end"
                );
                let (start, end) = (offset as usize, (offset + length) as usize);
                run.feed(offset, bytes[start..end].to_vec())
                    .expect("what was asked for is taken");
            }
            Progress::More => {}
            Progress::Done => break,
        }
    }
    let outcome = run.outcome().expect("a finished copy has an outcome");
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
    measured.size = outcome.size;
    (measured.fed, measured.peak) = run.read();
    (measured.ranges, measured.range_bytes) = run.copies();
    let copied = Copied {
        bytes: output,
        losses: outcome.losses,
        warnings: outcome.warnings,
    };
    Ok((copied, measured))
}

const WHOLE: Settings = Settings {
    keep: true,
    least: 0,
    chunk: 1 << 20,
    reluctant: false,
};

/// Every frame that can be a range is one, and every read waits once.
const RANGES: Settings = Settings {
    keep: true,
    least: 1,
    chunk: 1,
    reluctant: true,
};

const MIXED: Settings = Settings {
    keep: true,
    least: 600,
    chunk: 4096,
    reluctant: true,
};

const MEASURE: Settings = Settings {
    keep: false,
    least: 0,
    chunk: 4096,
    reluctant: false,
};

fn fixtures() -> Vec<(String, &'static str, Vec<u8>)> {
    let mut found = Vec::new();
    for directory in [
        "tests/fixtures/containers",
        "tests/fixtures/ts",
        "tests/fixtures/mp4",
        "tests/fixtures/flac",
        "tests/fixtures/subtitle",
    ] {
        let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push(directory);
        let mut names: Vec<String> = fs::read_dir(&path)
            .expect("the fixtures")
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            let Some(id) = id_of(&name) else {
                continue;
            };
            let bytes = fs::read(path.join(&name)).expect("a fixture");
            found.push((name, id, bytes));
        }
    }
    found
}

fn options() -> Vec<(&'static str, CopyOptions)> {
    let with = |change: fn(&mut CopyOptions)| {
        let mut copy = CopyOptions::default();
        change(&mut copy);
        copy
    };
    vec![
        ("nothing asked", CopyOptions::default()),
        ("no audio", with(|copy| copy.no_audio = true)),
        ("no video", with(|copy| copy.no_video = true)),
        ("no subtitles", with(|copy| copy.no_subtitles = true)),
        (
            "the first audio track",
            with(|copy| copy.audio_track = Some(1)),
        ),
        (
            "the second audio track",
            with(|copy| copy.audio_track = Some(2)),
        ),
        ("no metadata", with(|copy| copy.strip_metadata = true)),
        (
            "what the target cannot hold dropped",
            with(|copy| copy.drop_unsupported = true),
        ),
        (
            "dropped, from 0.3 s",
            with(|copy| {
                copy.drop_unsupported = true;
                copy.start = Some(300_000);
            }),
        ),
        ("from 0.4 s", with(|copy| copy.start = Some(400_000))),
        ("to 0.7 s", with(|copy| copy.end = Some(700_000))),
        (
            "from 0.2 to 0.9 s, no metadata",
            with(|copy| {
                copy.start = Some(200_000);
                copy.end = Some(900_000);
                copy.strip_metadata = true;
            }),
        ),
        (
            "the index last",
            with(|copy| copy.layout = Some(Layout::End)),
        ),
        (
            "the index first",
            with(|copy| copy.layout = Some(Layout::FastStart)),
        ),
        (
            "in fragments, turned",
            with(|copy| {
                copy.layout = Some(Layout::Fragmented);
                copy.rotate = Some(90);
            }),
        ),
        (
            "with subtitle files",
            with(|copy| copy.subtitles = subtitles()),
        ),
        (
            "with subtitle files for its own, from 0.4 s",
            with(|copy| {
                copy.subtitles = subtitles();
                copy.no_subtitles = true;
                copy.start = Some(400_000);
            }),
        ),
        (
            "with a file that is no subtitles",
            with(|copy| {
                copy.subtitles = subtitles();
                copy.subtitles[1].bytes = vec![0xFF; 40];
                copy.subtitles[1].file = "film.txt".to_string();
            }),
        ),
    ]
}

/// A file of each kind there is.
fn subtitles() -> Vec<sublime::media::options::SubtitleFile> {
    [
        "cues.en.srt,name=English,default",
        "cues.fr.vtt,forced",
        "cues.ass",
    ]
    .into_iter()
    .map(|spec| {
        let mut file = sublime::media::options::parse_subtitles(spec).expect("a file");
        let kind = file.file.rsplit('.').next().expect("an extension");
        let path = format!(
            "{}/tests/fixtures/subtitle/cues.{kind}",
            env!("CARGO_MANIFEST_DIR")
        );
        file.bytes = fs::read(path).expect("a fixture");
        file
    })
    .collect()
}

/// Holds one copy run in slices to the conversion.
fn hold(
    what: &str,
    bytes: &[u8],
    from: &'static Format,
    to: &'static Format,
    copy: &CopyOptions,
    expected: &Result<Copied, String>,
) -> Option<Measured> {
    let mut ranged = None;
    for (how, settings) in [("whole", WHOLE), ("ranges", RANGES), ("mixed", MIXED)] {
        let got = sliced(bytes, from, to, copy, settings);
        match (expected, got) {
            (Ok(expected), Ok((got, measured))) => {
                assert!(
                    expected.bytes == got.bytes,
                    "{what} ({how}): the pieces are not the conversion's bytes ({} and {})",
                    got.bytes.len(),
                    expected.bytes.len()
                );
                assert_eq!(expected.losses, got.losses, "{what} ({how}): losses");
                assert_eq!(expected.warnings, got.warnings, "{what} ({how}): warnings");
                assert_eq!(measured.size, expected.bytes.len() as u64, "{what} ({how})");
                if settings.least == 0 {
                    assert_eq!(measured.ranges, 0, "{what} ({how}): no range was asked for");
                }
                if settings.least == 1 {
                    ranged = Some(measured);
                }
            }
            (Err(expected), Err(got)) => {
                assert_eq!(*expected, got, "{what} ({how}): the refusal");
            }
            (expected, got) => panic!(
                "{what} ({how}): the conversion {} and the copy in slices {}",
                expected
                    .as_ref()
                    .map_or_else(|e| e.clone(), |_| "is made".to_string()),
                got.map_or_else(|e| e, |_| "is made".to_string()),
            ),
        }
    }
    // A pass that keeps nothing learns the same size.
    match (expected, sliced(bytes, from, to, copy, MEASURE)) {
        (Ok(expected), Ok((got, measured))) => {
            assert!(
                got.bytes.is_empty(),
                "{what}: a measuring pass keeps nothing"
            );
            assert_eq!(
                measured.size,
                expected.bytes.len() as u64,
                "{what} (measured)"
            );
            assert_eq!(expected.losses, got.losses, "{what} (measured): losses");
        }
        (Err(expected), Err(got)) => assert_eq!(*expected, got, "{what} (measured)"),
        (expected, got) => panic!(
            "{what} (measured): {:?} and {:?}",
            expected.as_ref().map(|_| ()),
            got.map(|_| ())
        ),
    }
    ranged
}

#[test]
fn every_copy_in_slices_is_the_conversions_bytes() {
    let mut copies = 0;
    let mut refused = 0;
    let mut ranged = 0u64;
    let mut waits = 0u64;
    for (name, id, bytes) in fixtures() {
        let from = format(id);
        for target in TARGETS {
            let to = format(target);
            for (asked, copy) in options() {
                if !one_copy(from, to, &copy) {
                    continue;
                }
                let what = format!("{name} to {target}, {asked}");
                let expected = whole(&bytes, from, to, &copy);
                if decoded(&expected) {
                    continue;
                }
                let measured = hold(&what, &bytes, from, to, &copy, &expected);
                match &expected {
                    Ok(_) => copies += 1,
                    Err(_) => refused += 1,
                }
                ranged += measured.map_or(0, |measured| measured.ranges);
                waits += measured.map_or(0, |measured| measured.rounds);
            }
        }
    }
    // Every fixture reaches several containers with every option.
    assert!(copies > 1200, "{copies} copies were compared");
    assert!(refused > 100, "{refused} refusals were compared");
    assert!(ranged > 10_000, "{ranged} frames were planned as ranges");
    // And every read of the source waited once. (These files are
    // smaller than a demuxer's read-ahead: the next test has the waits
    // that fall inside an element.)
    assert!(waits > 3_000, "{waits} reads were made to wait");
}

#[test]
fn frames_of_a_matroska_file_are_planned_as_ranges_and_the_rest_is_not() {
    let read = |name: &str| {
        let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("tests/fixtures");
        path.push(name);
        fs::read(path).expect("a fixture")
    };
    // A subtitle track or a codec the target has no place for is
    // dropped here, which a copy does only when asked.
    let nothing = CopyOptions {
        drop_unsupported: true,
        ..CopyOptions::default()
    };
    // Plain frames: all of the media is ranges of the source, into MP4
    // and into Matroska alike. The frames of a laced block lie end to
    // end in the source, and where they do in the output too (MP4)
    // they are one range.
    for (name, target) in [
        ("containers/vp8-opus.webm", "mp4"),
        ("containers/vp8-opus.webm", "mkv"),
        ("containers/h264-aac-srt.mkv", "mov"),
        ("containers/laced-mp3.mka", "mkv"),
        ("containers/laced-mp3.mka", "m4a"),
    ] {
        let bytes = read(name);
        let from = format(id_of(name).expect("a container"));
        let (copied, measured) =
            sliced(&bytes, from, format(target), &nothing, RANGES).expect("a copy");
        assert!(measured.ranges > 10, "{name} to {target}: {measured:?}");
        assert!(
            measured.range_bytes * 10 > copied.bytes.len() as u64 * 8,
            "{name} to {target}: most of the file is the source's: {measured:?}"
        );
    }
    // Frames stored compressed are unpacked here, an Ogg packet may lie
    // across pages and a transport stream's frames are put together:
    // none is a range.
    for (name, target) in [
        ("containers/zlib-h264-aac.mkv", "mp4"),
        ("containers/tone.opus", "mkv"),
        ("containers/theora-vorbis.ogv", "mkv"),
        ("ts/h264-aac.ts", "mp4"),
        ("ts/h264-aac.ts", "mkv"),
    ] {
        let bytes = read(name);
        let from = format(id_of(name).expect("a container"));
        let (_, measured) = sliced(&bytes, from, format(target), &nothing, RANGES).expect("a copy");
        let video_only = name.contains("zlib");
        if !video_only {
            assert_eq!(measured.ranges, 0, "{name} to {target}: {measured:?}");
        }
    }
}

/// A Matroska file of `repeats` times the packets of `vp8-opus.webm`,
/// one after the other in time: long enough to be read in slices.
fn long_file(repeats: i64) -> Vec<u8> {
    long_file_of(repeats, 0)
}

/// `long_file`, each picture made `picture_bytes` long at least (its
/// bytes after its own are zeros: nothing here decodes them).
fn long_file_of(repeats: i64, picture_bytes: usize) -> Vec<u8> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/fixtures/containers/vp8-opus.webm");
    let bytes = fs::read(path).expect("the fixture");
    let mut collect = Collect::default();
    let mut cursor = Cursor::new(&bytes);
    let mut source = Source::seekable(&mut cursor);
    read_media(Container::WebM, &mut source, &mut collect).expect("the fixture reads");
    let mut output = Vec::new();
    let mut amendments = Vec::new();
    {
        let mut writer = MatroskaWriter::new(&mut output, false);
        let mut header = collect.header.clone();
        header.duration = None;
        writer.start(&header).expect("a header");
        // A second of the fixture after the other.
        for round in 0..repeats {
            for packet in &collect.packets {
                let scale = i64::from(header.tracks[packet.track].timescale);
                let mut data = packet.data.clone();
                if header.tracks[packet.track].kind == sublime::media::stream::Kind::Video {
                    data.resize(data.len().max(picture_bytes), 0);
                }
                writer
                    .packet(&Packet {
                        track: packet.track,
                        pts: packet.pts + round * scale,
                        dts: None,
                        duration: packet.duration,
                        keyframe: packet.keyframe,
                        discard_end: 0,
                        data: &data,
                        origin: None,
                    })
                    .expect("a packet");
            }
        }
        writer.finish().expect("an end");
        for (offset, bytes, what) in writer.amendments() {
            amendments.push(Amendment {
                offset,
                bytes,
                what,
            });
        }
    }
    amend_bytes(&mut output, &amendments);
    output
}

#[test]
fn a_long_file_is_read_once_in_slices_and_never_held() {
    let bytes = long_file(400);
    assert!(bytes.len() > 3 << 20, "{} bytes", bytes.len());
    let from = format("mkv");
    let settings = Settings {
        keep: true,
        least: 256,
        chunk: 64 << 10,
        reluctant: false,
    };
    let cut = CopyOptions {
        start: Some(100_000_000),
        end: Some(300_000_000),
        ..CopyOptions::default()
    };
    let nothing = CopyOptions::default();
    let sound = CopyOptions {
        no_video: true,
        ..CopyOptions::default()
    };
    for (target, copy) in [
        ("mp4", &nothing),
        ("mkv", &nothing),
        ("webm", &cut),
        ("opus", &sound),
        ("m4a", &nothing),
    ] {
        let to = format(target);
        let expected = whole(&bytes, from, to, copy).expect("the conversion");
        let (got, measured) = sliced(&bytes, from, to, copy, settings).expect("the copy");
        assert!(expected.bytes == got.bytes, "to {target}: the bytes");
        assert_eq!(expected.losses, got.losses, "to {target}");
        assert_eq!(expected.warnings, got.warnings, "to {target}");
        // The file went by once, a slice at a time (a cut stops at its
        // end), and the window never held more than a few slices: the
        // demuxer reads four of these ahead at a time, and the window
        // keeps the read before it for a step taken again.
        assert!(
            measured.fed <= bytes.len() as u64,
            "to {target}: {measured:?}"
        );
        assert!(measured.rounds >= 16, "to {target}: {measured:?}");
        assert!(
            measured.peak <= 10 * (64 << 10),
            "to {target}: {measured:?}"
        );
        if copy.start.is_none() {
            assert_eq!(measured.fed, bytes.len() as u64, "to {target}");
        } else {
            assert!(measured.fed < bytes.len() as u64 * 9 / 10, "to {target}");
        }
        // The pictures are ranges of the source; the sound alone is
        // small packets, copied through.
        if !copy.no_video && target != "m4a" {
            assert!(measured.ranges > 1000, "to {target}: {measured:?}");
            assert!(
                measured.range_bytes > expected.bytes.len() as u64 / 3,
                "to {target}: {measured:?}"
            );
        }
    }
    // The same with every read made to wait, a few kilobytes at a time.
    let stingy = Settings {
        keep: true,
        least: 1,
        chunk: 3000,
        reluctant: true,
    };
    let to = format("mp4");
    let expected = whole(&bytes[..600_000], from, to, &nothing);
    let got = sliced(&bytes[..600_000], from, to, &nothing, stingy);
    assert_eq!(
        expected.ok().map(|copied| copied.bytes),
        got.ok().map(|copied| copied.0.bytes)
    );
}

#[test]
fn a_wait_inside_any_element_page_or_packet_changes_nothing() {
    // Each fixture end to end with itself until it is several times a
    // demuxer's read-ahead (a second EBML header is more of the same
    // file, a second Ogg stream a chained link, a transport stream that
    // starts over a discontinuity): whatever the conversion makes of
    // that, the copy in slices makes the same, though now its reads
    // stop wherever the read-ahead ends, inside headers, blocks, pages
    // and transport packets.
    let nothing = CopyOptions::default();
    let cut = CopyOptions {
        start: Some(300_000),
        end: Some(2_500_000),
        ..CopyOptions::default()
    };
    let settings = Settings {
        keep: true,
        least: 64,
        chunk: 4096,
        reluctant: false,
    };
    let mut rounds = 0;
    let mut copies = 0;
    for (name, id, bytes) in fixtures() {
        let from = format(id);
        let repeats = (1_300_000 / bytes.len()).max(2);
        let long = bytes.repeat(repeats);
        for target in ["mp4", "mkv", "ogg"] {
            let to = format(target);
            for (asked, copy) in [("nothing asked", &nothing), ("cut", &cut)] {
                if !one_copy(from, to, copy) {
                    continue;
                }
                let what = format!("{name} {repeats} times over to {target}, {asked}");
                let expected = whole(&long, from, to, copy);
                match (&expected, sliced(&long, from, to, copy, settings)) {
                    (Ok(expected), Ok((got, measured))) => {
                        assert!(expected.bytes == got.bytes, "{what}: the bytes");
                        assert_eq!(expected.losses, got.losses, "{what}");
                        assert_eq!(expected.warnings, got.warnings, "{what}");
                        // A FLAC file after itself is a frame that does
                        // not end: it is looked for through the rest of
                        // the file in one step, up to 16 MB. An MP4 after
                        // itself is hundreds of top-level boxes, each of
                        // whose headers the index reads and holds until
                        // it is whole (as a fragmented file's are).
                        let most = if id == "flac" {
                            16 << 20
                        } else if indexed(from) {
                            long.len() as u64 + 1
                        } else {
                            700 << 10
                        };
                        assert!(measured.peak < most, "{what}: {measured:?}");
                        rounds += measured.rounds;
                        copies += 1;
                    }
                    (Err(expected), Err(got)) => assert_eq!(*expected, got, "{what}"),
                    (expected, got) => panic!(
                        "{what}: {:?} and {:?}",
                        expected.as_ref().map(|_| ()),
                        got.map(|_| ())
                    ),
                }
            }
        }
    }
    assert!(copies > 60, "{copies} long files were copied");
    assert!(rounds > 400, "{rounds} waits");
}

/// Every damaged or hostile container file in the tree.
fn hostile() -> Vec<(String, &'static str, Vec<u8>)> {
    let mut found = Vec::new();
    for directory in ["tests/fixtures/hostile", "tests/fixtures/ts/hostile"] {
        let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push(directory);
        let mut names: Vec<String> = fs::read_dir(&path)
            .expect("the hostile files")
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            let Some(id) = id_of(&name) else {
                continue;
            };
            let bytes = fs::read(path.join(&name)).expect("a hostile file");
            found.push((name, id, bytes));
        }
    }
    found
}

#[test]
fn hostile_files_end_in_slices_as_they_end_whole() {
    let nothing = CopyOptions::default();
    let mut held = 0;
    for (name, id, bytes) in hostile() {
        let from = format(id);
        for target in ["mkv", "mp4", "ogg"] {
            let to = format(target);
            if !one_copy(from, to, &nothing) {
                continue;
            }
            let what = format!("{name} to {target}");
            let expected = whole(&bytes, from, to, &nothing);
            hold(&what, &bytes, from, to, &nothing, &expected);
            held += 1;
        }
    }
    assert!(held > 100, "{held} hostile copies were compared");
}

#[test]
fn a_file_cut_anywhere_ends_in_slices_as_it_ends_whole() {
    let nothing = CopyOptions::default();
    for (name, id, bytes) in fixtures() {
        let from = format(id);
        let target = if matches!(id, "ogg" | "opus" | "flac") || indexed(from) {
            "mkv"
        } else {
            "mp4"
        };
        let to = format(target);
        if !one_copy(from, to, &nothing) {
            continue;
        }
        // Truncated at a spread of lengths, and with bytes knocked out
        // of the middle.
        for step in 1..12usize {
            let length = bytes.len() * step / 12 + step;
            let cut = &bytes[..length.min(bytes.len())];
            let what = format!("{name} cut to {} bytes, to {target}", cut.len());
            let expected = whole(cut, from, to, &nothing);
            hold(&what, cut, from, to, &nothing, &expected);
        }
        let mut damaged = bytes.clone();
        let middle = damaged.len() / 2;
        for byte in damaged.iter_mut().skip(middle).take(700) {
            *byte = 0xA5;
        }
        let what = format!("{name} damaged in the middle, to {target}");
        let expected = whole(&damaged, from, to, &nothing);
        hold(&what, &damaged, from, to, &nothing, &expected);
    }
}

#[test]
fn what_is_not_copied_in_slices_is_not_opened() {
    let nothing = CopyOptions::default();
    let open = |from: &str, to: &str| {
        Sliced::open(format(from), format(to), &nothing, 1000, WHOLE).is_some()
    };
    let audio = cfg!(any(feature = "audio", not(feature = "trimmed")));
    assert!(open("mkv", "mp4"));
    assert!(open("webm", "webm"));
    assert!(open("ts", "mkv"));
    assert!(open("opus", "m4a"));
    assert!(open("mp4", "mkv"));
    assert!(open("mov", "webm"));
    assert!(open("3gp", "mkv"));
    assert!(open("m4a", "ogg"));
    assert!(open("flac", "ogg"));
    assert!(open("flac", "mkv"));
    // The index of an MP4 plans its copy among its family
    // (`io::isobmff::remux`); nothing writes MPEG-TS; WebM holds no
    // FLAC.
    assert!(!open("mp4", "mov"));
    assert!(!open("m4a", "mp4"));
    assert!(!open("mkv", "ts"));
    assert!(!open("ts", "webm"));
    assert!(!open("flac", "webm"));
    // With the audio family M4A into FLAC is the audio pair's, which
    // decodes, and Ogg into FLAC `converters::decode`'s, which decodes
    // Vorbis and Opus and copies only a FLAC track: not this copy.
    assert_eq!(open("m4a", "flac"), !audio);
    assert_eq!(open("ogg", "flac"), !audio);
    // FLAC into M4A is a copy in every build: the codec is kept unless
    // AAC is asked for, which a copy never encodes.
    assert!(open("flac", "m4a"));
    let aac = CopyOptions {
        codec: Some(sublime::media::options::AudioCodec::Aac),
        ..CopyOptions::default()
    };
    assert!(Sliced::open(format("flac"), format("m4a"), &aac, 1000, WHOLE).is_none());
}

#[test]
fn flac_into_m4a_in_slices_is_the_copy_convert_makes_with_codec_copy() {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/fixtures/containers/cover.flac");
    let bytes = fs::read(path).expect("the fixture");
    let copy = CopyOptions {
        codec: Some(sublime::media::options::AudioCodec::Copy),
        ..CopyOptions::default()
    };
    let (from, to) = (format("flac"), format("m4a"));
    let expected = whole(&bytes, from, to, &copy);
    let measured = hold(
        "cover.flac to m4a, codec copy",
        &bytes,
        from,
        to,
        &copy,
        &expected,
    );
    assert!(measured.is_some());
    // And with nothing asked, the slices copy as well.
    let (got, _) = sliced(&bytes, from, to, &CopyOptions::default(), WHOLE).expect("a copy");
    assert!(got.bytes == expected.expect("converted").bytes);
}

/// What a long copy out of a file with an index or a FLAC file read and
/// held, against the conversion.
fn hold_long(what: &str, bytes: &[u8], from: &str, to: &str, copy: &CopyOptions) -> Measured {
    let settings = Settings {
        keep: true,
        least: 256,
        chunk: 64 << 10,
        reluctant: false,
    };
    let (from, to) = (format(from), format(to));
    let expected = whole(bytes, from, to, copy).expect("the conversion");
    let (got, measured) = sliced(bytes, from, to, copy, settings).expect("the copy");
    assert!(expected.bytes == got.bytes, "{what}: the bytes");
    assert_eq!(expected.losses, got.losses, "{what}");
    assert_eq!(expected.warnings, got.warnings, "{what}");
    // A few slices of 64 KB at most, and what the index takes while
    // it is read; never the file.
    assert!(measured.peak <= 1 << 20, "{what}: {measured:?}");
    assert!(measured.rounds >= 8, "{what}: {measured:?}");
    measured
}

#[test]
fn a_long_mp4_is_read_by_its_index_then_its_samples_and_never_held() {
    let matroska = long_file(400);
    let mkv = format("mkv");
    let mp4 = format("mp4");
    let nothing = CopyOptions::default();
    // The index after the media, and before it.
    let last = whole(&matroska, mkv, mp4, &nothing).expect("an MP4").bytes;
    let front = CopyOptions {
        layout: Some(Layout::FastStart),
        ..CopyOptions::default()
    };
    let first = whole(&last, mp4, mp4, &front).expect("an MP4").bytes;
    assert!(last.len() > 3 << 20, "{} bytes", last.len());
    let cut = CopyOptions {
        start: Some(100_000_000),
        end: Some(300_000_000),
        ..CopyOptions::default()
    };
    let sound = CopyOptions {
        no_video: true,
        ..CopyOptions::default()
    };
    for (layout, bytes) in [("index last", &last), ("index first", &first)] {
        for (target, copy) in [
            ("mkv", &nothing),
            ("webm", &cut),
            ("ogg", &sound),
            ("opus", &sound),
        ] {
            let what = format!("mp4 ({layout}) to {target}");
            let measured = hold_long(&what, bytes, "mp4", target, copy);
            // Read once at most (what the index asked for, and the
            // samples); into Matroska the pictures are ranges of the
            // source, never read for themselves.
            assert!(
                measured.fed <= bytes.len() as u64 + (256 << 10),
                "{what}: {measured:?}"
            );
            if target == "mkv" {
                assert!(measured.ranges > 1000, "{what}: {measured:?}");
            }
        }
    }
}

#[test]
fn the_sound_alone_out_of_an_mp4_reads_only_the_sound() {
    // Pictures of 70 KB between the sound's packets, as a film's are.
    let matroska = long_file_of(8, 70_000);
    let mp4 = whole(
        &matroska,
        format("mkv"),
        format("mp4"),
        &CopyOptions::default(),
    )
    .expect("an MP4")
    .bytes;
    assert!(mp4.len() > 10 << 20, "{} bytes", mp4.len());
    let sound = CopyOptions {
        no_video: true,
        ..CopyOptions::default()
    };
    for target in ["ogg", "opus", "mkv"] {
        let what = format!("a film's mp4 to {target}, the sound alone");
        let measured = hold_long(&what, &mp4, "mp4", target, &sound);
        // The index and the sound: a few hundred kilobytes of 14 MB.
        assert!(
            measured.fed < (mp4.len() / 20) as u64,
            "{what}: {measured:?} of {} bytes",
            mp4.len()
        );
    }
}

/// A sound of `seconds` as a WAV file: a tone with noise over it, so
/// that FLAC makes frames of some kilobytes of it.
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
fn long_wav(seconds: u32) -> Vec<u8> {
    let rate = 44_100u32;
    let frames = rate * seconds;
    let data_bytes = frames * 4;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&rate.to_le_bytes());
    wav.extend_from_slice(&(rate * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    let mut noise = 0x1234_5678u32;
    for frame in 0..frames {
        let phase = frame as f32 * 440.0 * std::f32::consts::TAU / rate as f32;
        for _ in 0..2 {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let hiss = (noise % 2001) as f32 - 1000.0;
            let sample = (phase.sin() * 12_000.0 + hiss) as i16;
            wav.extend_from_slice(&sample.to_le_bytes());
        }
    }
    wav
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
#[test]
fn a_long_flac_file_is_read_once_in_slices_and_never_held() {
    let wav = long_wav(40);
    let nothing = CopyOptions::default();
    let flac = whole(&wav, format("wav"), format("flac"), &nothing)
        .expect("a FLAC file")
        .bytes;
    assert!(flac.len() > 3 << 20, "{} bytes", flac.len());
    let cut = CopyOptions {
        start: Some(5_000_000),
        end: Some(20_000_000),
        strip_metadata: true,
        ..CopyOptions::default()
    };
    // With the audio family FLAC into M4A encodes AAC: no copy.
    let audio = cfg!(any(feature = "audio", not(feature = "trimmed")));
    for (target, copy) in [
        ("mkv", &nothing),
        ("ogg", &nothing),
        ("m4a", &nothing),
        ("mp4", &nothing),
        ("flac", &cut),
    ] {
        if audio && target == "m4a" {
            continue;
        }
        let what = format!("flac to {target}");
        let measured = hold_long(&what, &flac, "flac", target, copy);
        if copy.start.is_none() {
            assert_eq!(measured.fed, flac.len() as u64, "{what}");
        }
        // Each frame lies whole in the source: into Matroska and MP4 it
        // is a range of it.
        if matches!(target, "mkv" | "m4a" | "mp4") {
            assert!(measured.ranges > 0, "{what}: {measured:?}");
            assert!(
                measured.range_bytes > flac.len() as u64 * 9 / 10,
                "{what}: {measured:?}"
            );
        }
    }
}

#[test]
fn sizes_that_lie_and_damage_end_the_copy_within_the_file() {
    let read = |name: &str| {
        let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("tests/fixtures");
        path.push(name);
        fs::read(path).expect("a fixture")
    };
    let nothing = CopyOptions::default();
    let settings = Settings {
        keep: true,
        least: 64,
        chunk: 64 << 10,
        reluctant: false,
    };
    let mut cases: Vec<(&str, &'static str, &'static str, Vec<u8>)> = Vec::new();
    // A block that says it is 200 MiB, in a file that ends three
    // megabytes later; and one of a size no packet has.
    let mut lying = read("containers/vp8-opus.webm");
    lying.extend_from_slice(&[0xA3, 0x08, 0x0C, 0x80, 0x00, 0x00, 0x81, 0x00, 0x00, 0x80]);
    lying.extend(std::iter::repeat_n(0x55u8, 3 << 20));
    cases.push(("a block of 200 MiB", "webm", "mp4", lying));
    let mut huge = read("containers/vp8-opus.webm");
    huge.extend_from_slice(&[0xA3, 0x01, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    huge.extend(std::iter::repeat_n(0u8, 1 << 20));
    cases.push(("a block of 2^48 bytes", "webm", "mkv", huge));
    // Megabytes that are no element after a file's clusters: passed
    // over looking for another, to the end.
    let mut junk = read("containers/h264-aac-srt.mkv");
    junk.extend((0..3_000_000u32).map(|value| (value % 250) as u8 + 1));
    cases.push(("junk after the clusters", "mkv", "mp4", junk));
    // An Ogg file with a page whose checksum fails in each of its
    // links, and with bytes between pages.
    let page = read("containers/tone-vorbis.ogg");
    let mut pages = page.repeat(40);
    for link in 0..40 {
        let at = link * page.len() + page.len() / 2;
        pages[at] ^= 0x5A;
    }
    pages.splice(page.len()..page.len(), std::iter::repeat_n(0x4Fu8, 70_000));
    cases.push(("pages that fail their checksum", "ogg", "mkv", pages));
    // A transport stream with a megabyte and more of sync bytes that
    // start no packet in it, and its packets shifted after.
    let stream = read("ts/h264-aac.ts");
    let mut broken = stream.repeat(8);
    let middle = (broken.len() / 2 / 188) * 188;
    broken.splice(middle..middle, std::iter::repeat_n(0x47u8, 1_500_001));
    cases.push(("sync bytes without end", "ts", "mkv", broken));
    for (what, from, to, bytes) in cases {
        let (from, to) = (format(from), format(to));
        let expected = whole(&bytes, from, to, &nothing);
        match (&expected, sliced(&bytes, from, to, &nothing, settings)) {
            (Ok(expected), Ok((got, measured))) => {
                assert!(expected.bytes == got.bytes, "{what}: the bytes");
                assert_eq!(expected.warnings, got.warnings, "{what}");
                assert_eq!(expected.losses, got.losses, "{what}");
                // Read once at most, and held only as far as one step asks: the window
                // is the demuxer's read-ahead, or the megabytes one
                // step passes over looking for where the file goes on.
                assert!(measured.fed <= bytes.len() as u64, "{what}: {measured:?}");
                assert!(measured.peak <= bytes.len() as u64, "{what}: {measured:?}");
            }
            (Err(expected), Err(got)) => assert_eq!(*expected, got, "{what}"),
            (expected, got) => panic!(
                "{what}: {:?} and {:?}",
                expected.as_ref().map(|_| ()),
                got.map(|_| ())
            ),
        }
    }
}
