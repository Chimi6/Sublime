//! The MP4, MOV and M4A reader and writers against files ffmpeg wrote
//! (`scripts/gen-media-fixtures.sh`). Every fixture demuxes to the packets
//! ffmpeg reads from it (`expected.txt`: a count and an MD5 a stream);
//! every fixture copied into every container, in every layout, still
//! holds those packets with their times; the stream-copy options do what
//! they say; the push muxer writes files that read back; and no damaged
//! file panics.
#![cfg(any(feature = "media", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::TagKey;
use sublime::converter::{ConvertError, ConvertOptions, Input};
use sublime::converters::container;
use sublime::event::{Context, Event, Sink};
use sublime::io::flac::md5::Md5;
use sublime::io::isobmff::demux::{self, Mp4Demuxer};
use sublime::io::isobmff::mux::{Brand, Layout, Mp4Writer, PacketTime, WriterOptions};
use sublime::media::options::{CopyOptions, Layout as CopyLayout};
use sublime::media::{Data, Demuxer, Media, Source, TrackKind};
use sublime::registry;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mp4")
}

struct Stream {
    kind: String,
    codec: String,
    packets: usize,
    md5: String,
}

struct Expected {
    name: String,
    rotation: u16,
    streams: Vec<Stream>,
}

impl Expected {
    fn bytes(&self) -> Vec<u8> {
        fs::read(fixture_dir().join(&self.name)).expect("fixture")
    }

    fn format(&self) -> &'static str {
        match self.name.rsplit('.').next().expect("extension") {
            "mov" => "mov",
            "m4a" => "m4a",
            "3gp" => "3gp",
            _ => "mp4",
        }
    }
}

fn expectations() -> Vec<Expected> {
    let listing = fs::read_to_string(fixture_dir().join("expected.txt")).expect("expected.txt");
    let mut all = Vec::new();
    for line in listing.lines().filter(|line| !line.starts_with('#')) {
        let mut fields = line.split(' ');
        let name = fields.next().expect("name").to_string();
        let rotation = fields.next().expect("rotation").parse().expect("rotation");
        let streams = fields
            .map(|field| {
                let parts: Vec<&str> = field.split(':').collect();
                Stream {
                    kind: parts[0].to_string(),
                    codec: parts[1].to_string(),
                    packets: parts[2].parse().expect("packets"),
                    md5: parts[3].to_string(),
                }
            })
            // Cover art, which ffmpeg shows as a picture stream.
            .filter(|stream| stream.codec != "png")
            .collect();
        all.push(Expected {
            name,
            rotation,
            streams,
        });
    }
    assert!(all.len() >= 20, "the fixtures are listed");
    all
}

/// What a file holds, read by our demuxer: the description, and for each
/// track its packets' count, their bytes' MD5, and their times.
struct Read {
    media: Media,
    tracks: Vec<TrackRead>,
}

