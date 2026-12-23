//! MP3 copied out of the containers, not decoded: a container's MP3
//! track into `.mp3` is its frames byte for byte behind a description
//! frame, and plays to the container's own samples, no more and no
//! fewer (ours, and ffmpeg's where it is installed). LAME's fixtures at
//! every sample rate of the three standards, constant and variable, are
//! put into Matroska with the delay and padding their own description
//! states, crossed into MP4, MOV and M4A, copied out, and decode to what
//! the `.mp3` they came from decodes to. Cuts play the stretch asked for
//! to the sample; damaged, mixed and free-format streams are copied,
//! or declined and encoded, with what was lost said.
#![cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;

use sublime::audio::decode::{self, Options, Planar};
use sublime::converter::{ConvertError, ConvertOptions, FidelityKind, Input};
use sublime::converters::media::{Container, read_media};
use sublime::event::{CollectingSink, Context, Event, amend_bytes};
use sublime::io::isobmff::demux::Mp4Demuxer;
use sublime::io::matroska::MatroskaWriter;
use sublime::io::mp3::header::{Header, Info, read_info};
use sublime::media::stream::{self, Audio, Codec, Collect, Kind, MediaSink, Packet, Track};
use sublime::media::{self, Data, Demuxer};

fn fixture_path(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path)
}

fn fixture(path: &str) -> Vec<u8> {
    fs::read(fixture_path(path)).unwrap_or_else(|_| panic!("fixture {path}"))
}

/// What a conversion wrote and said.
struct Converted {
    bytes: Vec<u8>,
    losses: Vec<String>,
    warnings: Vec<String>,
}

fn try_convert(
    bytes: &[u8],
    from: &str,
    to: &str,
    options: &ConvertOptions,
) -> Result<Converted, ConvertError> {
    let known = sublime::registry::all_formats();
    let from = sublime::format::find_by_id(from, &known).expect("from");
    let to = sublime::format::find_by_id(to, &known).expect("to");
    let plan = sublime::registry::plan(from, to, &Default::default(), false).expect("a plan");
    let [hop] = plan.hops.as_slice() else {
        panic!("{} -> {} is one pair", from.id, to.id);
    };
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, options);
    let mut cursor = Cursor::new(bytes.to_vec());
    let mut output = Vec::new();
    hop.converter
        .convert(Input::Rewindable(&mut cursor), &mut output, &mut context)?;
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
    Ok(Converted {
        bytes: output,
        losses,
        warnings,
    })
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

/// The frames of an MP3 file past an ID3 tag, and what its first says
/// when it describes the rest. Not for free format.
fn mp3_frames(bytes: &[u8]) -> (Option<Info>, Vec<Vec<u8>>) {
    let mut at = sublime::io::id3::tag_length(bytes).unwrap_or(0);
    let mut frames: Vec<Vec<u8>> = Vec::new();
    let mut info = None;
    while let Some(field) = bytes.get(at..at + 4) {
        let Some(header) = Header::parse(field.try_into().unwrap()) else {
            break;
        };
        let length = header.frame_bytes().expect("a stated rate");
        let Some(frame) = bytes.get(at..at + length) else {
            break;
        };
        if frames.is_empty() && info.is_none() {
            info = read_info(&header, frame);
            if info.is_some() {
                at += length;
                continue;
            }
        }
        frames.push(frame.to_vec());
        at += length;
    }
    (info, frames)
}

