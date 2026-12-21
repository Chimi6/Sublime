//! AAC copied between the containers and ADTS, not decoded: a
//! container's AAC track into `.aac` is its access units byte for byte
//! behind ADTS headers (MP4, MOV, 3GP, M4A, Matroska, MPEG-TS; AAC-LC,
//! HE-AAC and HE-AAC v2), decodes to the source's samples (ours, and
//! ffmpeg's where it is installed), and an ADTS stream into M4A and back
//! is the same frames. The planner takes the copy, and a track of
//! another codec is still decoded and encoded.
#![cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;

use sublime::audio::decode::{self, Options, Planar};
use sublime::converter::{ConvertOptions, FidelityKind, Input};
use sublime::converters::media::{Container, read_media};
use sublime::event::{CollectingSink, Context, Event, amend_bytes};
use sublime::io::aac::AdtsHeader;
use sublime::io::isobmff::demux::Mp4Demuxer;
use sublime::media::stream::{Codec as StreamCodec, Collect};
use sublime::media::{Codec, Data, Demuxer};

fn fixture(path: &str) -> Vec<u8> {
    let full = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path);
    fs::read(&full).unwrap_or_else(|_| panic!("fixture {}", full.display()))
}

/// What a conversion wrote and said.
struct Converted {
    bytes: Vec<u8>,
    losses: Vec<String>,
    warnings: Vec<String>,
}

/// Converts `bytes` from `from` to `to` by the plan the command line
/// takes, which must be one pair.
fn convert(bytes: &[u8], from: &str, to: &str, options: &ConvertOptions) -> Converted {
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
        .convert(Input::Rewindable(&mut cursor), &mut output, &mut context)
        .unwrap_or_else(|error| panic!("{} converts: {error}", hop.name));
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
    Converted {
        bytes: output,
        losses,
        warnings,
    }
}

/// The frames of an ADTS stream, past an ID3 tag: each one's header and
/// the access unit after it.
fn adts_frames(bytes: &[u8]) -> Vec<(AdtsHeader, Vec<u8>)> {
    let mut at = sublime::io::id3::tag_length(bytes).unwrap_or(0);
    let mut frames = Vec::new();
    while at < bytes.len() {
        let header = AdtsHeader::parse(&bytes[at..]).expect("an ADTS header");
        let end = at + header.frame_bytes;
        let unit = bytes[at + header.payload_start()..end].to_vec();
        frames.push((header, unit));
        at = end;
    }
    frames
}

fn units(frames: &[(AdtsHeader, Vec<u8>)]) -> Vec<Vec<u8>> {
    frames.iter().map(|(_, unit)| unit.clone()).collect()
}

/// The access units of the `number`th (from one) AAC track of a file,
/// read by the stream copies' demuxers, and its AudioSpecificConfig.
fn source_units(bytes: &[u8], name: &str, number: usize) -> (Vec<Vec<u8>>, Vec<u8>) {
    let extension = name.rsplit('.').next().unwrap_or("");
    let container = match extension {
        "mkv" => Some(Container::Matroska),
        "ts" => Some(Container::MpegTs),
        _ => None,
    };
    if let Some(container) = container {
        let mut collect = Collect::default();
        let mut cursor = Cursor::new(bytes);
        let mut source = sublime::audio::Source::seekable(&mut cursor);
        read_media(container, &mut source, &mut collect).expect("demuxes");
        let track = collect
            .header
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| track.codec == StreamCodec::Aac)
            .map(|(index, _)| index)
            .nth(number - 1)
            .expect("an AAC track");
        let private = collect.header.tracks[track].private.clone();
        let found = collect
            .packets
            .iter()
            .filter(|packet| packet.track == track)
            .map(|packet| packet.data.clone())
            .collect();
        return (found, private);
    }
    let mut source: &[u8] = bytes;
    let mut demuxer = Mp4Demuxer::open(&mut source).expect("an MP4 file");
    let track = demuxer
        .media()
        .tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| track.codec == Codec::Aac)
        .map(|(index, _)| index)
        .nth(number - 1)
        .expect("an AAC track");
    let private = demuxer.media().tracks[track].config.clone();
    let mut found = Vec::new();
    while let Some(packet) = demuxer.next_packet().expect("a packet") {
        if packet.track != track {
            continue;
        }
        let data = match packet.data {
            Data::Bytes(data) => data,
            Data::Range { offset, length } => {
                bytes[offset as usize..(offset + length) as usize].to_vec()
            }
        };
        found.push(data);
    }
    (found, private)
}

