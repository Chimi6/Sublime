//! The sample index and the track descriptions of MP4 and MOV files
//! (`io::isobmff::index`) against what two other readers say of files
//! ffmpeg wrote (`scripts/gen-demux-fixtures.sh`): ffprobe's packets
//! (times, sizes, positions, key flags) and the picture kinds worked out
//! from ffmpeg's trace of every packet's headers (`<name>.expected`).
#![cfg(any(feature = "media", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::io::isobmff::index::Indexed;
use sublime::media::index::{DISPOSABLE, LEADING, Level, OPEN, SYNC, TrackInfo};
use sublime::media::{Source, TrackKind};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/demux")
}

struct Row {
    pts: i64,
    dts: i64,
    duration: u32,
    size: u32,
    position: i64,
    key: bool,
    flags: Option<u8>,
}

struct Stream {
    kind: String,
    timescale: u32,
    rows: Vec<Row>,
}

fn expected(name: &str) -> Vec<Stream> {
    let path = fixture_dir().join(name).with_extension("expected");
    let text = fs::read_to_string(path).expect("expected");
    let mut streams: Vec<Stream> = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        if fields[0] == "stream" {
            streams.push(Stream {
                kind: fields[2].to_string(),
                timescale: fields[4].parse().expect("timescale"),
                rows: Vec::new(),
            });
            continue;
        }
        let number = |at: usize| fields[at].parse::<i64>().expect("a number");
        streams.last_mut().expect("a stream").rows.push(Row {
            pts: number(0),
            dts: number(1),
            duration: number(2) as u32,
            size: number(3) as u32,
            position: number(4),
            key: fields[5] == "K",
            flags: fields[6].parse().ok(),
        });
    }
    streams
}

/// A source that counts what is read of it.
struct Counted<'a> {
    bytes: &'a [u8],
    reads: usize,
    read: u64,
}

impl Source for Counted<'_> {
    fn read_at(&mut self, offset: u64, buffer: &mut [u8]) -> std::io::Result<()> {
        self.reads += 1;
        self.read += buffer.len() as u64;
        let mut bytes = self.bytes;
        bytes.read_at(offset, buffer)
    }

    fn length(&self) -> u64 {
        self.bytes.len() as u64
    }
}

fn names() -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(fixture_dir())
        .expect("fixtures")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("name")
        })
        .filter(|name| name.ends_with(".mp4") || name.ends_with(".mov"))
        .collect();
    names.sort();
    names
}

fn open(name: &str) -> (Vec<u8>, Indexed) {
    let bytes = fs::read(fixture_dir().join(name)).expect("fixture");
    let mut source = &bytes[..];
    let mut indexed = Indexed::open(&mut source).expect("opens");
    indexed.refine(&mut source).expect("refines");
    (bytes, indexed)
}

#[test]
fn every_sample_is_where_and_when_ffprobe_says() {
    let all = names();
    assert_eq!(all.len(), 9, "the fixtures are all here");
    for name in all {
        let (bytes, indexed) = open(&name);
        let streams = expected(&name);
        assert_eq!(indexed.tracks.len(), streams.len(), "{name}: tracks");
        for (at, stream) in streams.iter().enumerate() {
            let info = &indexed.tracks[at];
            assert_eq!(info.kind.name(), stream.kind, "{name}: kind");
            assert_eq!(info.timescale, stream.timescale, "{name}: timescale");
            let index = indexed.index(at).expect("an index");
            assert_eq!(index.offset.len(), stream.rows.len(), "{name}: samples");
            assert_eq!(info.sample_count, stream.rows.len());
            let keys = stream.rows.iter().filter(|row| row.key).count();
            assert_eq!(info.keyframe_count, keys, "{name}: key samples");
            for (number, row) in stream.rows.iter().enumerate() {
                let what = format!("{name}, track {at}, sample {number}");
                assert_eq!(index.dts[number], row.dts, "{what}: dts");
                let pts = index.dts[number] + i64::from(index.pts_offset[number]);
                assert_eq!(pts, row.pts, "{what}: pts");
                assert_eq!(index.duration[number], row.duration, "{what}: duration");
                assert_eq!(index.size[number], row.size, "{what}: size");
                assert_eq!(index.offset[number], row.position, "{what}: offset");
                let sync = indexed.movie.tracks[at].samples[number].sync;
                assert_eq!(sync, row.key, "{what}: the container's key flag");
                let end = index.offset[number] as usize + index.size[number] as usize;
                assert!(end <= bytes.len(), "{what}: inside the file");
            }
            let ranges = indexed.ranges(at, 1, 2);
            let wanted: Vec<(u64, u32)> = stream.rows[1..3]
                .iter()
                .map(|row| (row.position as u64, row.size))
                .collect();
            assert_eq!(ranges, wanted, "{name}: ranges");
        }
    }
}