/// The packets of the `number`th (from one) MP3 track of a file, end to
/// end, read by the stream copies' demuxers.
fn source_stream(bytes: &[u8], from: &str, number: usize) -> Vec<u8> {
    let container = match from {
        "mkv" | "webm" => Some(Container::Matroska),
        "ts" => Some(Container::MpegTs),
        _ => None,
    };
    if let Some(container) = container {
        let mut collect = Collect::default();
        let mut cursor = Cursor::new(bytes);
        let mut source = sublime::audio::Source::seekable(&mut cursor);
        read_media(container, &mut source, &mut collect).expect("demuxes");
        let tracks = collect.header.tracks.iter().enumerate();
        let track = tracks
            .filter(|(_, track)| track.codec == Codec::Mp3)
            .map(|(index, _)| index)
            .nth(number - 1)
            .expect("an MP3 track");
        let packets = collect.packets.iter();
        return packets
            .filter(|packet| packet.track == track)
            .flat_map(|packet| packet.data.clone())
            .collect();
    }
    let mut source: &[u8] = bytes;
    let mut demuxer = Mp4Demuxer::open(&mut source).expect("an MP4 file");
    let tracks = demuxer.media().tracks.iter().enumerate();
    let track = tracks
        .filter(|(_, track)| track.codec == media::Codec::Mp3)
        .map(|(index, _)| index)
        .nth(number - 1)
        .expect("an MP3 track");
    let mut found = Vec::new();
    while let Some(packet) = demuxer.next_packet().expect("a packet") {
        if packet.track != track {
            continue;
        }
        let Data::Range { offset, length } = packet.data else {
            panic!("ranges");
        };
        found.extend_from_slice(&bytes[offset as usize..(offset + length) as usize]);
    }
    found
}

/// Every channel of a decode, by our decoder.
fn decoded(bytes: &[u8], options: Options) -> Vec<Vec<f32>> {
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
    decoded(bytes, Options::default())
}