#[derive(Debug, PartialEq, Eq, Clone)]
struct TrackRead {
    packets: usize,
    md5: String,
    /// Each packet's decode time, presentation time and key flag.
    times: Vec<(i64, i64, bool)>,
    duration: i64,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read(bytes: &[u8]) -> Result<Read, sublime::media::MediaError> {
    let mut source: &[u8] = bytes;
    let mut demuxer = Mp4Demuxer::open(&mut source)?;
    let media = demuxer.media().clone();
    let mut hashes: Vec<Md5> = media.tracks.iter().map(|_| Md5::default()).collect();
    let mut tracks: Vec<TrackRead> = media
        .tracks
        .iter()
        .map(|_| TrackRead {
            packets: 0,
            md5: String::new(),
            times: Vec::new(),
            duration: 0,
        })
        .collect();
    let mut last = vec![i64::MIN; media.tracks.len()];
    while let Some(packet) = demuxer.next_packet()? {
        let Data::Range { offset, length } = packet.data else {
            panic!("a file's packets are ranges");
        };
        let mut data = vec![0u8; length as usize];
        source.read_at(offset, &mut data)?;
        hashes[packet.track].update(&data);
        let track = &mut tracks[packet.track];
        assert!(
            packet.dts >= last[packet.track],
            "decode times never go back"
        );
        last[packet.track] = packet.dts;
        track.packets += 1;
        track.times.push((packet.dts, packet.pts, packet.keyframe));
        track.duration += i64::from(packet.duration);
    }
    for (track, hash) in tracks.iter_mut().zip(hashes) {
        track.md5 = hex(&hash.finish());
    }
    Ok(Read { media, tracks })
}

/// Our name for a codec as ffmpeg names it.
fn our_codec(ffmpeg: &str) -> &str {
    match ffmpeg {
        "mov_text" => "text",
        name if name.starts_with("pcm_") => "pcm",
        name => name,
    }
}

#[test]
fn every_fixture_reads_as_ffmpeg_reads_it() {
    for expected in expectations() {
        let name = &expected.name;
        let found = read(&expected.bytes()).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(found.tracks.len(), expected.streams.len(), "{name}: tracks");
        for (index, stream) in expected.streams.iter().enumerate() {
            let track = &found.media.tracks[index];
            assert_eq!(track.kind.name(), stream.kind, "{name}: track {index}");
            assert_eq!(
                track.codec.name(),
                our_codec(&stream.codec),
                "{name}: track {index}"
            );
            // ffmpeg leaves out a subtitle track's closing empty sample.
            if track.kind == TrackKind::Subtitle {
                assert_eq!(found.tracks[index].packets, stream.packets + 1, "{name}");
                continue;
            }
            assert_eq!(
                found.tracks[index].md5, stream.md5,
                "{name}: track {index} bytes"
            );
            // ffmpeg cuts uncompressed audio into packets of its own.
            if track.frame.is_none() {
                assert_eq!(
                    found.tracks[index].packets, stream.packets,
                    "{name}: track {index}"
                );
            }
            if let Some(video) = track.video {
                assert_eq!(video.rotation, expected.rotation, "{name}: rotation");
                assert_eq!((video.width, video.height), (64, 64), "{name}: size");
            }
            if track.kind != TrackKind::Subtitle {
                let seconds = found.tracks[index].duration as f64 / f64::from(track.timescale);
                assert!(
                    (0.9..1.2).contains(&seconds),
                    "{name}: track {index} lasts {seconds}"
                );
            }
        }
    }
}

/// A conversion's output, its losses and its warnings.
type Converted = (Vec<u8>, Vec<String>, Vec<String>);

/// Converts `bytes` between two container formats with `copy`'s options:
/// the output, its losses and its warnings.
fn convert(
    bytes: &[u8],
    from: &str,
    to: &str,
    copy: CopyOptions,
) -> Result<Converted, ConvertError> {
    let known = registry::all_formats();
    let from = sublime::format::find_by_id(from, &known).expect("from");
    let to = sublime::format::find_by_id(to, &known).expect("to");
    let plan = registry::plan(from, to, &Default::default(), false).expect("a path");
    assert_eq!(plan.hops.len(), 1);
    let options = ConvertOptions {
        copy,
        ..ConvertOptions::default()
    };
    let mut sink = Gather::default();
    let mut context = Context::new(&mut sink, &options);
    let mut input = Cursor::new(bytes);
    let mut output = Vec::new();
    plan.hops[0]
        .converter
        .convert(Input::Rewindable(&mut input), &mut output, &mut context)?;
    assert!(
        context.amendments.is_empty(),
        "a planned file needs nothing written back"
    );
    Ok((output, sink.losses, sink.warnings))
}

/// What a conversion said.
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

/// The tracks of `source` a copy into `to` keeps.
fn kept(source: &Read, from: &str, to: &str) -> Vec<usize> {
    let crosses = (from == "mov") != (to == "mov");
    (0..source.tracks.len())
        .filter(|index| match source.media.tracks[*index].kind {
            TrackKind::Audio => true,
            TrackKind::Video => to != "m4a",
            // `tx3g` crosses between MP4 and QuickTime as it is.
            TrackKind::Subtitle => to != "m4a",
            _ => !crosses && to != "m4a",
        })
        .collect()
}

#[test]
fn every_fixture_survives_every_container_and_layout() {
    for expected in expectations() {
        let bytes = expected.bytes();
        let source = read(&bytes).expect("reads");
        let from = expected.format();
        for to in ["mp4", "mov", "m4a"] {
            for layout in [
                CopyLayout::FastStart,
                CopyLayout::End,
                CopyLayout::Fragmented,
            ] {
                let what = format!("{} -> {to} ({})", expected.name, layout.name());
                let constant = source
                    .media
                    .tracks
                    .iter()
                    .any(|track| track.frame.is_some());
                let copy = CopyOptions {
                    layout: Some(layout),
                    drop_unsupported: true,
                    ..CopyOptions::default()
                };
                let result = convert(&bytes, from, to, copy);
                let keeps = kept(&source, from, to);
                if keeps.is_empty() {
                    assert!(result.is_err(), "{what}: nothing to keep");
                    continue;
                }
                let (output, losses, _) = result.unwrap_or_else(|error| panic!("{what}: {error}"));
                let found =
                    read(&output).unwrap_or_else(|error| panic!("{what}: rereads: {error}"));
                assert_eq!(found.tracks.len(), keeps.len(), "{what}: tracks");
                assert_eq!(
                    losses.is_empty(),
                    keeps.len() == source.tracks.len() && {
                        // Cover art and free tags do not fit QuickTime.
                        !(to == "mov" && expected.name == "aac-tags-cover.m4a")
                    },
                    "{what}: {losses:?}"
                );
                for (out_index, index) in keeps.into_iter().enumerate() {
                    let before = &source.tracks[index];
                    let after = &found.tracks[out_index];
                    assert_eq!(after.md5, before.md5, "{what}: track {index} bytes");
                    let track_before = &source.media.tracks[index];
                    let track_after = &found.media.tracks[out_index];
                    assert_eq!(track_after.codec, track_before.codec, "{what}: codec");
                    assert_eq!(
                        track_after.config, track_before.config,
                        "{what}: configuration"
                    );
                    assert_eq!(track_after.video, track_before.video, "{what}: picture");
                    assert_eq!(track_after.timescale, track_before.timescale, "{what}");
                    assert_eq!(track_after.language, track_before.language, "{what}");
                    assert_eq!(after.duration, before.duration, "{what}: duration");
                    if !constant {
                        // A fragmented source's first decode time moves
                        // into an edit; within a track the steps hold.
                        let steps = |track: &TrackRead| -> Vec<(i64, i64, bool)> {
                            let first = track.times.first().map_or(0, |time| time.0);
                            track
                                .times
                                .iter()
                                .map(|(dts, pts, key)| (dts - first, pts - first, *key))
                                .collect()
                        };
                        assert_eq!(steps(after), steps(before), "{what}: track {index} times");
                    }
                    if layout != CopyLayout::Fragmented || !track_before.edits.is_empty() {
                        let media_times = |track: &sublime::media::Track| -> Vec<Option<i64>> {
                            track.edits.iter().map(|edit| edit.media_time).collect()
                        };
                        assert_eq!(
                            media_times(track_after),
                            media_times(track_before),
                            "{what}: edits"
                        );
                    }
                }
                // Faststart: the index is before the media.
                let moov = output
                    .windows(4)
                    .position(|window| window == b"moov")
                    .expect("moov");
                let mdat = output
                    .windows(4)
                    .position(|window| window == b"mdat")
                    .expect("mdat");
                assert_eq!(
                    moov < mdat,
                    layout != CopyLayout::End,
                    "{what}: index place"
                );
            }
        }
    }
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixture_dir().join(name)).expect("fixture")
}