#[test]
fn flags_are_what_the_pictures_are() {
    for name in names() {
        let (bytes, mut indexed) = open(&name);
        let streams = expected(&name);
        for (at, stream) in streams.iter().enumerate() {
            let wanted: Vec<Option<u8>> = stream.rows.iter().map(|row| row.flags).collect();
            if wanted.iter().any(Option::is_none) {
                // Audio: the container's word is all there is.
                let mut source = &bytes[..];
                indexed
                    .verify(at, Level::All, &mut source)
                    .expect("verifies");
                let index = indexed.index(at).expect("an index");
                assert!(index.flags.iter().all(|flags| *flags == SYNC), "{name}");
                continue;
            }
            let wanted: Vec<u8> = wanted.into_iter().flatten().collect();
            let keys_only = |flags: &[u8]| -> Vec<u8> {
                flags.iter().map(|flags| flags & (SYNC | OPEN)).collect()
            };
            // From the container and the times alone: every key the
            // file marks is one, and an H.264 key with pictures shown
            // before it is already known for an open one.
            let index = indexed.index(at).expect("an index");
            assert_eq!(index.level, Level::Container);
            for (number, flags) in index.flags.iter().enumerate() {
                let key = flags & (SYNC | OPEN) != 0;
                assert_eq!(key, stream.rows[number].key, "{name}, sample {number}");
            }
            if name == "h264-open.mp4" {
                assert_eq!(keys_only(&index.flags), keys_only(&wanted), "{name}");
                let leading = |flags: &[u8]| -> Vec<u8> {
                    flags.iter().map(|flags| flags & LEADING).collect()
                };
                assert_eq!(leading(&index.flags), leading(&wanted), "{name}");
            }
            // The key samples read: a few hundred bytes of each.
            let mut source = Counted {
                bytes: &bytes,
                reads: 0,
                read: 0,
            };
            indexed
                .verify(at, Level::Keys, &mut source)
                .expect("verifies");
            let index = indexed.index(at).expect("an index");
            assert_eq!(index.level, Level::Keys);
            assert_eq!(keys_only(&index.flags), keys_only(&wanted), "{name}: keys");
            let keys = stream.rows.iter().filter(|row| row.key).count() as u64;
            assert!(
                source.read <= keys * 1024,
                "{name}: {} bytes read",
                source.read
            );
            if name != "hevc-hdr10.mp4" {
                // By the times, a decodable leading picture of HEVC
                // cannot be told from a skipped one; these have none.
                let leading: Vec<u8> = index.flags.iter().map(|flags| flags & LEADING).collect();
                let wanted_leading: Vec<u8> = wanted.iter().map(|flags| flags & LEADING).collect();
                assert_eq!(leading, wanted_leading, "{name}: leading");
            }
            // Every sample read.
            let mut source = &bytes[..];
            indexed
                .verify(at, Level::All, &mut source)
                .expect("verifies");
            let index = indexed.index(at).expect("an index");
            assert_eq!(index.level, Level::All);
            assert_eq!(index.flags, wanted, "{name}: every flag");
        }
    }
}