/// Every channel of the whole decode, by our decoder.
fn decoded(bytes: &[u8]) -> Vec<Vec<f32>> {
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

/// Where in `longer` the frames of `shorter` lie, every channel bit for
/// bit, if they do.
fn found_at(longer: &[Vec<f32>], shorter: &[Vec<f32>]) -> Option<usize> {
    let frames = shorter.first().map_or(0, Vec::len);
    let total = longer.first().map_or(0, Vec::len);
    (0..=total.checked_sub(frames)?).find(|offset| {
        longer.len() == shorter.len()
            && longer
                .iter()
                .zip(shorter)
                .all(|(long, short)| long[*offset..*offset + frames] == short[..])
    })
}

/// The fixtures with an AAC track, the container they are read as, and
/// the object type of the stream: 2 for AAC-LC, 5 for HE-AAC, 29 v2.
const SOURCES: [(&str, &str); 10] = [
    ("mp4/h264-aac.mp4", "mp4"),
    ("mp4/h264-aac-fragmented.mp4", "mp4"),
    ("mp4/h264-aac.mov", "mov"),
    ("mp4/phone.3gp", "3gp"),
    ("aac/lc-96-44.m4a", "m4a"),
    ("aac/he-64-48-stereo.m4a", "m4a"),
    ("aac/he2-32-44.m4a", "m4a"),
    ("containers/h264-aac-srt.mkv", "mkv"),
    ("ts/h264-aac.ts", "ts"),
    ("aac/he2-24-48.ts", "ts"),
];

fn strip() -> ConvertOptions {
    let mut options = ConvertOptions::default();
    options.copy.strip_metadata = true;
    options
}

#[test]
fn the_planner_copies_aac_into_adts() {
    let known = sublime::registry::all_formats();
    let find = |id: &str| sublime::format::find_by_id(id, &known).expect("format");
    for from in ["mp4", "mov", "3gp", "m4a", "mkv", "ts"] {
        let plan = sublime::registry::plan(find(from), find("aac"), &Default::default(), false)
            .expect("a plan");
        let names: Vec<&str> = plan.hops.iter().map(|hop| hop.name).collect();
        assert_eq!(names, vec![format!("{from}-to-aac")], "{from}");
        assert_eq!(plan.hops[0].fidelity.kind(), FidelityKind::Conditional);
    }
    let plan = sublime::registry::plan(find("aac"), find("m4a"), &Default::default(), false)
        .expect("a plan");
    assert_eq!(plan.hops[0].name, "aac-to-m4a");
    assert_eq!(plan.hops[0].fidelity.kind(), FidelityKind::Conditional);
    // A copy into ADTS ends a plan: the sound of a 3GP file goes into
    // Ogg by decoding it, not by its AAC copied and then decoded.
    for from in ["3gp", "ts"] {
        let plan = sublime::registry::plan(find(from), find("ogg"), &Default::default(), false)
            .expect("a plan");
        let names: Vec<&str> = plan.hops.iter().map(|hop| hop.name).collect();
        assert!(!names.contains(&&*format!("{from}-to-aac")), "{names:?}");
    }
    // A WebM, Ogg or Opus file holds no AAC: into ADTS is encoding.
    let plan = sublime::registry::plan(find("webm"), find("aac"), &Default::default(), false)
        .expect("a plan");
    assert_eq!(plan.hops[0].fidelity.kind(), FidelityKind::Lossy);
}

#[test]
fn an_aac_track_is_copied_unit_for_unit() {
    for (name, from) in SOURCES {
        let bytes = fixture(name);
        let (expected, private) = source_units(&bytes, name, 1);
        let converted = convert(&bytes, from, "aac", &strip());
        let frames = adts_frames(&converted.bytes);
        assert_eq!(units(&frames), expected, "{name}");
        let config = sublime::io::aac::Config::parse(&private).expect("a setup");
        for (header, _) in &frames {
            // The core's object type and rate, as the setup states them.
            assert_eq!(header.profile, 1, "{name}");
            assert_eq!(header.frequency_index, config.frequency_index, "{name}");
            assert_eq!(header.channel_config, config.channel_config, "{name}");
            assert!(!header.protected, "{name}");
        }
        // The copy decodes to the source's samples, the priming the
        // source's edit list cut and its padding kept.
        let source = decoded(&bytes);
        let copy = decoded(&converted.bytes);
        let offset = found_at(&copy, &source);
        assert!(
            offset.is_some(),
            "{name}: the decoded copy holds the source's samples"
        );
        let lead = offset.unwrap_or(0);
        let said = converted
            .losses
            .iter()
            .any(|loss| loss.contains(&format!("cuts {lead} frames of the encoder's priming")));
        assert!(lead == 0 || said, "{name}: {:?}", converted.losses);
    }
}

#[test]
fn he_aac_in_matroska_is_copied_too() {
    // HE-AAC and HE-AAC v2 carried from M4A into Matroska by the stream
    // copy, then into ADTS.
    for name in ["aac/he-64-48-stereo.m4a", "aac/he2-32-44.m4a"] {
        let bytes = fixture(name);
        let matroska = convert(&bytes, "m4a", "mkv", &ConvertOptions::default()).bytes;
        let (expected, _) = source_units(&bytes, name, 1);
        let (carried, _) = source_units(&matroska, "carried.mkv", 1);
        assert_eq!(carried, expected, "{name}");
        let converted = convert(&matroska, "mkv", "aac", &ConvertOptions::default());
        assert_eq!(units(&adts_frames(&converted.bytes)), expected, "{name}");
        let source = decoded(&bytes);
        let copy = decoded(&converted.bytes);
        assert!(found_at(&copy, &source).is_some(), "{name}");
        // 48 kHz (HE-AAC, a 24 kHz core) and 44.1 kHz (a 22.05 kHz core).
        assert_eq!(copy.len(), 2, "{name}");
    }
}

#[test]
fn the_chosen_track_is_copied_and_tags_kept() {
    let bytes = fixture("mp4/two-audio.mp4");
    let mut options = ConvertOptions::default();
    options.copy.audio_track = Some(2);
    let converted = convert(&bytes, "mp4", "aac", &options);
    let (second, _) = source_units(&bytes, "two-audio.mp4", 2);
    let (first, _) = source_units(&bytes, "two-audio.mp4", 1);
    assert_ne!(first, second);
    assert_eq!(units(&adts_frames(&converted.bytes)), second);
    assert!(
        converted
            .losses
            .iter()
            .any(|loss| loss.contains("left out")),
        "{:?}",
        converted.losses
    );
    // Tags are dropped, a loss: some players (Firefox) refuse an ADTS
    // stream behind an ID3 tag. They go into one only when asked.
    let tagged = fixture("mp4/aac-tags-cover.m4a");
    let plain = convert(&tagged, "m4a", "aac", &ConvertOptions::default());
    assert!(AdtsHeader::parse(&plain.bytes).is_some());
    assert!(
        plain
            .losses
            .iter()
            .any(|loss| loss == sublime::io::aacenc::TAGS_DROPPED),
        "{:?}",
        plain.losses
    );
    let asked = ConvertOptions {
        adts_tags: true,
        ..ConvertOptions::default()
    };
    let kept = convert(&tagged, "m4a", "aac", &asked);
    assert!(kept.bytes.starts_with(b"ID3"));
    assert!(
        !kept
            .losses
            .iter()
            .any(|loss| loss == sublime::io::aacenc::TAGS_DROPPED)
    );
    let stripped = convert(&tagged, "m4a", "aac", &strip());
    assert!(!stripped.bytes.starts_with(b"ID3"));
    assert!(
        !stripped
            .losses
            .iter()
            .any(|loss| loss == sublime::io::aacenc::TAGS_DROPPED)
    );
    assert_eq!(
        units(&adts_frames(&kept.bytes)),
        units(&adts_frames(&stripped.bytes))
    );
    assert_eq!(plain.bytes, stripped.bytes);
}

#[test]
fn a_cut_keeps_whole_frames() {
    for (name, from) in [
        ("aac/lc-96-44.m4a", "m4a"),
        ("containers/h264-aac-srt.mkv", "mkv"),
        ("aac/he2-24-48.ts", "ts"),
    ] {
        let bytes = fixture(name);
        let whole = convert(&bytes, from, "aac", &strip());
        let all = units(&adts_frames(&whole.bytes));
        let mut options = strip();
        options.copy.start = Some(200_000);
        options.copy.end = Some(400_000);
        let cut = convert(&bytes, from, "aac", &options);
        let part = units(&adts_frames(&cut.bytes));
        assert!(!part.is_empty() && part.len() < all.len(), "{name}");
        let at = all
            .windows(part.len())
            .position(|window| window == part.as_slice());
        assert!(
            at.is_some(),
            "{name}: the cut is a run of the source's frames"
        );
        assert!(
            cut.warnings
                .iter()
                .any(|warning| warning.contains("whole AAC frames")),
            "{name}: {:?}",
            cut.warnings
        );
    }
}

#[test]
fn another_codec_is_still_encoded() {
    let bytes = fixture("mp4/h264-mp3.mp4");
    let converted = convert(&bytes, "mp4", "aac", &ConvertOptions::default());
    let frames = adts_frames(&converted.bytes);
    assert!(!frames.is_empty());
    let decoded = decoded(&converted.bytes);
    assert!(!decoded.is_empty() && !decoded[0].is_empty());
}

#[test]
fn adts_into_m4a_and_back_is_the_same_frames() {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/aac");
    let mut names: Vec<String> = fs::read_dir(directory)
        .expect("fixtures")
        .filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().into_owned()))
        .filter(|name| name.ends_with(".aac"))
        .collect();
    names.sort();
    assert!(names.len() >= 10);
    for name in names {
        let bytes = fixture(&format!("aac/{name}"));
        let source = adts_frames(&bytes);
        let m4a = convert(&bytes, "aac", "m4a", &ConvertOptions::default());
        assert!(
            m4a.warnings
                .iter()
                .any(|warning| warning.contains("no edit list")),
            "{name}"
        );
        let (inside, _) = source_units(&m4a.bytes, "copy.m4a", 1);
        assert_eq!(inside, units(&source), "{name}");
        let back = convert(&m4a.bytes, "m4a", "aac", &ConvertOptions::default());
        let returned = adts_frames(&back.bytes);
        assert_eq!(units(&returned), units(&source), "{name}");
        for ((theirs, _), (ours, _)) in source.iter().zip(&returned) {
            assert_eq!(theirs.profile, ours.profile, "{name}");
            assert_eq!(theirs.frequency_index, ours.frequency_index, "{name}");
            assert_eq!(theirs.channel_config, ours.channel_config, "{name}");
        }
        // The M4A file decodes as the ADTS stream does.
        assert_eq!(decoded(&m4a.bytes), decoded(&bytes), "{name}");
    }
}

