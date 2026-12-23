//! The sample index, the track descriptions and every packet of
//! Matroska, WebM and MPEG-TS files (`media::scan`) against what two
//! other readers say of files ffmpeg and mkvmerge wrote
//! (`scripts/gen-demux-stream-fixtures.sh`): ffprobe's packets (times,
//! sizes, key flags), the bytes of each packet as ffmpeg copies them
//! out, and the picture kinds worked out from ffmpeg's trace of every
//! packet's headers (`<name>.expected`).
#![cfg(any(feature = "media", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::io::zip::crc32;
use sublime::media::index::{DISPOSABLE, LEADING, Level, OPEN, SYNC, SampleIndex, TrackInfo};
use sublime::media::scan::{Container, Fetched, Scanned, Step};
use sublime::media::{MediaError, TrackKind};

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/demux")
}

struct Row {
    pts: i64,
    dts: Option<i64>,
    duration: Option<u32>,
    size: u32,
    key: bool,
    flags: Option<u8>,
    crc: u32,
}

struct Stream {
    kind: String,
    codec: String,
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
                codec: fields[3].to_string(),
                timescale: fields[4].parse().expect("timescale"),
                rows: Vec::new(),
            });
            continue;
        }
        streams.last_mut().expect("a stream").rows.push(Row {
            pts: fields[0].parse().expect("pts"),
            dts: fields[1].parse().ok(),
            duration: fields[2].parse().ok(),
            size: fields[3].parse().expect("size"),
            key: fields[5] == "K",
            flags: fields[6].parse().ok(),
            crc: u32::from_str_radix(fields[7], 16).expect("crc"),
        });
    }
    streams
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
        .filter(|name| name.ends_with(".mkv") || name.ends_with(".webm") || name.ends_with(".ts"))
        .collect();
    names.sort();
    names
}

fn container(name: &str) -> Container {
    if name.ends_with(".ts") {
        Container::MpegTs
    } else {
        Container::Matroska
    }
}

/// A file being read as a host reads it: fed what is asked for, and
/// what was fed counted.
struct Host {
    bytes: Vec<u8>,
    scanned: Scanned,
    fed: u64,
    rounds: usize,
}

impl Host {
    fn of(name: &str, bytes: Vec<u8>) -> Host {
        Host {
            scanned: Scanned::new(container(name), bytes.len() as u64),
            bytes,
            fed: 0,
            rounds: 0,
        }
    }

    fn named(name: &str) -> Host {
        Host::of(name, fs::read(fixture_dir().join(name)).expect("fixture"))
    }

    fn feed(&mut self, offset: u64, length: u64) {
        let range = offset as usize..(offset + length) as usize;
        let piece = self.bytes.get(range).expect("a range of the file").to_vec();
        self.fed += length;
        self.rounds += 1;
        assert!(self.rounds < 1 << 20, "the file is asked for without end");
        self.scanned.feed(offset, piece).expect("feeds");
    }

    fn run(
        &mut self,
        mut call: impl FnMut(&mut Scanned) -> Result<Step, MediaError>,
    ) -> Result<(), MediaError> {
        loop {
            match call(&mut self.scanned)? {
                Step::Ready => return Ok(()),
                Step::Need(offset, length) => self.feed(offset, length),
            }
        }
    }

    fn open(&mut self) -> Result<(), MediaError> {
        self.run(Scanned::open)
    }

    fn scan(&mut self) -> Result<(), MediaError> {
        self.run(|scanned| scanned.scan(None))
    }

    fn fetch(
        &mut self,
        mut call: impl FnMut(&mut Scanned) -> Result<Result<Vec<Fetched>, Step>, MediaError>,
    ) -> Result<Vec<Fetched>, MediaError> {
        loop {
            match call(&mut self.scanned)? {
                Ok(fetched) => return Ok(fetched),
                Err(Step::Need(offset, length)) => self.feed(offset, length),
                Err(Step::Ready) => panic!("a read that is ready hands its packets over"),
            }
        }
    }