#[test]
fn tracks_are_left_out_on_request() {
    let bytes = fixture("two-audio.mp4");
    let source = read(&bytes).unwrap();
    let mute = CopyOptions {
        no_audio: true,
        ..CopyOptions::default()
    };
    let (output, losses, _) = convert(&bytes, "mp4", "mp4", mute).unwrap();
    let found = read(&output).unwrap();
    assert_eq!(found.tracks.len(), 1);
    assert_eq!(found.media.tracks[0].kind, TrackKind::Video);
    assert_eq!(found.tracks[0], source.tracks[0]);
    assert_eq!(losses.len(), 2, "{losses:?}");

    let second = CopyOptions {
        audio_track: Some(2),
        ..CopyOptions::default()
    };
    let (output, losses, _) = convert(&bytes, "mp4", "m4a", second).unwrap();
    let found = read(&output).unwrap();
    assert_eq!(found.tracks.len(), 1);
    assert_eq!(found.tracks[0].md5, source.tracks[2].md5);
    assert_eq!(found.media.tracks[0].language, "fra");
    assert_eq!(losses.len(), 2, "{losses:?}");
    assert_eq!(&output[4..12], b"ftypM4A ");

    let third = CopyOptions {
        audio_track: Some(3),
        ..CopyOptions::default()
    };
    assert!(convert(&bytes, "mp4", "m4a", third).is_err());
    let neither = CopyOptions {
        no_audio: true,
        no_video: true,
        ..CopyOptions::default()
    };
    assert!(convert(&bytes, "mp4", "mp4", neither).is_err());
    let no_video = CopyOptions {
        no_video: true,
        ..CopyOptions::default()
    };
    let (output, _, _) = convert(&bytes, "mp4", "mov", no_video).unwrap();
    assert_eq!(read(&output).unwrap().tracks.len(), 2);
}

/// `--no-subtitles` leaves the subtitle track out of a copy, with its
/// loss; the text track that names the chapters is no subtitle, and stays linked to the picture.
#[test]
fn subtitles_are_left_out_on_request_and_chapters_stay() {
    let bytes = fixture("subtitle.mp4");
    let source = read(&bytes).unwrap();
    let without = || CopyOptions {
        no_subtitles: true,
        ..CopyOptions::default()
    };
    let said = "the subtitle track (text) was left out".to_string();
    for to in ["mp4", "mov"] {
        let (output, losses, _) = convert(&bytes, "mp4", to, without()).unwrap();
        let found = read(&output).unwrap();
        assert_eq!(found.tracks, source.tracks[..2], "{to}");
        assert!(losses.contains(&said), "{to}: {losses:?}");
    }
    // Not asked to, both keep them.
    for to in ["mp4", "mov"] {
        let (output, _, _) = convert(&bytes, "mp4", to, CopyOptions::default()).unwrap();
        assert_eq!(read(&output).unwrap().tracks.len(), 3, "{to}");
    }

    // The same movie with chapters.
    let mut from: &[u8] = &bytes;
    let mut demuxer = Mp4Demuxer::open(&mut from).unwrap();
    let options = WriterOptions {
        brand: Brand::Mp4,
        layout: Layout::End,
        metadata: Default::default(),
    };
    let mut writer = Mp4Writer::new(demuxer.media().tracks.clone(), options).unwrap();
    writer.set_chapters(vec![sublime::media::stream::Chapter {
        start: 0,
        end: None,
        title: "One".to_string(),
        language: String::new(),
    }]);
    let mut chaptered = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let Data::Range { offset, length } = packet.data else {
            panic!("ranges");
        };
        let time = PacketTime {
            dts: packet.dts,
            pts: packet.pts,
            duration: Some(packet.duration),
            keyframe: packet.keyframe,
        };
        let data = &bytes[offset as usize..(offset + length) as usize];
        writer
            .write(packet.track, time, data, &mut chaptered)
            .unwrap();
    }
    for patch in writer.finish(&mut chaptered).unwrap().patches {
        let start = patch.offset as usize;
        chaptered[start..start + patch.bytes.len()].copy_from_slice(&patch.bytes);
    }
    let linked = |file: &[u8]| {
        let mut source: &[u8] = file;
        let movie = demux::read(&mut source).unwrap();
        let ids: Vec<u32> = movie.tracks.iter().map(|table| table.track.id).collect();
        let chapters: Vec<u32> = movie
            .tracks
            .iter()
            .filter_map(|table| table.tref.as_deref())
            .map(|tref| {
                assert_eq!(&tref[4..8], b"chap");
                u32::from_be_bytes(tref[8..12].try_into().unwrap())
            })
            .collect();
        (ids, chapters)
    };
    let (ids, chapters) = linked(&chaptered);
    assert_eq!(ids.len(), 4);
    assert!(!chapters.is_empty() && chapters.iter().all(|id| *id == 4));
    let (output, losses, _) = convert(&chaptered, "mp4", "mp4", without()).unwrap();
    let (ids, still) = linked(&output);
    assert_eq!(ids, [1, 2, 4], "{losses:?}");
    assert!(!still.is_empty() && still.iter().all(|id| *id == 4));
    assert_eq!(losses.iter().filter(|loss| **loss == said).count(), 1);
}

