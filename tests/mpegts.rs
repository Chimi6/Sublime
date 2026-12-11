//! The transport stream reader against streams ffmpeg wrote
//! (`scripts/gen-ts-fixtures.sh`) and against damaged ones
//! (`scripts/gen-ts-hostile.py`). Beside each fixture is a listing of
//! what ffmpeg reads from it: the streams, and every packet's times, key
//! frame flag, size and MD5. The reader must give the same tracks and,
//! packet for packet, the same times, flags and bytes; where it and
//! ffmpeg differ by design, the comparison says how.
#![cfg(any(feature = "media", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::Source;
use sublime::io::flac::md5::Md5;
use sublime::io::mpegts::read_mpegts;
use sublime::media::stream::{Codec, Collect, Collected, Kind, MediaError, Notes, Track};

const FIXTURES: [&str; 7] = [
    "h264-aac.ts",
    "hevc-ac3.ts",
    "h264-bframes-mp3.ts",
    "mpeg2-mp2.ts",
    "h264-ac3.m2ts",
    "aac.ts",
    "eac3.ts",
];

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ts")
}

/// One stream of a listing.
struct Stream {
    pid: u32,
    kind: Kind,
    codec: Codec,
    width: u32,
    height: u32,
    sample_rate: f64,
    channels: u16,
    language: String,
    /// The size and MD5 of the configuration ffmpeg made for Matroska.
    private: Option<(usize, String)>,
    packets: Vec<Listed>,
}

/// One packet of a listing.
struct Listed {
    pts: i64,
    dts: i64,
    keyframe: bool,
    size: usize,
    md5: String,
}

fn number<T: std::str::FromStr>(field: &str) -> T {
    field.parse().ok().expect("a number in the listing")
}

fn listing(name: &str) -> Vec<Stream> {
    let stem = name.rsplit_once('.').expect("an extension").0;
    let path = fixture_dir().join(format!("{stem}.txt"));
    let text = fs::read_to_string(path).expect("the listing");
    let mut streams: Vec<Stream> = Vec::new();
    let mut privates: Vec<(usize, usize, String)> = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields[0] {
            "private" => privates.push((number(fields[1]), number(fields[2]), fields[3].into())),
            "stream" => streams.push(Stream {
                pid: number(fields[2]),
                kind: match fields[3] {
                    "video" => Kind::Video,
                    _ => Kind::Audio,
                },
                codec: match fields[4] {
                    "h264" => Codec::H264,
                    "hevc" => Codec::Hevc,
                    "mpeg2video" => Codec::Mpeg2Video,
                    "aac" => Codec::Aac,
                    "mp3" => Codec::Mp3,
                    "mp2" => Codec::Mp2,
                    "ac3" => Codec::Ac3,
                    "eac3" => Codec::Eac3,
                    other => panic!("no codec for {other}"),
                },
                width: number(fields[5]),
                height: number(fields[6]),
                sample_rate: number(fields[7]),
                channels: number(fields[8]),
                language: fields[9].replace('-', ""),
                private: None,
                packets: Vec::new(),
            }),
            "packet" => streams[number::<usize>(fields[1])].packets.push(Listed {
                pts: number(fields[2]),
                dts: number(fields[3]),
                keyframe: fields[4] == "K",
                size: number(fields[5]),
                md5: fields[6].into(),
            }),
            other => panic!("no listing line starts with {other}"),
        }
    }
    for (index, size, md5) in privates {
        streams[index].private = Some((size, md5));
    }
    streams
}