/// ffmpeg, where it is installed, decodes the copy to what it decodes
/// the source to, the priming the source's edit list cut ahead; and its
/// own copy of the stream into ADTS is ours byte for byte.
#[test]
fn ffmpeg_decodes_the_copy_as_the_source() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        return;
    }
    let directory = std::env::temp_dir().join(format!("sublime-aac-copy-{}", std::process::id()));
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
    for (index, (name, from)) in SOURCES.iter().enumerate() {
        let source_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        let source = source_path.to_string_lossy().into_owned();
        let converted = convert(&fixture(name), from, "aac", &strip());
        let copy_path = directory.join(format!("{index}.aac"));
        fs::write(&copy_path, &converted.bytes).expect("writes");
        let copy = copy_path.to_string_lossy().into_owned();
        let pcm = ["-f", "s16le", "-ac", "2", "-"];
        let mut arguments = vec!["-i", source.as_str(), "-vn"];
        arguments.extend(pcm);
        let theirs = ffmpeg(&arguments);
        let mut arguments = vec!["-i", copy.as_str()];
        arguments.extend(pcm);
        let ours = ffmpeg(&arguments);
        let found = (0..ours.len().saturating_sub(theirs.len()) + 1)
            .step_by(4)
            .any(|offset| ours[offset..offset + theirs.len()] == theirs[..]);
        assert!(found, "{name}: ffmpeg decodes the copy as the source");
        // A transport stream's ADTS headers are its own (their buffer
        // fullness); elsewhere ffmpeg writes the headers ours are.
        if *from != "ts" {
            let theirs = ffmpeg(&[
                "-i",
                source.as_str(),
                "-vn",
                "-c:a",
                "copy",
                "-map_metadata",
                "-1",
                "-f",
                "adts",
                "-",
            ]);
            assert!(theirs == converted.bytes, "{name}: ffmpeg's copy is ours");
        }
    }
    let _ = fs::remove_dir_all(&directory);
}