#[test]
fn the_cases_the_fixtures_are_for_are_in_them() {
    let flags = |name: &str| -> Vec<u8> {
        expected(name)[0]
            .rows
            .iter()
            .filter_map(|row| row.flags)
            .collect()
    };
    let open = flags("h264-open.mp4");
    assert_eq!(open.iter().filter(|flags| **flags == SYNC).count(), 1);
    assert_eq!(open.iter().filter(|flags| **flags == OPEN).count(), 2);
    assert!(open.contains(&LEADING) && open.contains(&(LEADING | DISPOSABLE)));
    let hevc = flags("hevc-hdr10.mp4");
    assert_eq!(hevc.iter().filter(|flags| **flags == OPEN).count(), 2);
    assert!(hevc.contains(&LEADING));
}

fn track(indexed: &Indexed, kind: TrackKind) -> &TrackInfo {
    indexed
        .tracks
        .iter()
        .find(|track| track.kind == kind)
        .expect("a track")
}

#[test]
fn an_h264_file_is_described() {
    let (_, indexed) = open("h264-open.mp4");
    assert_eq!(indexed.facts.container, "mp4");
    assert_eq!(indexed.facts.brand, "isom");
    assert!(indexed.facts.index_first && !indexed.facts.fragmented);
    assert_eq!(indexed.facts.created, None);
    let info = track(&indexed, TrackKind::Video);
    assert_eq!(info.codec_string, "avc1.64000a");
    assert_eq!(&info.description[..4], [1, 0x64, 0, 0x0A]);
    assert_eq!((info.timescale, info.duration_ticks), (12288, 36864));
    assert_eq!(info.edits.len(), 1);
    assert_eq!(info.edits[0].media_ticks, 2048);
    assert_eq!(info.edits[0].duration_ticks, 36864);
    assert_eq!(info.edits[0].rate, 1.0);
    assert_eq!(info.start_us, 0);
    let video = info.video.as_ref().expect("a picture");
    assert_eq!((video.coded_width, video.coded_height), (64, 64));
    assert_eq!((video.display_width, video.display_height), (64, 64));
    assert_eq!(video.pixel_aspect, (1, 1));
    assert_eq!((video.rotation, video.flip, video.matrix), (0, false, None));
    assert_eq!(video.frame_rate, Some((12, 1)));
    assert!(!video.variable);
    assert_eq!((video.min_frame_ticks, video.max_frame_ticks), (1024, 1024));
    assert_eq!(video.stream.profile, "High");
    assert_eq!(video.stream.level_tenths, 10);
    assert_eq!(video.stream.bit_depth, 8);
    assert_eq!(video.stream.chroma.name(), "420");
    assert!(!video.stream.interlaced);
    assert_eq!(video.stream.reorder, Some(2));
    assert!(video.has_b_frames);
    assert!(
        !video.closed_groups,
        "pictures are shown before its later keys"
    );
    assert_eq!(video.high_range, None);
    let index = indexed.index(0).expect("an index");
    assert_eq!(index.start_ticks, 2048);
    assert_eq!(index.presented_ticks, 36864);
    assert_eq!(index.reorder_depth, 2);
    let sound = track(&indexed, TrackKind::Audio);
    assert_eq!(sound.codec_string, "mp4a.40.2");
    assert_eq!(&sound.description[..2], [0x13, 0x88]);
    let audio = sound.audio.expect("a sound");
    assert_eq!((audio.sample_rate, audio.channels), (22050, 1));
    assert_eq!((audio.encoder_delay, audio.padding), (1024, 0));
    assert_eq!(sound.start_us, 0);
    let index = indexed.index(1).expect("an index");
    assert_eq!((index.start_ticks, index.presented_ticks), (1024, 66150));
    assert_eq!(index.reorder_depth, 0);

    // The same pictures in closed groups and in fragments.
    let (_, indexed) = open("h264-fragmented.mp4");
    assert!(indexed.facts.fragmented);
    let video = track(&indexed, TrackKind::Video)
        .video
        .as_ref()
        .expect("a picture");
    assert!(video.closed_groups && video.has_b_frames);
    assert_eq!(video.frame_rate, Some((12, 1)));
}