fn md5(bytes: &[u8]) -> String {
    let mut hash = Md5::default();
    hash.update(bytes);
    let digest = hash.finish();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn demux(bytes: &[u8]) -> (Result<Notes, MediaError>, Collect) {
    let mut cursor = Cursor::new(bytes);
    let mut source = Source::seekable(&mut cursor);
    let mut sink = Collect::default();
    let result = read_mpegts(&mut source, &mut sink);
    (result, sink)
}

fn of_track(sink: &Collect, track: usize) -> Vec<&Collected> {
    let packets = sink.packets.iter();
    packets.filter(|packet| packet.track == track).collect()
}

/// The NAL units of a packet of four-byte lengths; `None` when the
/// lengths do not add up to the packet.
fn units(mut data: &[u8]) -> Option<Vec<&[u8]>> {
    let mut found = Vec::new();
    while !data.is_empty() {
        let length = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
        found.push(data.get(4..4 + length)?);
        data = &data[4 + length..];
    }
    Some(found)
}

fn check_track(name: &str, track: &Track, stream: &Stream) {
    assert_eq!(track.id, stream.pid, "{name}: PID");
    assert_eq!(track.kind, stream.kind, "{name}: kind");
    assert_eq!(track.codec, stream.codec, "{name}: codec");
    assert_eq!(track.timescale, 90_000, "{name}: timescale");
    assert_eq!(track.language, stream.language, "{name}: language");
    match stream.kind {
        Kind::Video => {
            let video = track.video.expect("a picture");
            assert_eq!(
                (video.width, video.height),
                (stream.width, stream.height),
                "{name}: size"
            );
            assert!(track.audio.is_none());
        }
        _ => {
            let audio = track.audio.expect("a sound");
            assert_eq!(audio.sample_rate, stream.sample_rate, "{name}: rate");
            assert_eq!(audio.channels, stream.channels, "{name}: channels");
            assert!(track.video.is_none());
        }
    }
    // ffmpeg's Matroska configuration is the same record for H.264 (the
    // parameter sets of the first access unit), AAC (the two bytes of
    // the AudioSpecificConfig) and MPEG-2 video (the sequence header
    // and its extension). Its HEVC record differs by design: it states
    // the arrays complete and works out fields this reader leaves at
    // "unknown", so only the size is compared there. MPEG audio, AC-3
    // and E-AC-3 have none on either side.
    match (&stream.private, &stream.codec) {
        (Some((size, _)), Codec::Hevc) => {
            assert_eq!(track.private.len(), *size, "{name}: hvcC size")
        }
        (Some((size, hash)), _) => {
            assert_eq!(track.private.len(), *size, "{name}: private size");
            assert_eq!(&md5(&track.private), hash, "{name}: private");
        }
        (None, _) => assert!(track.private.is_empty(), "{name}: private"),
    }
}

#[test]
fn fixtures_read_as_ffmpeg_reads_them() {
    for name in FIXTURES {
        let bytes = fs::read(fixture_dir().join(name)).expect("the fixture");
        let streams = listing(name);
        let (result, sink) = demux(&bytes);
        let notes = result.unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(notes, Notes::default(), "{name}: notes");
        assert!(sink.finished, "{name}");
        assert_eq!(sink.header.duration, None, "{name}");
        assert_eq!(sink.header.tracks.len(), streams.len(), "{name}: tracks");
        // Times start at the earliest first packet of any stream.
        let firsts = streams.iter().map(|stream| stream.packets[0].pts);
        let origin = firsts.min().expect("a stream");
        for (index, stream) in streams.iter().enumerate() {
            let track = &sink.header.tracks[index];
            check_track(name, track, stream);
            let packets = of_track(&sink, index);
            assert_eq!(
                packets.len(),
                stream.packets.len(),
                "{name}: packets of track {index}"
            );
            for (count, (ours, theirs)) in packets.iter().zip(&stream.packets).enumerate() {
                let place = format!("{name}: track {index} packet {count}");
                // Video times are the PES headers' and match exactly.
                // An audio frame after the first of its PES packet has
                // no time of its own: both count on from the PES
                // packet's time, and where a frame is no whole number
                // of ticks (44.1 kHz: 2089.8 for AAC) ffmpeg rounds the
                // running time down and the reader to the nearest, so
                // the two may differ by one tick, never more.
                let slack = if stream.kind == Kind::Audio { 1 } else { 0 };
                let apart = (ours.pts - (theirs.pts - origin)).abs();
                assert!(apart <= slack, "{place}: pts {} apart", apart);
                assert_eq!(ours.keyframe, theirs.keyframe, "{place}: key frame");
                assert_eq!(ours.data.len(), theirs.size, "{place}: size");
                assert_eq!(md5(&ours.data), theirs.md5, "{place}: bytes");
                // ffprobe gives every packet a decode time, the
                // presentation time where the stream states none; the
                // reader gives one only where the PES header has it.
                match ours.dts {
                    Some(dts) => assert_eq!(dts, theirs.dts - origin, "{place}: dts"),
                    None => assert_eq!(theirs.dts, theirs.pts, "{place}: dts"),
                }
                assert_eq!(ours.discard_end, 0, "{place}");
                if stream.kind == Kind::Audio {
                    assert!(ours.duration.is_some(), "{place}: duration");
                    assert!(ours.dts.is_none(), "{place}: dts");
                }
            }
        }
    }
}

#[test]
fn audio_durations_are_the_frames_samples() {
    // Samples a frame: AAC 1024, MPEG audio 1152, AC-3 and E-AC-3 1536.
    let cases = [
        ("h264-aac.ts", 1, 1024),
        ("h264-bframes-mp3.ts", 1, 1152),
        ("mpeg2-mp2.ts", 1, 1152),
        ("hevc-ac3.ts", 1, 1536),
        ("aac.ts", 0, 1024),
        ("eac3.ts", 0, 1536),
    ];
    for (name, index, samples) in cases {
        let bytes = fs::read(fixture_dir().join(name)).expect("the fixture");
        let (_, sink) = demux(&bytes);
        let rate = sink.header.tracks[index]
            .audio
            .expect("a sound")
            .sample_rate;
        let packets = of_track(&sink, index);
        let total: u64 = packets.iter().filter_map(|packet| packet.duration).sum();
        let exact = packets.len() as f64 * f64::from(samples) * 90_000.0 / rate;
        // Each PES packet's time starts the count again, so the sum is
        // within a tick for each of them, and never drifts further.
        assert!(
            (total as f64 - exact).abs() <= packets.len() as f64,
            "{name}: {total} for {exact}"
        );
        let step = f64::from(samples) * 90_000.0 / rate;
        for pair in packets.windows(2) {
            let gap = (pair[1].pts - pair[0].pts) as f64;
            assert!((gap - step).abs() <= 1.0, "{name}: a step of {gap}");
        }
    }
}

#[test]
fn video_packets_are_length_prefixed_and_carry_their_parameter_sets() {
    for (name, sets) in [
        ("h264-aac.ts", &[7u8, 8][..]),
        ("h264-bframes-mp3.ts", &[7, 8]),
        ("h264-ac3.m2ts", &[7, 8]),
        ("hevc-ac3.ts", &[32, 33, 34]),
    ] {
        let bytes = fs::read(fixture_dir().join(name)).expect("the fixture");
        let (_, sink) = demux(&bytes);
        let track = &sink.header.tracks[0];
        let hevc = track.codec == Codec::Hevc;
        let kind = |unit: &[u8]| {
            if hevc {
                (unit[0] >> 1) & 0x3F
            } else {
                unit[0] & 0x1F
            }
        };
        let packets = of_track(&sink, 0);
        assert!(packets[0].keyframe, "{name}");
        for (count, packet) in packets.iter().enumerate() {
            let found = units(&packet.data).unwrap_or_else(|| panic!("{name}: packet {count}"));
            assert!(!found.is_empty(), "{name}: packet {count}");
            // No access unit delimiter is left.
            let delimiter = if hevc { 35 } else { 9 };
            assert!(
                found.iter().all(|unit| kind(unit) != delimiter),
                "{name}: packet {count}"
            );
        }
        // The first packet's parameter sets are the configuration's.
        let first = units(&packets[0].data).expect("NAL units");
        for set in sets {
            let unit = first
                .iter()
                .find(|unit| kind(unit) == *set)
                .expect("a parameter set");
            let held = track
                .private
                .windows(unit.len())
                .any(|window| window == *unit);
            assert!(held, "{name}: parameter set {set}");
        }
    }
}

#[test]
fn the_fixtures_exercise_what_they_are_for() {
    // B-frames: packets are in decode order, so times go back.
    let bytes = fs::read(fixture_dir().join("h264-bframes-mp3.ts")).expect("the fixture");
    let (_, sink) = demux(&bytes);
    let video = of_track(&sink, 0);
    assert!(video.windows(2).any(|pair| pair[1].pts < pair[0].pts));
    assert!(
        video
            .iter()
            .all(|packet| packet.dts.is_some_and(|dts| dts <= packet.pts))
    );
    let decode: Vec<i64> = video.iter().filter_map(|packet| packet.dts).collect();
    assert!(decode.windows(2).all(|pair| pair[0] < pair[1]));
    let colour = sink.header.tracks[0].video.and_then(|video| video.colour);
    let colour = colour.expect("a colour description");
    assert_eq!(
        (
            colour.matrix,
            colour.transfer,
            colour.primaries,
            colour.range
        ),
        (1, 1, 1, 1)
    );
    // The earliest first time is zero.
    let firsts = (0..2).map(|track| of_track(&sink, track)[0].pts);
    assert_eq!(firsts.min(), Some(0));
    // Languages come from the program map.
    for (name, language) in [("h264-aac.ts", "eng"), ("hevc-ac3.ts", "fra")] {
        let bytes = fs::read(fixture_dir().join(name)).expect("the fixture");
        let (_, sink) = demux(&bytes);
        assert_eq!(sink.header.tracks[1].language, language);
    }
}

#[test]
fn a_fixture_read_as_a_stream_gives_the_same() {
    for name in FIXTURES {
        let bytes = fs::read(fixture_dir().join(name)).expect("the fixture");
        let (_, from_file) = demux(&bytes);
        let mut reader = bytes.as_slice();
        let mut source = Source::stream(&mut reader);
        let mut from_stream = Collect::default();
        read_mpegts(&mut source, &mut from_stream).expect("a stream");
        assert_eq!(from_file.header, from_stream.header, "{name}");
        assert_eq!(from_file.packets, from_stream.packets, "{name}");
    }
}

/// What a reading may give for input that is not to be trusted: an
/// error, or packets no larger in all than the file they came from.
fn check_bounded(name: &str, bytes: &[u8]) {
    let (result, sink) = demux(bytes);
    let held: usize = sink.packets.iter().map(|packet| packet.data.len()).sum();
    // A packet is bytes of the file, less headers, plus four bytes of
    // length for each NAL unit in place of three or four of start code.
    assert!(
        held <= bytes.len() + bytes.len() / 3 + 16,
        "{name}: {held} bytes out of {}",
        bytes.len()
    );
    for track in &sink.header.tracks {
        assert!(track.private.len() <= bytes.len(), "{name}: private");
        if let Some(video) = track.video {
            assert!(
                video.width <= 65_535 && video.height <= 65_535,
                "{name}: size"
            );
            assert!(video.width > 0 && video.height > 0, "{name}: size");
        }
        if let Some(audio) = track.audio {
            assert!(
                audio.channels > 0 && audio.sample_rate > 0.0,
                "{name}: sound"
            );
        }
    }
    if let Ok(notes) = result {
        assert!(sink.finished, "{name}");
        assert!(
            !sink.header.tracks.is_empty(),
            "{name}: a header without tracks"
        );
        assert!(
            notes.warnings.len() + notes.losses.len() < 1000,
            "{name}: notes"
        );
    }
    for packet in &sink.packets {
        assert!(
            packet.track < sink.header.tracks.len(),
            "{name}: track index"
        );
    }
}

#[test]
fn hostile_streams_end_in_an_error_or_a_bounded_reading() {
    let directory = fixture_dir().join("hostile");
    let mut names: Vec<PathBuf> = fs::read_dir(&directory)
        .expect("the hostile fixtures")
        .map(|entry| entry.expect("an entry").path())
        .collect();
    names.sort();
    assert!(names.len() >= 12, "the hostile fixtures are missing");
    for path in names {
        let name = path
            .file_name()
            .expect("a name")
            .to_string_lossy()
            .into_owned();
        let bytes = fs::read(&path).expect("the fixture");
        check_bounded(&name, &bytes);
        // Read as a stream too: no seeking hides a different path.
        let mut reader = bytes.as_slice();
        let mut source = Source::stream(&mut reader);
        let _ = read_mpegts(&mut source, &mut Collect::default());
    }
}

/// A small generator of the same numbers every run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound.max(1) as u64) as usize
    }
}