#[test]
fn tags_cross_and_are_removed_on_request() {
    let location = TagKey::Other("LOCATION".to_string());
    for (name, from) in [
        ("gps.mp4", "mp4"),
        ("gps.mov", "mov"),
        ("gps-keys.mov", "mov"),
    ] {
        let bytes = fixture(name);
        let source = read(&bytes).unwrap();
        assert_eq!(
            source.media.metadata.first(&TagKey::Title),
            Some("Shot somewhere"),
            "{name}"
        );
        assert_eq!(
            source.media.metadata.first(&location),
            Some("+48.8577+002.2950/"),
            "{name}"
        );
        for to in ["mp4", "mov"] {
            let (output, _, _) = convert(&bytes, from, to, CopyOptions::default()).unwrap();
            let found = read(&output).unwrap();
            assert_eq!(
                found.media.metadata.first(&location),
                Some("+48.8577+002.2950/"),
                "{name} -> {to}"
            );
            assert_eq!(
                found.media.metadata.first(&TagKey::Title),
                Some("Shot somewhere"),
                "{name} -> {to}"
            );
            let strip = CopyOptions {
                strip_metadata: true,
                ..CopyOptions::default()
            };
            let (output, losses, _) = convert(&bytes, from, to, strip).unwrap();
            let found = read(&output).unwrap();
            assert!(
                found.media.metadata.is_empty(),
                "{name} -> {to}: {:?}",
                found.media.metadata
            );
            assert_eq!(losses.len(), 1, "{losses:?}");
            for needle in [&b"48.8577"[..], b"A Maker", b"A Model", b"Shot somewhere"] {
                let present = output.windows(needle.len()).any(|window| window == needle);
                assert!(
                    !present,
                    "{name} -> {to}: the stripped file still says {needle:?}"
                );
            }
            assert_eq!(
                found.tracks, source.tracks,
                "{name} -> {to}: the media is untouched"
            );
        }
    }
    // Cover art and every tag, into MP4 and back out of M4A.
    let bytes = fixture("aac-tags-cover.m4a");
    let source = read(&bytes).unwrap();
    assert_eq!(source.media.metadata.pictures.len(), 1);
    assert_eq!(source.media.metadata.pictures[0].mime, "image/png");
    assert_eq!(source.media.metadata.first(&TagKey::Track), Some("3/12"));
    assert_eq!(source.media.metadata.first(&TagKey::Genre), Some("Jazz"));
    let (output, losses, _) = convert(&bytes, "m4a", "mp4", CopyOptions::default()).unwrap();
    assert!(losses.is_empty());
    assert_eq!(read(&output).unwrap().media.metadata, source.media.metadata);
    let (output, losses, _) = convert(&bytes, "m4a", "mov", CopyOptions::default()).unwrap();
    // The track number and the cover have no QuickTime atom.
    assert_eq!(losses.len(), 2, "{losses:?}");
    let found = read(&output).unwrap();
    assert_eq!(
        found.media.metadata.first(&TagKey::Artist),
        Some("An Artist")
    );
    assert!(found.media.metadata.pictures.is_empty());
}