#[test]
fn an_hdr10_file_is_described() {
    let (_, indexed) = open("hevc-hdr10.mp4");
    let info = track(&indexed, TrackKind::Video);
    assert_eq!(info.codec_string, "hvc1.2.4.L30.90");
    let video = info.video.as_ref().expect("a picture");
    assert_eq!(video.stream.profile, "Main 10");
    assert_eq!(video.stream.level_tenths, 10);
    assert_eq!(video.stream.bit_depth, 10);
    assert_eq!(video.stream.chroma.name(), "420");
    let colour = video.colour.expect("a colour");
    assert_eq!(
        (colour.primaries, colour.transfer, colour.matrix),
        (9, 16, 9)
    );
    assert!(!colour.full_range);
    let range = video.high_range.as_ref().expect("high dynamic range");
    assert_eq!(range.kind, "pq");
    let mastering = range.mastering.expect("a mastering display");
    assert_eq!(mastering.red, [0.68, 0.32]);
    assert_eq!(mastering.green, [0.265, 0.69]);
    assert_eq!(mastering.blue, [0.15, 0.06]);
    assert_eq!(mastering.white, [0.3127, 0.329]);
    assert_eq!((mastering.brightest, mastering.darkest), (1000.0, 0.0001));
    let light = range.light.expect("light levels");
    assert_eq!((light.max_cll, light.max_fall), (1000, 400));
    assert!(video.has_b_frames && !video.closed_groups);
}

#[test]
fn av1_and_vp9_files_are_described() {
    let (_, indexed) = open("av1.mp4");
    let info = track(&indexed, TrackKind::Video);
    assert_eq!(info.codec_string, "av01.0.00M.08");
    let video = info.video.as_ref().expect("a picture");
    assert_eq!(video.stream.profile, "Main");
    assert_eq!(video.stream.level_tenths, 20);
    assert_eq!(
        (video.stream.bit_depth, video.stream.chroma.name()),
        (8, "420")
    );
    assert!(video.closed_groups && !video.has_b_frames);
    assert_eq!(info.description[0], 0x81);

    let (_, indexed) = open("vp9.mp4");
    let info = track(&indexed, TrackKind::Video);
    assert_eq!(info.codec_string, "vp09.00.10.08.01.02.02.02.00");
    let video = info.video.as_ref().expect("a picture");
    assert_eq!(video.stream.profile, "Profile 0");
    assert_eq!(
        (video.stream.bit_depth, video.stream.chroma.name()),
        (8, "420")
    );
}

#[test]
fn a_phone_recording_is_described() {
    let (_, indexed) = open("phone.mov");
    assert_eq!(indexed.facts.container, "mov");
    assert_eq!(indexed.facts.brand, "qt");
    // 2026-06-01T12:00:00Z.
    assert_eq!(indexed.facts.created, Some(1_780_315_200));
    assert!(!indexed.facts.index_first);
    let info = track(&indexed, TrackKind::Video);
    let video = info.video.as_ref().expect("a picture");
    assert_eq!((video.rotation, video.flip), (90, false));
    assert!(!video.has_b_frames && video.closed_groups);
    assert_eq!(info.start_us, 0);
    let sound = track(&indexed, TrackKind::Audio);
    // The sound starts a fifth of a second after the picture (the
    // quarter it was moved by, less its priming, in the movie's
    // milliseconds).
    assert_eq!(sound.start_us, 202_000);
    // ffmpeg states no priming in a QuickTime file: the gap, then the
    // media from its start.
    assert_eq!(sound.audio.expect("a sound").encoder_delay, 0);
    assert_eq!(sound.edits.len(), 2);
    assert_eq!(sound.edits[0].media_ticks, -1);
    assert_eq!(sound.edits[0].duration_ticks, 4454);
    assert_eq!(sound.edits[1].media_ticks, 0);
    let index = indexed.index(1).expect("an index");
    assert_eq!(index.start_ticks, 0);
}