#[test]
fn damaged_fixtures_never_panic() {
    let mut random = Random(0x5EED);
    for name in FIXTURES {
        let bytes = fs::read(fixture_dir().join(name)).expect("the fixture");
        // Cut anywhere.
        for _ in 0..24 {
            let length = random.below(bytes.len());
            check_bounded(name, &bytes[..length]);
        }
        // Bytes changed: a few, then many.
        for round in 0..40 {
            let mut damaged = bytes.clone();
            let changes = if round < 20 {
                1 + random.below(4)
            } else {
                64 + random.below(512)
            };
            for _ in 0..changes {
                let at = random.below(damaged.len());
                damaged[at] = random.next() as u8;
            }
            check_bounded(name, &damaged);
        }
        // Stretches taken out, so packets are missing and misaligned.
        for _ in 0..16 {
            let mut damaged = bytes.clone();
            let start = random.below(damaged.len());
            let length = random.below(2000).min(damaged.len() - start);
            damaged.drain(start..start + length);
            check_bounded(name, &damaged);
        }
        // The first packets (the tables, the parameter sets) damaged.
        for _ in 0..40 {
            let mut damaged = bytes.clone();
            for _ in 0..1 + random.below(6) {
                let at = random.below(damaged.len().min(4000));
                damaged[at] ^= 1 << random.below(8);
            }
            check_bounded(name, &damaged);
        }
    }
}