    /// The bytes of samples `first` to `first + count - 1`: read from
    /// the file where the index gives ranges, by the reader otherwise.
    fn packets(&mut self, track: usize, first: usize, count: usize) -> Vec<Vec<u8>> {
        if self.scanned.direct(track) {
            return self
                .scanned
                .ranges(track, first, count)
                .into_iter()
                .map(|(offset, size)| {
                    self.bytes[offset as usize..offset as usize + size as usize].to_vec()
                })
                .collect();
        }
        let mut packets = Vec::new();
        while packets.len() < count {
            let (from, left) = (first + packets.len(), count - packets.len());
            let fetched = self
                .fetch(|scanned| scanned.fetch(track, from, left))
                .expect("fetches");
            if fetched.is_empty() {
                break;
            }
            packets.extend(fetched.into_iter().map(|packet| packet.data));
        }
        packets
    }
}

fn whole(name: &str) -> Host {
    let mut host = Host::named(name);
    host.open().expect("opens");
    host.scan().expect("scans");
    assert!(host.scanned.complete());
    host
}

fn shown(index: &SampleIndex, at: usize) -> i64 {
    index.dts[at] + i64::from(index.pts_offset[at])
}

/// The time a transport stream's times are counted from: the earliest
/// of its streams' first times.
fn origin(name: &str, streams: &[Stream]) -> i64 {
    if !name.ends_with(".ts") {
        return 0;
    }
    streams
        .iter()
        .filter_map(|stream| stream.rows.first())
        .map(|row| row.pts)
        .min()
        .unwrap_or(0)
}

#[test]
fn every_sample_is_when_and_what_ffprobe_says() {
    let all = names();
    assert_eq!(all.len(), 12, "the fixtures are all here");
    for name in all {
        let mut host = whole(&name);
        let streams = expected(&name);
        let transport = name.ends_with(".ts");
        let start = origin(&name, &streams);
        assert_eq!(host.scanned.tracks.len(), streams.len(), "{name}: tracks");
        for (at, stream) in streams.iter().enumerate() {
            let info = host.scanned.tracks[at].clone();
            assert_eq!(info.kind.name(), stream.kind, "{name}: kind");
            assert_eq!(info.timescale, stream.timescale, "{name}: timescale");
            let index = host.scanned.index(at).expect("an index");
            assert_eq!(index.level, Level::All);
            assert_eq!(index.size.len(), stream.rows.len(), "{name}: samples");
            assert_eq!(info.sample_count, stream.rows.len());
            let keys = stream.rows.iter().filter(|row| row.key).count();
            assert_eq!(info.keyframe_count, keys, "{name}, track {at}: keys");
            // ffprobe takes a codec delay off every time, each rounded
            // on its own; ours are the file's, and the delay is given
            // once, rounded once.
            // In a transport stream a PES packet states one time for
            // the several audio frames in it: we count the others from
            // their samples, ffprobe adds up a frame length cut to a
            // whole tick, and the two part by a tick or two before the
            // next PES packet.
            let slack = if transport && stream.kind == "audio" {
                3
            } else {
                i64::from(index.start_ticks != 0)
            };
            let count = stream.rows.len();
            for (number, row) in stream.rows.iter().enumerate() {
                let what = format!("{name}, track {at}, sample {number}");
                let pts = shown(&index, number) - index.start_ticks;
                let wanted = row.pts - start;
                assert!((pts - wanted).abs() <= slack, "{what}: pts {pts}, {wanted}");
                assert!(index.dts[number] <= shown(&index, number), "{what}: order");
                if number > 0 {
                    assert!(index.dts[number] > index.dts[number - 1], "{what}: dts");
                }
                if transport
                    && stream.kind == "video"
                    && let Some(dts) = row.dts
                {
                    assert_eq!(index.dts[number], dts - start, "{what}: dts");
                }
                assert_eq!(index.size[number], row.size, "{what}: size");
                // A length ffprobe gives is the stated one where the
                // file states one, and a rounded nominal one elsewhere;
                // ours is the gap to the next sample, which differs by
                // the rounding of a tick. The last sample of a track
                // has no next.
                if let Some(duration) = row.duration.filter(|_| number + 1 < count) {
                    let ours = i64::from(index.duration[number]);
                    let far = (ours - i64::from(duration)).abs();
                    assert!(far <= 1, "{what}: duration {ours}, {duration}");
                }
                assert_eq!(index.offset[number] >= 0, host.scanned.direct(at), "{what}");
            }
            if let Some(wanted) = stream
                .rows
                .iter()
                .map(|row| row.flags)
                .collect::<Option<Vec<u8>>>()
            {
                assert_eq!(index.flags, wanted, "{name}, track {at}: flags");
            } else {
                assert!(index.flags.iter().all(|flags| *flags == SYNC), "{name}");
            }
            // Every packet's bytes, asked for a few at a time from
            // places that are not where a unit starts.
            let mut number = 0;
            for run in [1usize, 5, 2, 9, 64].iter().cycle() {
                if number >= count {
                    break;
                }
                let packets = host.packets(at, number, *run);
                assert_eq!(packets.len(), (*run).min(count - number), "{name}: a run");
                for packet in packets {
                    let what = format!("{name}, track {at}, sample {number}");
                    assert_eq!(packet.len() as u32, stream.rows[number].size, "{what}");
                    assert_eq!(crc32(&packet), stream.rows[number].crc, "{what}: bytes");
                    number += 1;
                }
            }
            // And backwards, each on its own.
            for number in (0..count).rev().step_by(7) {
                let packets = host.packets(at, number, 1);
                assert_eq!(crc32(&packets[0]), stream.rows[number].crc, "{name}: back");
            }
            // Reading packets again leaves the index as it was.
            assert!(host.scanned.complete(), "{name}: still whole");
            host.scan().expect("scans");
            let after = host.scanned.index(at).expect("an index");
            assert_eq!(after, index, "{name}: the same index");
            let named = ["h264", "hevc", "vp9", "av1", "opus", "aac", "mp3"];
            if named.contains(&stream.codec.as_str()) {
                assert_eq!(info.codec.name(), stream.codec, "{name}: codec");
            }
        }
    }
}