#[test]
fn the_picture_turns_without_touching_the_frames() {
    let bytes = fixture("h264-aac.mp4");
    let source = read(&bytes).unwrap();
    let mut turned = bytes.clone();
    for expected in [90, 180, 270, 0] {
        let rotate = CopyOptions {
            rotate: Some(90),
            ..CopyOptions::default()
        };
        let (output, losses, _) = convert(&turned, "mp4", "mp4", rotate).unwrap();
        assert!(losses.is_empty());
        let found = read(&output).unwrap();
        assert_eq!(found.media.tracks[0].video.unwrap().rotation, expected);
        assert_eq!(found.tracks, source.tracks);
        turned = output;
    }
    // On top of a turn the file already has.
    let rotate = CopyOptions {
        rotate: Some(180),
        ..CopyOptions::default()
    };
    let (output, _, _) = convert(&fixture("rotated-270.mp4"), "mp4", "mov", rotate).unwrap();
    assert_eq!(
        read(&output).unwrap().media.tracks[0]
            .video
            .unwrap()
            .rotation,
        90
    );
    let audio_only = CopyOptions {
        rotate: Some(90),
        ..CopyOptions::default()
    };
    let (_, _, warnings) = convert(&fixture("alac.m4a"), "m4a", "m4a", audio_only).unwrap();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
}

/// Each packet's presentation time and length in seconds, through the
/// track's edit list: what a player shows, and when.
fn shown(read: &Read, index: usize) -> Vec<(f64, f64)> {
    let track = &read.media.tracks[index];
    let scale = f64::from(track.timescale);
    let mut lead = 0.0;
    let mut media_start = 0i64;
    let mut length = f64::INFINITY;
    for edit in &track.edits {
        match edit.media_time {
            None => lead += edit.duration as f64 / f64::from(read.media.timescale),
            Some(time) => {
                media_start = time;
                length = edit.duration as f64 / f64::from(read.media.timescale);
                break;
            }
        }
    }
    let times = &read.tracks[index].times;
    let mut found = Vec::new();
    for (at, (dts, pts, _)) in times.iter().enumerate() {
        let whole = times[0].0 + read.tracks[index].duration;
        let next = times.get(at + 1).map_or(whole, |next| next.0);
        let start = (pts - media_start) as f64 / scale;
        let end = start + (next - dts) as f64 / scale;
        if end > 1e-9 && start < length - 1e-9 {
            found.push((start.max(0.0) + lead, end.min(length) + lead));
        }
    }
    found.sort_by(|left, right| left.partial_cmp(right).unwrap());
    found
}

#[test]
fn a_cut_starts_at_a_key_frame_and_keeps_the_stretch() {
    // Key frames every half second (a frame is a twelfth).
    let bytes = fixture("h264-aac.mp4");
    let source = read(&bytes).unwrap();
    let cut = CopyOptions {
        start: Some(600_000),
        end: Some(900_000),
        ..CopyOptions::default()
    };
    for to in ["mp4", "mov"] {
        let (output, losses, warnings) = convert(&bytes, "mp4", to, cut.clone()).unwrap();
        assert_eq!(losses.len(), 1, "{losses:?}");
        assert!(
            warnings.iter().any(|warning| warning.contains("0.500 s")),
            "{warnings:?}"
        );
        let found = read(&output).unwrap();
        let video = &found.tracks[0];
        assert!(video.times[0].2, "the cut starts on a key frame");
        assert!(video.packets < source.tracks[0].packets);
        let pictures = shown(&found, 0);
        assert!(
            pictures[0].0.abs() < 1e-6,
            "{to}: the picture starts at zero: {pictures:?}"
        );
        let last = pictures.last().unwrap().1;
        assert!(
            (last - 0.4).abs() < 0.01,
            "{to}: the picture ends at 0.4 s: {last}"
        );
        let sound = shown(&found, 1);
        assert!(
            sound[0].0.abs() < 1e-6,
            "{to}: the sound starts at zero: {sound:?}"
        );
        assert!(
            (sound.last().unwrap().1 - 0.4).abs() < 0.01,
            "{to}: {sound:?}"
        );
        assert!(
            found.tracks[1].packets <= 11,
            "{to}: about 0.4 s of audio frames"
        );
    }
    // Only an end: from the start, nothing moved.
    let head = CopyOptions {
        end: Some(500_000),
        ..CopyOptions::default()
    };
    let (output, _, warnings) = convert(&bytes, "mp4", "mp4", head).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let found = read(&output).unwrap();
    assert_eq!(found.tracks[0].packets, 6);
    assert_eq!(found.tracks[0].times[..], source.tracks[0].times[..6]);
    // Uncompressed audio is cut to the frame.
    let bytes = fixture("pcm24be.mov");
    let cut = CopyOptions {
        start: Some(250_000),
        end: Some(750_000),
        ..CopyOptions::default()
    };
    let (output, _, _) = convert(&bytes, "mov", "mov", cut).unwrap();
    let found = read(&output).unwrap();
    assert!((11_025..=11_026).contains(&found.tracks[0].duration));
    // Nothing in the stretch, and a stretch that is none.
    let past = CopyOptions {
        start: Some(5_000_000),
        ..CopyOptions::default()
    };
    assert!(convert(&fixture("alac.m4a"), "m4a", "m4a", past).is_err());
    let backwards = CopyOptions {
        start: Some(500_000),
        end: Some(400_000),
        ..CopyOptions::default()
    };
    assert!(convert(&fixture("alac.m4a"), "m4a", "m4a", backwards).is_err());
}