#[test]
fn frame_lengths_and_pixel_shapes_are_described() {
    let (_, indexed) = open("h264-vfr.mp4");
    let video = track(&indexed, TrackKind::Video)
        .video
        .as_ref()
        .expect("a picture");
    assert!(video.variable);
    assert_eq!(video.frame_rate, None);
    assert_eq!((video.min_frame_ticks, video.max_frame_ticks), (1024, 3072));

    let (_, indexed) = open("h264-wide-pixel.mp4");
    let video = track(&indexed, TrackKind::Video)
        .video
        .as_ref()
        .expect("a picture");
    assert_eq!(video.pixel_aspect, (4, 3));
    assert_eq!((video.coded_width, video.coded_height), (64, 64));
    assert_eq!((video.display_width, video.display_height), (85, 64));
}

#[test]
fn a_file_cut_short_ends_at_its_last_whole_sample() {
    let bytes = fs::read(fixture_dir().join("h264-open.mp4")).expect("fixture");
    let (_, whole) = open("h264-open.mp4");
    let cut = &bytes[..bytes.len() - 3000];
    let mut source = cut;
    let indexed = Indexed::open(&mut source).expect("opens");
    assert!(
        indexed
            .warnings
            .iter()
            .any(|(code, _)| *code == "truncated")
    );
    for (at, info) in indexed.tracks.iter().enumerate() {
        assert!(info.sample_count < whole.tracks[at].sample_count);
        let index = indexed.index(at).expect("an index");
        let last = index.offset.len() - 1;
        let end = index.offset[last] as usize + index.size[last] as usize;
        assert!(end <= cut.len());
    }
    // A fragmented file that stops inside a fragment's index.
    let bytes = fs::read(fixture_dir().join("h264-fragmented.mp4")).expect("fixture");
    let at = bytes
        .windows(4)
        .rposition(|window| window == b"moof")
        .expect("a fragment");
    let mut source = &bytes[..at + 40];
    let indexed = Indexed::open(&mut source).expect("opens");
    assert!(
        indexed
            .warnings
            .iter()
            .any(|(code, _)| *code == "truncated")
    );
    assert!(indexed.tracks[0].sample_count > 0);
}

/// Opens `bytes` and asks everything of it; whatever it is, nothing
/// panics and every sample handed out lies inside it.
fn exercise(bytes: &[u8]) {
    let mut source = bytes;
    let Ok(mut indexed) = Indexed::open(&mut source) else {
        return;
    };
    let _ = indexed.refine(&mut source);
    for at in 0..indexed.tracks.len() {
        let _ = indexed.verify(at, Level::Keys, &mut source);
        let _ = indexed.verify(at, Level::All, &mut source);
        let index = indexed.index(at).expect("an index");
        for (offset, size) in index.offset.iter().zip(&index.size) {
            assert!(*offset as u64 + u64::from(*size) <= bytes.len() as u64);
        }
        let _ = indexed.ahead(at, Level::All, (0, 16));
    }
}

#[test]
fn damaged_files_fail_cleanly() {
    for name in names() {
        let bytes = fs::read(fixture_dir().join(&name)).expect("fixture");
        // Bytes of the index and of the samples turned over, one at a
        // time, and the file cut at many lengths.
        for at in (0..bytes.len()).step_by(5) {
            let mut damaged = bytes.clone();
            damaged[at] ^= 0xFF;
            exercise(&damaged);
            damaged[at] = 0;
            exercise(&damaged);
        }
        for length in (0..bytes.len()).step_by(61) {
            exercise(&bytes[..length]);
        }
    }
}