fn track(scanned: &Scanned, kind: TrackKind) -> &TrackInfo {
    scanned
        .tracks
        .iter()
        .find(|track| track.kind == kind)
        .expect("a track")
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
    for name in ["h264-aac.mkv", "h264-adts.ts", "h264-stripped.mkv"] {
        let open = flags(name);
        assert_eq!(
            open.iter().filter(|flags| **flags == SYNC).count(),
            1,
            "{name}"
        );
        assert!(
            open.iter().filter(|flags| **flags == OPEN).count() >= 1,
            "{name}"
        );
        assert!(open.contains(&LEADING) && open.contains(&(LEADING | DISPOSABLE)));
    }
    for name in ["hevc-opus.mkv", "hevc-adts.ts"] {
        let hevc = flags(name);
        assert!(
            hevc.iter().filter(|flags| **flags == OPEN).count() >= 1,
            "{name}"
        );
        assert!(hevc.contains(&LEADING), "{name}");
    }
    // The transport stream's times wrap inside the file.
    let wrap = expected("h264-wrap.ts");
    let first = wrap[0].rows.first().expect("a row").pts;
    let last = wrap[0].rows.last().expect("a row").pts;
    assert!(first < 0 && last > 0);
}

#[test]
fn a_matroska_file_is_described() {
    let host = whole("hevc-opus.mkv");
    let scanned = &host.scanned;
    assert_eq!(scanned.facts.container, "matroska");
    assert_eq!(
        (scanned.facts.timescale, scanned.facts.duration),
        (1000, 3008)
    );
    assert!(!scanned.facts.fragmented && !scanned.facts.index_first);
    assert!(scanned.warnings.is_empty(), "{:?}", scanned.warnings);
    let info = track(scanned, TrackKind::Video);
    assert_eq!(info.codec_string, "hvc1.2.4.L30.90");
    assert_eq!(
        (info.id, info.timescale, info.duration_ticks),
        (1, 1000, 3000)
    );
    assert!(info.edits.is_empty());
    let video = info.video.as_ref().expect("a picture");
    assert_eq!((video.coded_width, video.display_width), (64, 64));
    // Twelve pictures a second are 83 and 84 ticks of a millisecond;
    // the file states the length, and the times keep to it.
    assert_eq!(video.frame_rate, Some((12, 1)));
    assert!(!video.variable);
    assert_eq!((video.min_frame_ticks, video.max_frame_ticks), (83, 84));
    assert_eq!(video.stream.bit_depth, 10);
    let colour = video.colour.expect("a colour");
    assert_eq!(
        (colour.primaries, colour.transfer, colour.matrix),
        (9, 16, 9)
    );
    let range = video.high_range.as_ref().expect("high dynamic range");
    assert_eq!(range.kind, "pq");
    assert_eq!(
        range.mastering.expect("a mastering display").red,
        [0.68, 0.32]
    );
    assert_eq!(range.light.expect("light levels").max_cll, 1000);
    assert!(video.has_b_frames && !video.closed_groups);
    let index = scanned.index(0).expect("an index");
    assert_eq!((index.start_ticks, index.presented_ticks), (0, 3000));
    assert_eq!(index.reorder_depth, 2);
    // Opus: 312 samples of delay are 6.5 ms, 7 ticks; the last packet
    // says to drop 648 samples of its 960.
    let sound = track(scanned, TrackKind::Audio);
    assert_eq!(sound.codec_string, "opus");
    assert_eq!(&sound.description[..8], b"OpusHead");
    let audio = sound.audio.expect("a sound");
    assert_eq!((audio.sample_rate, audio.channels), (48_000, 1));
    assert_eq!((audio.encoder_delay, audio.padding), (312, 648));
    let index = scanned.index(1).expect("an index");
    assert_eq!((index.start_ticks, index.presented_ticks), (7, 3000));
    assert_eq!(index.duration.last(), Some(&20));

    // WebM: VP9 comes without a record, and its first key frame says
    // what one would.
    let host = whole("vp9-opus.webm");
    assert_eq!(host.scanned.facts.container, "webm");
    let info = track(&host.scanned, TrackKind::Video);
    assert_eq!(info.codec_string, "vp09.00.10.08");
    assert!(info.description.is_empty());
    let host = whole("av1-opus.webm");
    let info = track(&host.scanned, TrackKind::Video);
    assert_eq!(info.codec_string, "av01.0.00M.08");
    assert_eq!(info.description[0], 0x81);
    // Uncompressed sound is named as WebCodecs names it.
    let host = whole("laced.mkv");
    assert_eq!(host.scanned.tracks[2].codec_string, "pcm-s16");
    assert_eq!(host.scanned.tracks[1].codec_string, "mp3");
    // A live stream's file: no Cues, no duration, and the same index.
    let live = whole("vp9-live.webm");
    assert_eq!(live.scanned.facts.duration, 3021);
    assert!(live.scanned.cue_times(0).is_empty());
}