/// Muxes `source`'s packets through the push muxer and applies what it
/// asks to have written back.
fn push(source_bytes: &[u8], brand: Brand, layout: Layout, account: bool) -> Vec<u8> {
    let mut source: &[u8] = source_bytes;
    let mut demuxer = Mp4Demuxer::open(&mut source).unwrap();
    let media = demuxer.media().clone();
    let options = WriterOptions {
        brand,
        layout,
        metadata: media.metadata.clone(),
    };
    let mut tracks = media.tracks.clone();
    for track in &mut tracks {
        // As another container's demuxer would hand them over.
        track.native = None;
    }
    let mut writer = Mp4Writer::new(tracks, options).unwrap();
    let mut out = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let Data::Range { offset, length } = packet.data else {
            panic!("ranges");
        };
        let mut data = vec![0u8; length as usize];
        source.read_at(offset, &mut data).unwrap();
        let time = PacketTime {
            // Offset, as an encoder's clock would be.
            dts: packet.dts + 1000,
            pts: packet.pts + 1000,
            duration: Some(packet.duration),
            keyframe: packet.keyframe,
        };
        if account {
            writer
                .account(packet.track, time, length, &mut out)
                .unwrap();
            out.extend_from_slice(&data);
        } else {
            writer.write(packet.track, time, &data, &mut out).unwrap();
        }
        assert_eq!(writer.position(), out.len() as u64);
    }
    let finished = writer.finish(&mut out).unwrap();
    assert!(finished.warnings.is_empty(), "{:?}", finished.warnings);
    assert_eq!(
        finished.patches.is_empty(),
        matches!(layout, Layout::Fragmented(_))
    );
    for patch in finished.patches {
        let start = patch.offset as usize;
        out[start..start + patch.bytes.len()].copy_from_slice(&patch.bytes);
    }
    assert_eq!(finished.insert.is_some(), layout == Layout::Front);
    if let Some(insert) = finished.insert {
        let at = insert.offset as usize;
        out.splice(at..at, insert.bytes);
    }
    out
}

#[test]
fn the_push_muxer_writes_files_that_read_back() {
    for name in [
        "h264-aac.mp4",
        "hevc-aac.mp4",
        "av1-opus.mp4",
        "vp9-opus.mp4",
        "h264-mp3.mp4",
        "h264-ac3.mp4",
        "flac.mp4",
        "alac.m4a",
        "aac-tags-cover.m4a",
        "h264-pcm.mov",
    ] {
        let bytes = fixture(name);
        let source = read(&bytes).unwrap();
        let audio_only = source
            .media
            .tracks
            .iter()
            .all(|track| track.kind == TrackKind::Audio);
        for brand in [Brand::Mp4, Brand::Mov, Brand::M4a] {
            if brand == Brand::M4a && !audio_only {
                continue;
            }
            for (layout, account) in [
                (Layout::End, false),
                (Layout::End, true),
                (Layout::Reserve(64 * 1024), true),
                (Layout::Front, false),
                (Layout::Front, true),
                (Layout::Fragmented(400), false),
            ] {
                let what = format!("{name} -> {brand:?} {layout:?}");
                let output = push(&bytes, brand, layout, account);
                let found = read(&output).unwrap_or_else(|error| panic!("{what}: {error}"));
                assert_eq!(found.tracks.len(), source.tracks.len(), "{what}");
                for (index, before) in source.tracks.iter().enumerate() {
                    let after = &found.tracks[index];
                    assert_eq!(after.md5, before.md5, "{what}: track {index}");
                    assert_eq!(
                        found.media.tracks[index].codec,
                        source.media.tracks[index].codec
                    );
                    assert_eq!(
                        found.media.tracks[index].config, source.media.tracks[index].config,
                        "{what}"
                    );
                    assert_eq!(
                        found.media.tracks[index].audio, source.media.tracks[index].audio,
                        "{what}"
                    );
                    if source.media.tracks[index].frame.is_none() {
                        assert_eq!(after.packets, before.packets, "{what}");
                        let steps = |track: &TrackRead| -> Vec<(i64, i64, bool)> {
                            let first = track.times.first().map_or(0, |time| time.0);
                            track
                                .times
                                .iter()
                                .map(|(dts, pts, key)| (dts - first, pts - first, *key))
                                .collect()
                        };
                        assert_eq!(steps(after), steps(before), "{what}: track {index} times");
                    }
                    assert_eq!(
                        after.duration, before.duration,
                        "{what}: track {index} duration"
                    );
                }
                if brand != Brand::Mov {
                    assert_eq!(found.media.metadata, source.media.metadata, "{what}: tags");
                }
                let moov = output
                    .windows(4)
                    .position(|window| window == b"moov")
                    .unwrap();
                let mdat = output
                    .windows(4)
                    .position(|window| window == b"mdat")
                    .unwrap();
                assert_eq!(moov < mdat, layout != Layout::End, "{what}: index place");
                if layout == Layout::Front {
                    // The index before the media and not a byte of
                    // room around it: the file is as long as the one
                    // with its index last.
                    let last = push(&bytes, brand, Layout::End, account);
                    assert_eq!(output.len(), last.len(), "{what}: length");
                    let free = output.windows(4).position(|window| window == b"free");
                    assert!(
                        free.is_none_or(|free| free > mdat),
                        "{what}: no room is left"
                    );
                }
            }
        }
    }
}