/// LAME's fixtures whose frames say their length.
const LAME: [&str; 13] = [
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

/// A Matroska file with a track for each of `tracks`: its packets, the
/// samples its decoding is to drop from the start and the end, and its
/// codec.
fn matroska(tracks: &[(Vec<Vec<u8>>, u64, u64, Codec)]) -> Vec<u8> {
    let mut header = stream::Header::default();
    for (index, (packets, delay, _, codec)) in tracks.iter().enumerate() {
        let first = packets.iter().find_map(|packet| {
            let parsed = Header::parse(packet.get(..4)?.try_into().ok()?)?;
            (parsed.layer == 3).then_some(parsed)
        });
        let (rate, channels) = first.map_or((44100, 2), |header| {
            (header.sample_rate(), header.channels() as u16)
        });
        let mut track = Track::new(index as u32 + 1, Kind::Audio, codec.clone(), rate);
        track.codec_delay = delay * 1_000_000_000 / u64::from(rate);
        track.audio = Some(Audio {
            sample_rate: f64::from(rate),
            channels,
            bit_depth: 0,
        });
        header.tracks.push(track);
    }
    let mut output = Vec::new();
    let mut writer = MatroskaWriter::new(&mut output, false);
    writer.start(&header).unwrap();
    for (index, (packets, _, padding, _)) in tracks.iter().enumerate() {
        let mut at = 0;
        for (place, packet) in packets.iter().enumerate() {
            let last = place + 1 == packets.len();
            let samples = Header::parse(packet[..4].try_into().unwrap())
                .map_or(1152, |header| header.samples() as i64);
            writer
                .packet(&Packet {
                    track: index,
                    pts: at,
                    dts: None,
                    duration: Some(samples as u64),
                    keyframe: true,
                    discard_end: if last { *padding } else { 0 },
                    data: packet,
                    origin: None,
                })
                .unwrap();
            at += samples;
        }
    }
    writer.finish().unwrap();
    let amendments = writer.amendments();
    drop(writer);
    for (offset, bytes, _) in amendments {
        let start = offset as usize;
        output[start..start + bytes.len()].copy_from_slice(&bytes);
    }
    output
}

/// What a description's delay and padding have a decoder drop; nothing
/// when it states none, as a decoder takes it.
fn edges(info: Option<Info>) -> (u64, u64) {
    let stated = info.and_then(|info| info.delay);
    stated.map_or((0, 0), |(delay, padding)| {
        (u64::from(delay) + 529, u64::from(padding) - 529)
    })
}

/// How many samples early a cut's copy plays, which it must say; from
/// there on it is `expected`, sample for sample.
fn early_by(copied: &Converted, expected: &[Vec<f32>]) -> usize {
    let ours = whole(&copied.bytes);
    let early = ours[0].len() - expected[0].len();
    for (channel, wanted) in ours.iter().zip(expected) {
        assert!(channel[early..] == wanted[..], "the samples of the cut");
    }
    let said = copied
        .warnings
        .iter()
        .any(|warning| warning.contains("before the start asked for"));
    assert_eq!(said, early > 0, "{early}: {:?}", copied.warnings);
    early
}

/// A LAME fixture, its frames, and a Matroska file of them that has a
/// decoder give what LAME's gives, which drops the decoder's own delay
/// from a file that states none.
fn carried(name: &str) -> (Vec<u8>, Vec<Vec<u8>>, Vec<u8>) {
    let original = fixture(&format!("mp3/lame/{name}.mp3"));
    let (info, frames) = mp3_frames(&original);
    let (mut lead, tail) = edges(info);
    if lead == 0 {
        let header = Header::parse(frames[0][..4].try_into().unwrap()).unwrap();
        let pcm = fixture(&format!("mp3/lame/{name}.pcm")).len() / 2 / header.channels();
        lead = (frames.len() * header.samples() - pcm) as u64;
    }
    let file = matroska(&[(frames.clone(), lead, tail, Codec::Mp3)]);
    (original, frames, file)
}

#[test]
fn the_planner_copies_mp3_and_ends_there() {
    let known = sublime::registry::all_formats();
    let find = |id: &str| sublime::format::find_by_id(id, &known).expect("format");
    for (from, kind) in [
        ("mp4", FidelityKind::Conditional),
        ("mov", FidelityKind::Conditional),
        ("3gp", FidelityKind::Conditional),
        ("m4a", FidelityKind::Conditional),
        ("mkv", FidelityKind::Conditional),
        ("ts", FidelityKind::Conditional),
        // A WebM file is not to hold MP3: its sound is encoded.
        ("webm", FidelityKind::Lossy),
        ("ogg", FidelityKind::Lossy),
    ] {
        let plan = sublime::registry::plan(find(from), find("mp3"), &Default::default(), false)
            .expect("a plan");
        let names: Vec<&str> = plan.hops.iter().map(|hop| hop.name).collect();
        assert_eq!(names, vec![format!("{from}-to-mp3")], "{from}");
        assert_eq!(plan.hops[0].fidelity.kind(), kind, "{from}");
    }
    for from in ["3gp", "ts", "m4a"] {
        for to in ["ogg", "flac", "wav", "aac"] {
            let plan = sublime::registry::plan(find(from), find(to), &Default::default(), false)
                .expect("a plan");
            let names: Vec<&str> = plan.hops.iter().map(|hop| hop.name).collect();
            assert!(!names.contains(&&*format!("{from}-to-mp3")), "{names:?}");
        }
    }
}

#[test]
fn an_mp3_track_is_copied_frame_for_frame() {
    for (name, from) in [
        ("mp4/h264-mp3.mp4", "mp4"),
        ("containers/mp3-only.mka", "mkv"),
        ("containers/laced-mp3.mka", "mkv"),
        ("ts/h264-bframes-mp3.ts", "ts"),
    ] {
        let bytes = fixture(name);
        let converted = convert(&bytes, from, "mp3", &plain());
        let (info, frames) = mp3_frames(&converted.bytes);
        assert_eq!(frames.concat(), source_stream(&bytes, from, 1), "{name}");
        let info = info.expect("a description");
        assert_eq!(info.frames, Some(frames.len() as u32), "{name}");
        // A transport stream says nothing of its encoder's delay.
        assert_eq!(info.delay.is_none(), from == "ts", "{name}");
        assert_eq!(whole(&converted.bytes), whole(&bytes), "{name}");
        let others = converted
            .losses
            .iter()
            .filter(|loss| !loss.contains("track (h264) is left out: one is copied"));
        assert_eq!(others.count(), 0, "{name}: {:?}", converted.losses);
    }
}

/// Every rate of the three standards, constant and variable: into
/// Matroska, MP4, MOV and M4A and out again is the `.mp3` it came from,
/// frame for frame and sample for sample.
#[test]
fn a_stream_put_in_a_container_comes_back() {
    for name in LAME {
        let (original, frames, file) = carried(name);
        let sound = whole(&file);
        let pcm = fixture(&format!("mp3/lame/{name}.pcm"));
        assert_eq!(
            sound.len() * sound[0].len() * 2,
            pcm.len(),
            "{name}: LAME's length"
        );
        let stated = mp3_frames(&original).0;
        if edges(stated) != (0, 0) {
            assert!(whole(&original) == sound, "{name}: the original");
        }
        let copied = convert(&file, "mkv", "mp3", &plain());
        let (info, back) = mp3_frames(&copied.bytes);
        assert!(back == frames, "{name}: the frames");
        if edges(stated) != (0, 0) {
            assert_eq!(edges(info), edges(stated), "{name}");
        }
        assert!(whole(&copied.bytes) == sound, "{name}: the samples");
        assert_eq!(copied.losses, Vec::<String>::new(), "{name}");
        // A WebM file by name, with MP3 in it all the same.
        let named = convert(&file, "webm", "mp3", &plain());
        assert!(named.bytes == copied.bytes, "{name}: as WebM");
        for to in ["mp4", "mov", "m4a"] {
            let crossed = convert(&file, "mkv", to, &plain()).bytes;
            let copied = convert(&crossed, to, "mp3", &plain());
            let (_, back) = mp3_frames(&copied.bytes);
            assert!(back == frames, "{name} by {to}: the frames");
            assert!(
                whole(&copied.bytes) == whole(&crossed),
                "{name} by {to}: the samples"
            );
        }
    }
}

/// A cut plays the very samples the container decodes to over the
/// stretch, though it holds whole frames: also where a frame's data
/// begins many frames back (the lowest rates) and at either end of the
/// file.
#[test]
fn a_cut_plays_the_stretch_to_the_sample() {
    let (mut exact, mut all) = (0, 0);
    for name in LAME {
        let (_, frames, file) = carried(name);
        let mp4 = convert(&file, "mkv", "mp4", &plain()).bytes;
        let length = {
            let info = decode::probe_slice(&mp4).unwrap();
            info.frames.unwrap() as f64 / f64::from(info.sample_rate)
        };
        for (start, end) in [
            (Some(0.0), None),
            (Some(length * 0.3), Some(length * 0.6)),
            (Some(length * 0.51), None),
            (None, Some(length * 0.47)),
            (Some(length * 0.9), Some(length * 2.0)),
        ] {
            for (from, bytes) in [("mkv", &file), ("mp4", &mp4)] {
                let what = format!("{name} in {from}, {start:?} to {end:?}");
                let options = cut(start, end);
                let microseconds = |time: Option<u64>| time.map(|time| time as f64 / 1_000_000.0);
                let expected = decoded(
                    bytes,
                    Options {
                        start: microseconds(options.copy.start),
                        end: microseconds(options.copy.end),
                        ..Options::default()
                    },
                );
                let copied = convert(bytes, from, "mp3", &options);
                let (_, part) = mp3_frames(&copied.bytes);
                assert!(
                    frames.windows(part.len()).any(|run| run == part),
                    "{what}: a run of the source's frames"
                );
                let early = early_by(&copied, &expected);
                assert!(early < 14 * 1152, "{what}: {early}");
                exact += usize::from(early == 0);
                all += 1;
                assert_eq!(copied.losses, Vec::<String>::new(), "{what}");
                assert!(
                    copied.warnings.iter().any(|warning| {
                        warning.contains("cut at whole MP3 frames")
                            && warning.contains("has a player play")
                    }),
                    "{what}: {:?}",
                    copied.warnings
                );
            }
        }
    }
    assert!(exact * 10 > all * 8, "{exact} of {all} to the sample");
    let past = try_convert(&carried(LAME[0]).2, "mkv", "mp3", &cut(Some(1e4), None));
    let error = past.err().expect("nothing there").to_string();
    assert!(error.contains("past the end"), "{error}");
}

/// A transport stream has no delay to state, so a cut near its start
/// says it is not to the sample.
#[test]
fn a_cut_that_cannot_be_exact_says_so() {
    let bytes = fixture("ts/h264-bframes-mp3.ts");
    let copied = convert(&bytes, "ts", "mp3", &cut(Some(0.005), None));
    assert!(
        copied
            .warnings
            .iter()
            .any(|warning| warning.contains("runs from 0.000 s") && warning.contains("cannot")),
        "{:?}",
        copied.warnings
    );
    let later = convert(&bytes, "ts", "mp3", &cut(Some(0.5), Some(1.0)));
    let expected = decoded(
        &bytes,
        Options {
            start: Some(0.5),
            end: Some(1.0),
            ..Options::default()
        },
    );
    // 48 kb/s of stereo: the first frame's data begins five frames back,
    // one more than a player can be told to leave out.
    let early = early_by(&later, &expected);
    assert!(early > 0 && early < 2 * 1152, "{early}");
    let rate = decode::probe_slice(&bytes).unwrap().sample_rate;
    assert_eq!(expected[0].len(), rate as usize / 2);
}

/// Delays an MP3's description has no way to state are a loss; an edit
/// list that starts far into the track leaves out whole frames.
#[test]
fn edges_that_do_not_fit_are_said() {
    let (_, frames, _) = carried("cbr-128-44-joint");
    let file = |lead, tail| matroska(&[(frames.clone(), lead, tail, Codec::Mp3)]);
    let none = convert(&file(0, 0), "mkv", "mp3", &plain());
    assert_eq!(mp3_frames(&none.bytes).0.unwrap().delay, None);
    assert_eq!(whole(&none.bytes)[0].len(), frames.len() * 1152);
    assert_eq!(none.losses, Vec::<String>::new());
    for (lead, tail) in [(100, 0), (0, 100)] {
        let copied = convert(&file(lead, tail), "mkv", "mp3", &plain());
        assert!(mp3_frames(&copied.bytes).1 == frames);
        assert!(
            copied.losses.iter().any(
                |loss| loss.contains(&format!("cuts {lead} samples from the start and {tail}"))
            ),
            "{:?}",
            copied.losses
        );
    }
    for lead in [529, 4624, 4625, 9000] {
        let bytes = file(lead, 40);
        let copied = convert(&bytes, "mkv", "mp3", &plain());
        assert_eq!(copied.losses, Vec::<String>::new(), "{lead}");
        let (_, part) = mp3_frames(&copied.bytes);
        assert_eq!(part.len() == frames.len(), lead <= 4624, "{lead}");
        // The frames left out may hold the data of the first kept.
        let settled = 4 * 1152;
        let (ours, theirs) = (whole(&copied.bytes), whole(&bytes));
        assert_eq!(ours[0].len(), theirs[0].len(), "{lead}");
        assert!(ours[0][settled..] == theirs[0][settled..], "{lead}");
    }
}

#[test]
fn the_chosen_track_is_copied_and_tags_go_along() {
    let (_, first, _) = carried("cbr-128-44-joint");
    let (original, second, _) = carried("mpeg2-22-stereo");
    let (lead, tail) = edges(mp3_frames(&original).0);
    let bytes = matroska(&[
        (first.clone(), 1105, 0, Codec::Mp3),
        (second.clone(), lead, tail, Codec::Mp3),
    ]);
    let copied = convert(&bytes, "mkv", "mp3", &plain());
    assert!(mp3_frames(&copied.bytes).1 == first);
    assert_eq!(
        copied.losses,
        ["a audio track (mp3) is left out: one is copied"]
    );
    let mut options = plain();
    options.copy.audio_track = Some(2);
    let copied = convert(&bytes, "mkv", "mp3", &options);
    assert!(mp3_frames(&copied.bytes).1 == second);
    assert!(whole(&copied.bytes) == whole(&original));
    options.copy.audio_track = Some(3);
    assert!(try_convert(&bytes, "mkv", "mp3", &options).is_err());

    let tagged = fixture("containers/mp3-only.mka");
    let kept = convert(&tagged, "mkv", "mp3", &plain());
    assert!(kept.bytes.starts_with(b"ID3"));
    let mut options = plain();
    options.copy.strip_metadata = true;
    options.bitrate = Some(64);
    let stripped = convert(&tagged, "mkv", "mp3", &options);
    assert!(kept.bytes.ends_with(&stripped.bytes) && !stripped.bytes.starts_with(b"ID3"));
    assert!(
        stripped
            .warnings
            .iter()
            .any(|warning| warning.contains("the MP3 is copied as it is, not encoded")),
        "{:?}",
        stripped.warnings
    );
}

#[test]
fn another_codec_is_still_encoded_and_said() {
    for (name, from, codec) in [
        ("mp4/h264-aac.mp4", "mp4", "aac"),
        ("mp4/alac.m4a", "m4a", "alac"),
        ("containers/flac-only.mka", "mkv", "flac"),
        ("containers/opus-only.webm", "webm", "opus"),
    ] {
        let bytes = fixture(name);
        let made = convert(&bytes, from, "mp3", &plain());
        let said = format!(
            "the audio track ({codec}) is not MP3: it was decoded and encoded again as MP3, with loss"
        );
        assert!(made.losses.contains(&said), "{name}: {:?}", made.losses);
        assert!(!whole(&made.bytes)[0].is_empty(), "{name}");
    }
    // An M4A file's other sound is cut on the way too.
    let made = convert(
        &fixture("mp4/alac.m4a"),
        "m4a",
        "mp3",
        &cut(Some(0.1), Some(0.3)),
    );
    let info = decode::probe_slice(&made.bytes).unwrap();
    let frames = (f64::from(info.sample_rate) * 0.2).round() as u64;
    assert_eq!(info.frames, Some(frames));
}

/// Free format: copied when every frame is of one length, which is how
/// a reader finds them.
#[test]
fn free_format_is_copied_when_a_reader_can_follow_it() {
    let original = fixture("mp3/lame/free-format-44.mp3");
    let start = sublime::io::id3::tag_length(&original).unwrap_or(0);
    // The description LAME writes is a free-format frame as well.
    let header = Header::parse(original[start..start + 4].try_into().unwrap()).unwrap();
    assert_eq!(header.bitrate_index, 0);
    let next = |from: usize| {
        (from + 4..original.len() - 4).find(|at| {
            let field: [u8; 4] = original[*at..at + 4].try_into().unwrap();
            Header::parse(field).is_some_and(|found| {
                found.layer == 3 && found.same_stream(&header) && found.mode == header.mode
            })
        })
    };
    let base = next(start).expect("a second frame") - start - usize::from(header.padding);
    let mut frames = Vec::new();
    let mut at = start;
    let mut info = None;
    while let Some(field) = original.get(at..at + 4) {
        let Some(header) = Header::parse(field.try_into().unwrap()) else {
            break;
        };
        let end = at + base + usize::from(header.padding);
        let Some(frame) = original.get(at..end) else {
            break;
        };
        if at == start {
            info = read_info(&header, frame);
        }
        if at > start || info.is_none() {
            frames.push(frame.to_vec());
        }
        at = end;
    }
    assert!(frames.len() > 10);
    let (lead, tail) = match info.and_then(|info| info.delay) {
        Some(_) => edges(info),
        None => (0, 0),
    };
    let bytes = matroska(&[(frames.clone(), lead, tail, Codec::Mp3)]);
    let copied = convert(&bytes, "mkv", "mp3", &plain());
    assert!(copied.bytes.ends_with(&frames.concat()));
    assert_eq!(copied.losses, Vec::<String>::new());
    assert!(whole(&copied.bytes) == whole(&original));
    // One frame longer than the rest: no reader would find the next.
    let mut uneven = frames;
    uneven[5].push(0);
    let bytes = matroska(&[(uneven, lead, tail, Codec::Mp3)]);
    let made = convert(&bytes, "mkv", "mp3", &plain());
    assert!(
        made.losses
            .iter()
            .any(|loss| loss.contains("free format") && loss.contains("encoded again")),
        "{:?}",
        made.losses
    );
}

#[test]
fn a_stream_that_changes_rate_is_encoded_and_layer_two_refused() {
    let (_, mut frames, _) = carried("cbr-128-44-joint");
    frames.extend(carried("cbr-64-48-mono").1);
    let mixed = matroska(&[(frames, 1105, 0, Codec::Mp3)]);
    let made = convert(&mixed, "mkv", "mp3", &plain());
    assert!(
        made.losses
            .iter()
            .any(|loss| loss
                .contains("changes sample rate or MPEG version on the way: it was decoded")),
        "{:?}",
        made.losses
    );
    let refused = try_convert(&fixture("ts/mpeg2-mp2.ts"), "ts", "mp3", &plain());
    let error = refused.err().expect("Layer II is refused").to_string();
    assert!(error.contains("Layer II"), "{error}");
}

/// Damage in the source: what is no frame is left out, what is short is
/// filled out, both said, and every other frame is the source's.
#[test]
fn damage_is_copied_around_and_said() {
    let (_, frames, _) = carried("cbr-128-44-joint");
    let mut damaged = frames.clone();
    damaged[4] = vec![0x55; 300];
    // A header whose rate is flipped: its length fits nothing.
    damaged[7][2] ^= 0x04;
    damaged[9].truncate(200);
    damaged[11].extend_from_slice(b"stray");
    let bytes = matroska(&[(damaged, 1105, 0, Codec::Mp3)]);
    let copied = convert(&bytes, "mkv", "mp3", &plain());
    let (info, back) = mp3_frames(&copied.bytes);
    assert_eq!(info.unwrap().frames, Some(back.len() as u32));
    let mut expected = frames.clone();
    expected[9][200..].fill(0);
    expected.remove(7);
    expected.remove(4);
    assert!(back == expected);
    for said in [
        "1 damaged MP3 frames are left out",
        "bytes of the track are no MP3 frame",
        "1 MP3 frames cut short in the source are filled out with zeros",
    ] {
        assert!(
            copied.losses.iter().any(|loss| loss.contains(said)),
            "{said}: {:?}",
            copied.losses
        );
    }
    // A file cut short is copied as far as it goes, which is said.
    let file = carried("cbr-320-32-stereo").2;
    let short = convert(&file[..file.len() * 2 / 3], "mkv", "mp3", &plain());
    let (_, some) = mp3_frames(&short.bytes);
    assert!(!some.is_empty() && carried("cbr-320-32-stereo").1.starts_with(&some));
    assert!(
        short.losses.iter().any(|loss| loss.contains("ends inside")),
        "{:?}",
        short.losses
    );
    // Files cut anywhere and with bytes changed: an MP3 or an error.
    let whole_file = carried("vbr-v7-44-mono").2;
    let movie = fixture("mp4/h264-mp3.mp4");
    let transport = fixture("ts/h264-bframes-mp3.ts");
    for (from, bytes) in [("mkv", whole_file), ("mp4", movie), ("ts", transport)] {
        for part in 1..24 {
            let length = bytes.len() * part / 24;
            let _ = try_convert(&bytes[..length], from, "mp3", &plain());
            let mut changed = bytes.clone();
            for step in 0..40 {
                let at = (step * 7919 + part * 104_729) % changed.len();
                changed[at] ^= (part * 37 + step) as u8;
            }
            let options = if part % 2 == 0 {
                plain()
            } else {
                cut(Some(0.1), Some(0.4))
            };
            if let Ok(made) = try_convert(&changed, from, "mp3", &options) {
                let _ = decode::probe_slice(&made.bytes);
            }
        }
    }
}

/// ffmpeg, where it is installed, copies the same frames out and decodes
/// the copy to what it decodes the source to.
#[test]
fn ffmpeg_decodes_the_copy_as_the_source() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        return;
    }
    let directory = std::env::temp_dir().join(format!("sublime-mp3-copy-{}", std::process::id()));
    fs::create_dir_all(&directory).expect("a scratch directory");
    let ffmpeg = |arguments: &[&str]| -> Vec<u8> {
        let output = Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error"])
            .args(arguments)
            .output()
            .expect("ffmpeg runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let mut sources = vec![
        (
            "mp4/h264-mp3.mp4".to_string(),
            "mp4",
            fixture("mp4/h264-mp3.mp4"),
        ),
        ("mka".to_string(), "mkv", fixture("containers/mp3-only.mka")),
        ("ts".to_string(), "ts", fixture("ts/h264-bframes-mp3.ts")),
    ];
    for name in LAME {
        sources.push((name.to_string(), "mkv", carried(name).2));
    }
    for (index, (name, from, bytes)) in sources.iter().enumerate() {
        let source_path = directory.join(format!("{index}.{from}"));
        let copy_path = directory.join(format!("{index}.mp3"));
        let source = source_path.to_string_lossy().into_owned();
        let copy = copy_path.to_string_lossy().into_owned();
        fs::write(&source_path, bytes).expect("writes");
        fs::write(&copy_path, convert(bytes, from, "mp3", &plain()).bytes).expect("writes");
        let packets = ["-vn", "-c", "copy", "-f", "data", "-map", "0:a", "-"];
        let mut arguments = vec!["-i", source.as_str()];
        arguments.extend(packets);
        let theirs = ffmpeg(&arguments);
        let mut arguments = vec!["-i", copy.as_str()];
        arguments.extend(packets);
        assert!(ffmpeg(&arguments) == theirs, "{name}: the frames");
        let pcm = ["-vn", "-f", "f32le", "-"];
        let mut arguments = vec!["-i", source.as_str()];
        arguments.extend(pcm);
        let theirs = ffmpeg(&arguments);
        let mut arguments = vec!["-i", copy.as_str()];
        arguments.extend(pcm);
        let ours = ffmpeg(&arguments);
        // ffmpeg does not cut the padding an MP4's edit list cuts; the
        // copy says it in a way it reads.
        if *from == "mp4" {
            assert!(!ours.is_empty() && theirs.starts_with(&ours), "{name}");
        } else {
            assert!(ours == theirs, "{name}: the samples");
        }
        let expected = whole(&fs::read(&copy_path).unwrap());
        assert_eq!(
            ours.len(),
            expected.len() * expected[0].len() * 4,
            "{name}: the length"
        );
        // A cut is a run of the whole decode, sample for sample.
        let cut_path = directory.join(format!("{index}-cut.mp3"));
        let cut_bytes = convert(bytes, from, "mp3", &cut(Some(0.25), Some(0.4))).bytes;
        fs::write(&cut_path, &cut_bytes).expect("writes");
        let cut_name = cut_path.to_string_lossy().into_owned();
        let mut arguments = vec!["-i", cut_name.as_str()];
        arguments.extend(pcm);
        let part = ffmpeg(&arguments);
        let info = decode::probe_slice(&cut_bytes).unwrap();
        let rate = f64::from(info.sample_rate);
        let width = usize::from(info.channels) * 4;
        let first = (0.25 * rate).round() as usize * width;
        let last = ((0.4 * rate).round() as usize * width).min(ours.len());
        let early = part.len() - (last - first);
        assert!(early < 14 * 1152 * width, "{name}: {early}");
        assert!(part[early..] == ours[first..last], "{name}: the cut");
    }
    let _ = fs::remove_dir_all(&directory);
}