/// Sound that starts a second in: its first packet's lead-in is thrown
/// away, so it is heard from the block's own time, not `CodecDelay`
/// before it. ffprobe's `start_time` says the same.
#[test]
fn late_sound_starts_where_it_is_heard() {
    let late = whole("late-opus.webm");
    let sound = track(&late.scanned, TrackKind::Audio);
    assert_eq!(sound.audio.expect("a sound").encoder_delay, 312);
    assert_eq!(sound.start_us, 1_001_000);
    assert_eq!(track(&late.scanned, TrackKind::Video).start_us, 0);
}

#[test]
fn a_transport_stream_is_described() {
    let host = whole("h264-adts.ts");
    let scanned = &host.scanned;
    assert_eq!(scanned.facts.container, "mpegts");
    assert_eq!(scanned.facts.timescale, 90_000);
    let info = track(scanned, TrackKind::Video);
    assert_eq!((info.id, info.timescale), (256, 90_000));
    assert_eq!(info.codec_string, "avc1.64000a");
    // An `avcC` made of the stream's own parameter sets.
    assert_eq!(&info.description[..4], [1, 0x64, 0, 0x0A]);
    let video = info.video.as_ref().expect("a picture");
    assert_eq!((video.coded_width, video.coded_height), (64, 64));
    assert_eq!(video.frame_rate, Some((12, 1)));
    assert_eq!((video.min_frame_ticks, video.max_frame_ticks), (7500, 7500));
    assert!(video.has_b_frames && !video.closed_groups);
    // The picture's first time is a frame of sound after the sound's.
    assert_eq!(info.start_us, 46_444);
    let sound = track(scanned, TrackKind::Audio);
    assert_eq!(sound.codec_string, "mp4a.40.2");
    assert_eq!(sound.description, [0x13, 0x88]);
    let audio = sound.audio.expect("a sound");
    assert_eq!((audio.sample_rate, audio.channels), (22_050, 1));
    // A transport stream states neither.
    assert_eq!((audio.encoder_delay, audio.padding), (0, 0));
    assert_eq!(sound.start_us, 0);
    let index = scanned.index(1).expect("an index");
    assert!(index.offset.iter().all(|offset| *offset == -1));
    assert_eq!(index.start_ticks, 0);
    // 1,024 samples at 22.05 kHz are 4,179.6 ticks: counted, not
    // added up, so the lengths are 4,180 and 4,179 in turn.
    assert_eq!(&index.duration[..3], [4180, 4179, 4180]);
}