#[test]
fn the_push_muxer_refuses_what_it_cannot_write() {
    let bytes = fixture("h264-aac.mp4");
    let media = Mp4Demuxer::open(&mut &bytes[..]).unwrap().media().clone();
    let options = |brand, layout| WriterOptions {
        brand,
        layout,
        metadata: Default::default(),
    };
    assert!(Mp4Writer::new(Vec::new(), options(Brand::Mp4, Layout::End)).is_err());
    assert!(Mp4Writer::new(media.tracks.clone(), options(Brand::M4a, Layout::End)).is_err());
    let mut tracks = media.tracks.clone();
    for track in &mut tracks {
        track.native = None;
    }
    tracks[0].config.clear();
    assert!(Mp4Writer::new(tracks, options(Brand::Mp4, Layout::End)).is_err());
    let mut writer =
        Mp4Writer::new(media.tracks.clone(), options(Brand::Mp4, Layout::End)).unwrap();
    let mut out = Vec::new();
    let time = |dts| PacketTime {
        dts,
        pts: dts,
        duration: None,
        keyframe: true,
    };
    writer.write(0, time(100), b"abc", &mut out).unwrap();
    assert!(
        writer.write(0, time(50), b"abc", &mut out).is_err(),
        "time goes back"
    );
    assert!(
        writer.write(7, time(50), b"abc", &mut out).is_err(),
        "no such track"
    );
    // A reserve too small for the index: the index goes last, with a warning.
    let small = push_reserve_too_small(&bytes);
    assert!(read(&small).is_ok());
}

fn push_reserve_too_small(bytes: &[u8]) -> Vec<u8> {
    let mut source: &[u8] = bytes;
    let mut demuxer = Mp4Demuxer::open(&mut source).unwrap();
    let options = WriterOptions {
        brand: Brand::Mp4,
        layout: Layout::Reserve(64),
        metadata: Default::default(),
    };
    let mut writer = Mp4Writer::new(demuxer.media().tracks.clone(), options).unwrap();
    let mut out = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let Data::Range { offset, length } = packet.data else {
            panic!("ranges");
        };
        let time = PacketTime {
            dts: packet.dts,
            pts: packet.pts,
            duration: Some(packet.duration),
            keyframe: packet.keyframe,
        };
        writer
            .write(
                packet.track,
                time,
                &bytes[offset as usize..(offset + length) as usize],
                &mut out,
            )
            .unwrap();
    }
    let finished = writer.finish(&mut out).unwrap();
    assert_eq!(finished.warnings.len(), 1);
    for patch in finished.patches {
        let start = patch.offset as usize;
        out[start..start + patch.bytes.len()].copy_from_slice(&patch.bytes);
    }
    out
}

#[test]
fn another_family_of_container_writes_through_the_push_muxer() {
    // Our own demuxer stands in for one that has no index to plan from.
    for (name, brand) in [
        ("h264-aac.mp4", Brand::Mov),
        ("two-audio.mp4", Brand::M4a),
        ("av1-opus.mp4", Brand::Mp4),
    ] {
        let bytes = fixture(name);
        let before = read(&bytes).unwrap();
        for layout in [None, Some(CopyLayout::Fragmented)] {
            let options = ConvertOptions {
                copy: CopyOptions {
                    layout,
                    rotate: Some(90),
                    strip_metadata: true,
                    ..CopyOptions::default()
                },
                ..ConvertOptions::default()
            };
            let mut sink = Gather::default();
            let mut context = Context::new(&mut sink, &options);
            let mut source: &[u8] = &bytes;
            let mut demuxer = Mp4Demuxer::open(&mut source).unwrap();
            let mut output = Vec::new();
            container::write_from(
                &mut demuxer,
                &mut source,
                brand,
                "test",
                &mut output,
                &mut context,
            )
            .unwrap();
            let amendments = std::mem::take(&mut context.amendments);
            assert_eq!(amendments.is_empty(), layout.is_some(), "{name}");
            sublime::event::amend_bytes(&mut output, &amendments);
            let after = read(&output).unwrap_or_else(|error| panic!("{name}: {error}"));
            let audio_only = brand == Brand::M4a;
            let kept: Vec<usize> = (0..before.tracks.len())
                .filter(|index| !audio_only || before.media.tracks[*index].kind == TrackKind::Audio)
                .collect();
            assert_eq!(after.tracks.len(), kept.len(), "{name}");
            assert_eq!(
                sink.losses.len(),
                before.tracks.len() - kept.len(),
                "{name}: {:?}",
                sink.losses
            );
            for (place, index) in kept.into_iter().enumerate() {
                assert_eq!(
                    after.tracks[place].md5, before.tracks[index].md5,
                    "{name}: track {index}"
                );
                assert_eq!(
                    after.tracks[place].duration, before.tracks[index].duration,
                    "{name}"
                );
                assert_eq!(
                    after.media.tracks[place].config, before.media.tracks[index].config,
                    "{name}"
                );
                if let Some(video) = after.media.tracks[place].video {
                    assert_eq!(video.rotation, 90, "{name}");
                }
            }
        }
    }
    // A cut is refused: there is no index to cut by.
    let bytes = fixture("h264-aac.mp4");
    let options = ConvertOptions {
        copy: CopyOptions {
            start: Some(1),
            ..CopyOptions::default()
        },
        ..ConvertOptions::default()
    };
    let mut sink = Gather::default();
    let mut context = Context::new(&mut sink, &options);
    let mut source: &[u8] = &bytes;
    let mut demuxer = Mp4Demuxer::open(&mut source).unwrap();
    let refused = container::write_from(
        &mut demuxer,
        &mut source,
        Brand::Mp4,
        "test",
        &mut Vec::new(),
        &mut context,
    );
    assert!(refused.is_err());
}