#[test]
fn key_frames_are_known_from_the_cues_before_any_cluster_is_read() {
    for name in [
        "h264-aac.mkv",
        "hevc-opus.mkv",
        "vp9-opus.webm",
        "av1-opus.webm",
        "laced.mkv",
    ] {
        let mut host = Host::named(name);
        host.open().expect("opens");
        let streams = expected(name);
        assert!(!host.scanned.complete(), "{name}");
        assert_eq!(host.scanned.known(0), 0, "{name}: nothing is indexed");
        let keys: Vec<i64> = streams[0]
            .rows
            .iter()
            .filter(|row| row.key)
            .map(|row| row.pts)
            .collect();
        assert_eq!(host.scanned.cue_times(0), keys, "{name}: the Cues");
        assert!(
            host.scanned.cue_times(1).is_empty(),
            "{name}: sound has none"
        );
        // The packets from each key frame, by time, before the index.
        for key in &keys {
            let from = streams[0]
                .rows
                .iter()
                .position(|row| row.pts == *key)
                .expect("the key");
            let time = *key + 40;
            let fetched = host
                .fetch(|scanned| scanned.fetch_from(0, time, 5))
                .expect("fetches");
            assert_eq!(fetched.len(), 5.min(streams[0].rows.len() - from), "{name}");
            for (number, packet) in fetched.iter().enumerate() {
                let row = &streams[0].rows[from + number];
                assert_eq!(packet.pts, row.pts, "{name}: a time");
                assert_eq!(crc32(&packet.data), row.crc, "{name}: bytes by time");
                let wanted = row.flags.expect("flags") & (SYNC | OPEN);
                assert_eq!(packet.flags & (SYNC | OPEN), wanted, "{name}: a kind");
            }
        }
        // Sound has no cue: its first key frame.
        let fetched = host
            .fetch(|scanned| scanned.fetch_from(1, 1500, 2))
            .expect("fetches");
        assert_eq!(crc32(&fetched[0].data), streams[1].rows[0].crc, "{name}");
        // The index is made as reads reach it, and packets read again
        // meanwhile do not disturb it.
        host.run(|scanned| scanned.scan(Some((0, 4))))
            .expect("scans");
        assert!(
            host.scanned.known(0) >= 4 && !host.scanned.complete(),
            "{name}"
        );
        let early = host.packets(0, 1, 3);
        assert_eq!(crc32(&early[2]), streams[0].rows[3].crc, "{name}: early");
        let partial = host.scanned.index(0).expect("an index");
        assert!(partial.size.len() >= 4 && partial.size.len() < streams[0].rows.len());
        host.scan().expect("scans");
        let index = host.scanned.index(0).expect("an index");
        assert_eq!(index.size.len(), streams[0].rows.len(), "{name}");
        assert_eq!(index.size[..partial.size.len()], partial.size[..], "{name}");
    }
}

#[test]
fn packets_are_read_again_while_the_pass_is_on_its_way() {
    // Tracks whose packets the reader puts together: a transport
    // stream's, and Matroska frames stripped of their first bytes or
    // deflated.
    for name in [
        "h264-adts.ts",
        "hevc-adts.ts",
        "h264-stripped.mkv",
        "laced-groups.mkv",
    ] {
        let mut host = Host::named(name);
        host.open().expect("opens");
        let streams = expected(name);
        let count = streams[0].rows.len();
        for upto in [2usize, 9, 17, count] {
            host.run(|scanned| scanned.scan(Some((0, upto))))
                .expect("scans");
            assert!(host.scanned.known(0) >= upto.min(count), "{name}");
            assert!(!host.scanned.direct(0), "{name}");
            let first = upto.saturating_sub(2);
            let packets = host.packets(0, first, 2);
            for (number, packet) in packets.iter().enumerate() {
                let row = &streams[0].rows[first + number];
                assert_eq!(crc32(packet), row.crc, "{name}: sample {}", first + number);
            }
        }
        host.scan().expect("scans");
        let last = host.packets(0, count - 1, 5);
        assert_eq!(last.len(), 1, "{name}: the last packet alone");
        assert_eq!(crc32(&last[0]), streams[0].rows[count - 1].crc, "{name}");
        // Every sound packet too, from the end backwards.
        let sound = streams[1].rows.len();
        for number in (0..sound).rev() {
            let packets = host.packets(1, number, 1);
            assert_eq!(
                crc32(&packets[0]),
                streams[1].rows[number].crc,
                "{name}: {number}"
            );
        }
    }
}