#[test]
fn an_av1_record_is_read_from_a_key_frame() {
    let bytes = fixture("av1-opus.mp4");
    let mut source: &[u8] = &bytes;
    let mut demuxer = Mp4Demuxer::open(&mut source).unwrap();
    let written = demuxer.media().tracks[0].config.clone();
    let key = loop {
        let packet = demuxer.next_packet().unwrap().expect("a video packet");
        if packet.track == 0 {
            break packet;
        }
    };
    let Data::Range { offset, length } = key.data else {
        panic!("ranges");
    };
    let unit = &bytes[offset as usize..(offset + length) as usize];
    let record = sublime::media::configs::av1_record(unit).expect("a record");
    // What ffmpeg's record says of the stream, and the key frame's own
    // sequence header after it.
    assert_eq!(record[..4], written[..4]);
    assert_eq!(record[4..], unit[..record.len() - 4]);
    assert_eq!(sublime::media::configs::av1_record(&unit[..8]), None);
}

#[test]
fn a_plan_copies_ranges_of_the_source() {
    let bytes = fixture("h264-aac-faststart.mp4");
    let mut source: &[u8] = &bytes;
    let (plan, notes) = container::plan(&mut source, Brand::Mp4, &CopyOptions::default()).unwrap();
    assert!(notes.losses.is_empty());
    // An interleaved file whose every track is kept is one range.
    assert_eq!(plan.pieces.len(), 2, "{:?}", plan.pieces.len());
    let mut output = Vec::new();
    sublime::io::isobmff::remux::execute(&plan, &mut source, &mut output).unwrap();
    assert_eq!(output.len() as u64, plan.length);
    let (converted, _, _) = convert(&bytes, "mp4", "mp4", CopyOptions::default()).unwrap();
    assert_eq!(output, converted);
    let fragmented = CopyOptions {
        layout: Some(CopyLayout::Fragmented),
        ..CopyOptions::default()
    };
    assert!(container::plan(&mut source, Brand::Mp4, &fragmented).is_err());
}

#[test]
fn damaged_files_fail_cleanly() {
    for expected in expectations() {
        let bytes = expected.bytes();
        let from = expected.format();
        // Cut short everywhere in the head and at steps through the rest.
        let cuts = (0..bytes.len().min(64)).chain((64..bytes.len()).step_by(97));
        for cut in cuts {
            let _ = read(&bytes[..cut]);
            let _ = convert(&bytes[..cut], from, "mp4", CopyOptions::default());
        }
        // Every byte of the index changed in turn would take minutes;
        // a byte in each stretch of 7, three ways, finds the same faults.
        let moov = bytes
            .windows(4)
            .position(|window| window == b"moov")
            .unwrap_or(0);
        let index_end = if bytes
            .windows(4)
            .position(|window| window == b"mdat")
            .is_some_and(|mdat| mdat > moov)
        {
            bytes
                .windows(4)
                .position(|window| window == b"mdat")
                .unwrap_or(bytes.len())
        } else {
            bytes.len()
        };
        for at in (moov.saturating_sub(4)..index_end).step_by(7) {
            for value in [0x00, 0xFF, 0x80] {
                let mut damaged = bytes.clone();
                damaged[at] = value;
                let _ = read(&damaged);
                for layout in [CopyLayout::FastStart, CopyLayout::Fragmented] {
                    let copy = CopyOptions {
                        layout: Some(layout),
                        start: Some(100_000),
                        ..CopyOptions::default()
                    };
                    let _ = convert(&damaged, from, "mov", copy);
                }
            }
        }
    }
}

#[test]
fn a_source_is_only_asked_for_its_index() {
    /// Counts the bytes read.
    struct Counting<'a> {
        bytes: &'a [u8],
        read: u64,
    }
    impl Source for Counting<'_> {
        fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> std::io::Result<()> {
            self.read += buffer.len() as u64;
            let mut slice: &[u8] = self.bytes;
            slice.read_at(offset, buffer)
        }
        fn length(&self) -> u64 {
            self.bytes.len() as u64
        }
    }
    for name in ["h264-pcm.mov", "h264-aac.mp4", "h264-aac-fragmented.mp4"] {
        let bytes = fixture(name);
        let mut source = Counting {
            bytes: &bytes,
            read: 0,
        };
        let movie = demux::read(&mut source).unwrap();
        let media: u64 = movie
            .tracks
            .iter()
            .flat_map(|table| table.samples.iter())
            .map(|sample| u64::from(sample.size))
            .sum();
        assert!(
            source.read + media <= bytes.len() as u64 + 64,
            "{name}: read {}",
            source.read
        );
    }
}