/// Opens, scans and reads a file that may be anything: `Ok` with the
/// packets it gave, or the error it was refused with.
fn survive(name: &str, bytes: Vec<u8>) -> Result<usize, MediaError> {
    let mut host = Host::of(name, bytes);
    host.open()?;
    host.scan()?;
    let mut given = 0;
    for at in 0..host.scanned.tracks.len() {
        let index = host.scanned.index(at).expect("an index");
        let count = index.size.len();
        assert_eq!(host.scanned.tracks[at].sample_count, count);
        for number in 1..count {
            assert!(index.dts[number] >= index.dts[number - 1] || name.ends_with(".ts"));
        }
        if host.scanned.direct(at) {
            for (offset, size) in host.scanned.ranges(at, 0, count) {
                let end = offset + u64::from(size);
                assert!(end <= host.bytes.len() as u64, "{name}: inside the file");
            }
            given += count;
            continue;
        }
        let mut number = 0;
        while number < count {
            let fetched = host.fetch(|scanned| scanned.fetch(at, number, 16))?;
            if fetched.is_empty() {
                break;
            }
            number += fetched.len();
        }
        given += number;
    }
    Ok(given)
}

#[test]
fn files_cut_short_give_their_whole_packets() {
    for name in names() {
        let bytes = fs::read(fixture_dir().join(&name)).expect("fixture");
        let streams = expected(&name);
        let all: usize = streams.iter().map(|stream| stream.rows.len()).sum();
        assert_eq!(survive(&name, bytes.clone()).expect("whole"), all, "{name}");
        let mut before = 0;
        for length in (0..bytes.len()).step_by(211) {
            // A file cut inside its header is refused; past it, the
            // packets that are whole are given, never more than there
            // are, and more the longer the file.
            match survive(&name, bytes[..length].to_vec()) {
                Ok(given) => {
                    // A transport stream's last PES packet is taken
                    // for whole at the file's end, wherever that is.
                    assert!(given <= all, "{name} at {length}: {given} packets");
                    assert!(given + 2 >= before, "{name} at {length}: {given}, {before}");
                    before = before.max(given);
                }
                Err(error) => assert!(before == 0, "{name} at {length}: {error}"),
            }
        }
        assert!(before > all / 2, "{name}: {before} of {all}");
    }
}

#[test]
fn damaged_files_fail_cleanly() {
    // Every byte of the first part of each file damaged in turn, and a
    // byte in every hundred after it: refused, or read as far as it
    // can be, without a panic or a read past the file.
    for name in names() {
        let bytes = fs::read(fixture_dir().join(&name)).expect("fixture");
        let places = (0..bytes.len().min(1200)).chain((1200..bytes.len()).step_by(97));
        for at in places {
            for value in [0x00u8, 0xFF, bytes[at] ^ 0x40] {
                if value == bytes[at] {
                    continue;
                }
                let mut damaged = bytes.clone();
                damaged[at] = value;
                let _ = survive(&name, damaged);
            }
        }
    }
}

#[test]
fn a_step_stopped_for_want_of_bytes_is_taken_again_whole() {
    // Fed a few hundred bytes at a time, whatever is asked for: the
    // index is the one a file fed whole gives.
    for name in names() {
        let reference = whole(&name);
        let mut host = Host::named(&name);
        let mut rounds = 0;
        loop {
            let step = if host.scanned.tracks.is_empty() {
                host.scanned.open().expect("opens")
            } else {
                host.scanned.scan(None).expect("scans")
            };
            match step {
                Step::Need(offset, length) => host.feed(offset, length.min(317)),
                Step::Ready if host.scanned.complete() => break,
                Step::Ready => {}
            }
            rounds += 1;
            assert!(rounds < 1 << 16, "{name}: no end");
        }
        for at in 0..reference.scanned.tracks.len() {
            assert_eq!(
                host.scanned.index(at),
                reference.scanned.index(at),
                "{name}"
            );
            assert_eq!(
                host.scanned.tracks[at], reference.scanned.tracks[at],
                "{name}"
            );
        }
    }
}
