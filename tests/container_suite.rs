//! The containers against ffmpeg: every fixture under
//! `tests/fixtures/containers` (made by `scripts/gen-container-fixtures.sh` with
//! ffmpeg, mkvmerge, opusenc and flac) is demuxed and held to what ffmpeg
//! read from it (`expected.txt`, from `scripts/gen-container-expected.sh`):
//! the streams, each one's packet count, the MD5 of its packets' bytes,
//! its key frames and every packet's time. Then every fixture goes into
//! every container that holds one of its codecs and is read back.

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::{Source, TagKey};
use sublime::converters::media::{Container, read_media, remux};
use sublime::event::amend_bytes;
use sublime::io::flac::md5::Md5;
use sublime::media::stream::filter::{MediaOptions, TrackChoice};
use sublime::media::stream::{Codec, Collect, Kind, MediaError, Notes};

fn fixture_dir() -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/fixtures/containers");
    path
}

fn container_of(name: &str) -> Container {
    match name.rsplit('.').next().unwrap_or("") {
        "mkv" | "mka" => Container::Matroska,
        "webm" => Container::WebM,
        "ogg" | "oga" | "ogv" => Container::Ogg,
        "opus" => Container::Opus,
        "flac" => Container::Flac,
        "ts" | "m2ts" => Container::MpegTs,
        other => panic!("no container for .{other}"),
    }
}

fn demux(
    container: Container,
    bytes: &[u8],
    seekable: bool,
) -> Result<(Collect, Notes), MediaError> {
    let mut collect = Collect::default();
    let notes = if seekable {
        let mut cursor = Cursor::new(bytes);
        let mut source = Source::seekable(&mut cursor);
        read_media(container, &mut source, &mut collect)?
    } else {
        let mut reader: &[u8] = bytes;
        let mut source = Source::stream(&mut reader);
        read_media(container, &mut source, &mut collect)?
    };
    assert!(collect.finished, "the demuxer finished its sink");
    Ok((collect, notes))
}

fn convert(
    from: Container,
    to: Container,
    bytes: &[u8],
    options: MediaOptions,
) -> Result<(Vec<u8>, Notes), MediaError> {
    let mut cursor = Cursor::new(bytes);
    let mut source = Source::seekable(&mut cursor);
    let mut output = Vec::new();
    let remuxed = remux(from, to, &mut source, &mut output, options)?;
    let amendments: Vec<sublime::event::Amendment> = remuxed
        .amendments
        .into_iter()
        .map(|(offset, bytes, what)| sublime::event::Amendment {
            offset,
            bytes,
            what,
        })
        .collect();
    amend_bytes(&mut output, &amendments);
    Ok((output, remuxed.notes))
}

fn md5_hex(md5: Md5) -> String {
    md5.finish()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct Expected {
    file: String,
    codec: String,
    packets: usize,
    md5: String,
    keyframes: usize,
    times: Vec<i64>,
}

fn expectations() -> Vec<Expected> {
    let text = fs::read_to_string(fixture_dir().join("expected.txt")).expect("expected.txt");
    text.lines()
        .map(|line| {
            let fields: Vec<&str> = line.split('|').collect();
            Expected {
                file: fields[0].to_string(),
                codec: fields[2].to_string(),
                packets: fields[3].parse().expect("a count"),
                md5: fields[4].to_string(),
                keyframes: fields[5].parse().expect("a count"),
                times: fields[6]
                    .split(',')
                    .map(|time| time.parse().expect("a time"))
                    .collect(),
            }
        })
        .collect()
}

/// ffmpeg's name for a codec.
fn ffmpeg_name(codec: &Codec) -> &'static str {
    match codec {
        Codec::Vp8 => "vp8",
        Codec::Vp9 => "vp9",
        Codec::Av1 => "av1",
        Codec::H264 => "h264",
        Codec::Hevc => "hevc",
        Codec::Theora => "theora",
        Codec::Opus => "opus",
        Codec::Vorbis => "vorbis",
        Codec::Flac => "flac",
        Codec::Aac => "aac",
        Codec::Mp3 => "mp3",
        Codec::Ac3 => "ac3",
        Codec::SubRip => "subrip",
        _ => "other",
    }
}

/// The microseconds a packet's time may differ from ffmpeg's. Matroska
/// times are whole milliseconds, and where a track has a codec delay
/// ffmpeg rounds after subtracting it and we do not round at all. ffmpeg
/// times a Vorbis stream's first packet before zero by the length it
/// would have had, and the frames of a laced block from the lacing; a
/// chained file's second link starts again from zero there and carries
/// on here.
fn tolerance(file: &str, codec: &str, index: usize) -> Option<i64> {
    if file == "chained.opus" && index > 100 {
        return None;
    }
    if codec == "vorbis" && index == 0 {
        return Some(3_000);
    }
    if file.starts_with("laced-") || file.starts_with("mkvmerge-") {
        return Some(3_000);
    }
    // ffmpeg starts an AC-3 or MP3 track in Matroska a packet early.
    if matches!(codec, "ac3") {
        return Some(6_000);
    }
    Some(1_000)
}

#[test]
fn every_fixture_reads_as_ffmpeg_reads_it() {
    let expectations = expectations();
    let mut files: Vec<&str> = expectations.iter().map(|line| line.file.as_str()).collect();
    files.dedup();
    assert!(files.len() >= 20, "the fixtures are listed");
    for file in files {
        let bytes = fs::read(fixture_dir().join(file)).expect("a fixture");
        for seekable in [true, false] {
            let (collect, _) = demux(container_of(file), &bytes, seekable)
                .unwrap_or_else(|error| panic!("{file}: {error}"));
            let streams: Vec<&Expected> = expectations
                .iter()
                .filter(|line| line.file == file)
                .collect();
            assert_eq!(collect.header.tracks.len(), streams.len(), "{file}: tracks");
            for (index, expected) in streams.iter().enumerate() {
                let track = &collect.header.tracks[index];
                assert_eq!(ffmpeg_name(&track.codec), expected.codec, "{file}: codec");
                let packets: Vec<_> = collect
                    .packets
                    .iter()
                    .filter(|packet| packet.track == index)
                    .collect();
                assert_eq!(packets.len(), expected.packets, "{file} #{index}: packets");
                let mut md5 = Md5::default();
                for packet in &packets {
                    md5.update(&packet.data);
                }
                assert_eq!(md5_hex(md5), expected.md5, "{file} #{index}: bytes");
                let keyframes = packets.iter().filter(|packet| packet.keyframe).count();
                assert_eq!(keyframes, expected.keyframes, "{file} #{index}: key frames");
                for (number, (packet, time)) in packets.iter().zip(&expected.times).enumerate() {
                    let Some(tolerance) = tolerance(file, &expected.codec, number) else {
                        continue;
                    };
                    let ours = track.to_nanoseconds(packet.pts) / 1000;
                    assert!(
                        (ours - time).abs() <= tolerance,
                        "{file} #{index} packet {number}: {ours} µs against ffmpeg's {time}"
                    );
                }
            }
        }
    }
}

const TARGETS: [Container; 5] = [
    Container::Matroska,
    Container::WebM,
    Container::Ogg,
    Container::Opus,
    Container::Flac,
];

/// The microseconds a time may move through a container: Matroska and
/// WebM keep milliseconds.
fn precision(container: Container) -> i64 {
    match container {
        Container::Matroska | Container::WebM => 1_000,
        _ => 50,
    }
}

#[test]
fn every_fixture_survives_every_container() {
    let mut conversions = 0;
    for entry in fs::read_dir(fixture_dir()).expect("the fixtures") {
        let path = entry.expect("an entry").path();
        let file = path.file_name().unwrap().to_str().unwrap().to_string();
        if file == "expected.txt" {
            continue;
        }
        let from = container_of(&file);
        let bytes = fs::read(&path).expect("a fixture");
        let (original, _) = demux(from, &bytes, true).expect("a fixture reads");
        for to in TARGETS {
            let converted = convert(from, to, &bytes, MediaOptions::default());
            let (output, _) = match converted {
                Ok(converted) => converted,
                // No track of the fixture is something the target holds.
                Err(MediaError::Io(error)) if error.kind() == std::io::ErrorKind::Unsupported => {
                    continue;
                }
                Err(error) => panic!("{file} to {to:?}: {error}"),
            };
            conversions += 1;
            let (back, _) = demux(to, &output, true)
                .unwrap_or_else(|error| panic!("{file} to {to:?}, read back: {error}"));
            assert!(!back.header.tracks.is_empty());
            // Each track written is one of the original's, in order.
            let mut searched = 0;
            for (index, track) in back.header.tracks.iter().enumerate() {
                let source = (searched..original.header.tracks.len())
                    .find(|candidate| original.header.tracks[*candidate].codec == track.codec)
                    .unwrap_or_else(|| panic!("{file} to {to:?}: a track of {:?}", track.codec));
                searched = source + 1;
                let before = &original.header.tracks[source];
                assert_eq!(track.kind, before.kind);
                assert_eq!(
                    track.video.map(|video| (video.width, video.height)),
                    before.video.map(|video| (video.width, video.height))
                );
                assert_eq!(
                    track.audio.map(|audio| audio.channels),
                    before.audio.map(|audio| audio.channels)
                );
                let ours: Vec<_> = back
                    .packets
                    .iter()
                    .filter(|packet| packet.track == index)
                    .collect();
                let theirs: Vec<_> = original
                    .packets
                    .iter()
                    .filter(|packet| packet.track == source)
                    .collect();
                assert_eq!(ours.len(), theirs.len(), "{file} to {to:?}: packets");
                let limit = precision(to).max(precision(from));
                for (number, (after, before_packet)) in ours.iter().zip(&theirs).enumerate() {
                    assert_eq!(
                        after.data, before_packet.data,
                        "{file} to {to:?}: packet {number}"
                    );
                    assert_eq!(after.keyframe, before_packet.keyframe);
                    let after_time = track.to_nanoseconds(after.pts) / 1000;
                    let before_time = before.to_nanoseconds(before_packet.pts) / 1000;
                    // Containers differ in where they put a Vorbis
                    // stream's first packet, which decodes to nothing:
                    // before zero or at it.
                    let limit = if track.codec == Codec::Vorbis {
                        3_000
                    } else {
                        limit
                    };
                    {
                        assert!(
                            (after_time - before_time).abs() <= limit,
                            "{file} to {to:?}: packet {number} at {after_time} µs, was {before_time}"
                        );
                    }
                }
            }
            // Tags travel wherever both ends hold them.
            if let Some(title) = original.header.metadata.first(&TagKey::Title) {
                assert_eq!(
                    back.header.metadata.first(&TagKey::Title),
                    Some(title),
                    "{file} to {to:?}: the title"
                );
            }
        }
    }
    assert!(conversions >= 60, "{conversions} conversions ran");
}

fn fixture(name: &str) -> Vec<u8> {
    fs::read(fixture_dir().join(name)).expect("a fixture")
}

#[test]
fn a_recording_without_sizes_gets_its_index_and_length() {
    let live = fixture("live-vp8-opus.webm");
    let (read, _) = demux(Container::WebM, &live, false).expect("reads as a stream");
    assert_eq!(read.header.duration, None);
    let (output, notes) = convert(
        Container::WebM,
        Container::WebM,
        &live,
        MediaOptions::default(),
    )
    .expect("remuxes");
    assert!(notes.losses.is_empty(), "{:?}", notes.losses);
    let (back, _) = demux(Container::WebM, &output, true).expect("reads back");
    let duration = back.header.duration.expect("a duration");
    assert!(
        (2_000_000_000..2_020_000_000).contains(&duration),
        "{duration}"
    );
    // The Cues element, and the seek index's entry for it.
    let cues = [0x1C, 0x53, 0xBB, 0x6B];
    let places = output.windows(4).filter(|window| *window == cues).count();
    assert_eq!(places, 2);
    // The segment's size is stated.
    let segment = output
        .windows(4)
        .position(|window| window == [0x18, 0x53, 0x80, 0x67]);
    let size_at = segment.expect("a segment") + 4;
    assert_ne!(
        &output[size_at..size_at + 8],
        &[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]
    );
}

#[test]
fn tracks_are_chosen_muted_and_stripped() {
    let webm = fixture("vp8-opus.webm");
    let audio = MediaOptions {
        track: Some(TrackChoice::Audio),
        ..MediaOptions::default()
    };
    let (output, _) = convert(Container::WebM, Container::WebM, &webm, audio).unwrap();
    let (back, _) = demux(Container::WebM, &output, true).unwrap();
    assert_eq!(back.header.tracks.len(), 1);
    assert_eq!(back.header.tracks[0].kind, Kind::Audio);

    let muted = MediaOptions {
        no_audio: true,
        ..MediaOptions::default()
    };
    let (output, _) = convert(Container::WebM, Container::Matroska, &webm, muted).unwrap();
    let (back, _) = demux(Container::Matroska, &output, true).unwrap();
    assert_eq!(back.header.tracks.len(), 1);
    assert_eq!(back.header.tracks[0].kind, Kind::Video);
    assert_eq!(back.header.metadata.first(&TagKey::Title), Some("A title"));

    let stripped = MediaOptions {
        strip_metadata: true,
        ..MediaOptions::default()
    };
    for (name, container) in [
        ("h264-aac-srt.mkv", Container::Matroska),
        ("tone-vorbis.ogg", Container::Ogg),
        ("opusenc.opus", Container::Opus),
        ("cover.flac", Container::Flac),
        ("cover-flac.oga", Container::Ogg),
    ] {
        let bytes = fixture(name);
        let (before, _) = demux(container, &bytes, true).unwrap();
        assert!(!before.header.metadata.is_empty(), "{name} has tags");
        let (output, _) = convert(container, container, &bytes, stripped).unwrap();
        let (back, _) = demux(container, &output, true).unwrap();
        assert!(
            back.header.metadata.is_empty(),
            "{name}: {:?}",
            back.header.metadata.tags
        );
        for track in &back.header.tracks {
            assert!(track.tags.is_empty() && track.name.is_empty(), "{name}");
        }
        assert_eq!(back.packets.len(), before.packets.len(), "{name}");
        assert!(
            !output.windows(7).any(|window| window == b"A title"),
            "{name}"
        );
        assert!(
            !output.windows(7).any(|window| window == b"Someone"),
            "{name}"
        );
    }
}

#[test]
fn metadata_chapters_and_attachments_are_read() {
    let (read, _) = demux(Container::Matroska, &fixture("h264-aac-srt.mkv"), true).unwrap();
    let header = &read.header;
    assert_eq!(header.metadata.first(&TagKey::Title), Some("A title"));
    assert_eq!(header.metadata.first(&TagKey::Artist), Some("Someone"));
    assert_eq!(header.chapters.len(), 2);
    assert_eq!(header.chapters[1].title, "Second half");
    assert_eq!(header.chapters[1].start, 1_000_000_000);
    assert_eq!(header.attachments.len(), 1);
    assert_eq!(header.attachments[0].name, "font.ttf");
    assert_eq!(header.attachments[0].data, b"not really a font");
    assert_eq!(header.tracks[1].language, "fra");
    assert_eq!(header.tracks[1].name, "Commentary");
    assert_eq!(header.tracks[2].kind, Kind::Subtitle);
    let video = header.tracks[0].video.expect("a picture");
    assert_eq!((video.width, video.height), (160, 120));
    assert!(header.tracks[0].private.len() > 20, "an avcC");

    let (flac, _) = demux(Container::Ogg, &fixture("cover-flac.oga"), true).unwrap();
    assert_eq!(flac.header.metadata.pictures.len(), 1);
    assert_eq!(flac.header.metadata.pictures[0].mime, "image/png");
    // A picture moves between FLAC blocks, Ogg comments and Matroska
    // attachments.
    let bytes = fixture("cover.flac");
    let (ogg, _) = convert(
        Container::Flac,
        Container::Ogg,
        &bytes,
        MediaOptions::default(),
    )
    .unwrap();
    let (back, _) = demux(Container::Ogg, &ogg, true).unwrap();
    assert_eq!(back.header.metadata.pictures, flac.header.metadata.pictures);
    let (mkv, _) = convert(
        Container::Flac,
        Container::Matroska,
        &bytes,
        MediaOptions::default(),
    )
    .unwrap();
    let (back, _) = demux(Container::Matroska, &mkv, true).unwrap();
    assert_eq!(back.header.attachments.len(), 1);
    assert_eq!(back.header.attachments[0].name, "cover.png");
}

/// The samples an Opus file plays: its last page's position less its
/// pre-skip.
fn opus_length(bytes: &[u8]) -> (u64, u16) {
    let pre_skip = u16::from_le_bytes([bytes[28 + 10], bytes[28 + 11]]);
    let last = bytes
        .windows(4)
        .rposition(|window| window == b"OggS")
        .expect("a page");
    let granule = u64::from_le_bytes(bytes[last + 6..last + 14].try_into().unwrap());
    (granule - u64::from(pre_skip), pre_skip)
}

#[test]
fn opus_is_cut_to_the_sample() {
    let opus = fixture("tone.opus");
    assert_eq!(opus_length(&opus), (96_000, 312));
    let cut = MediaOptions {
        start: Some(500_000_000),
        end: Some(1_234_500_000),
        ..MediaOptions::default()
    };
    // 0.7345 s at 48 kHz.
    let (output, _) = convert(Container::Opus, Container::Opus, &opus, cut).unwrap();
    let (samples, pre_skip) = opus_length(&output);
    assert_eq!(samples, 35_256);
    // 80 ms of packets before the cut settle the decoder.
    assert!(pre_skip >= 3840, "{pre_skip}");
    // The same cut from WebM, and through Matroska and back.
    let webm = fixture("opus-only.webm");
    let (from_webm, _) = convert(Container::WebM, Container::Opus, &webm, cut).unwrap();
    assert_eq!(opus_length(&from_webm).0, 35_256);
    let (mkv, _) = convert(
        Container::Opus,
        Container::Matroska,
        &output,
        MediaOptions::default(),
    )
    .unwrap();
    let (back, _) = convert(
        Container::Matroska,
        Container::Opus,
        &mkv,
        MediaOptions::default(),
    )
    .unwrap();
    assert_eq!(opus_length(&back), (35_256, pre_skip));
    // A stream that ends inside its last packet keeps its length.
    let trimmed = fixture("trimmed-end.opus");
    let (length, _) = opus_length(&trimmed);
    assert_eq!(length, 96_504);
    for through in [
        Container::Opus,
        Container::Ogg,
        Container::Matroska,
        Container::WebM,
    ] {
        let (middle, _) =
            convert(Container::Opus, through, &trimmed, MediaOptions::default()).unwrap();
        let (back, _) =
            convert(through, Container::Opus, &middle, MediaOptions::default()).unwrap();
        assert_eq!(opus_length(&back).0, 96_504, "{through:?}");
    }
}

#[test]
fn video_is_cut_at_a_key_frame() {
    let webm = fixture("vp8-opus.webm");
    let cut = MediaOptions {
        start: Some(1_300_000_000),
        end: Some(1_800_000_000),
        ..MediaOptions::default()
    };
    let (output, _) = convert(Container::WebM, Container::WebM, &webm, cut).unwrap();
    let (back, _) = demux(Container::WebM, &output, true).unwrap();
    let video: Vec<_> = back
        .packets
        .iter()
        .filter(|packet| packet.track == 0)
        .collect();
    // The key frame at 1 s starts the output; frames to 1.8 s follow.
    assert!(video[0].keyframe);
    assert_eq!(video[0].pts, 0);
    assert_eq!(video.len(), 20);
    let audio: Vec<_> = back
        .packets
        .iter()
        .filter(|packet| packet.track == 1)
        .collect();
    let last = audio.last().unwrap();
    let end = back.header.tracks[1].to_nanoseconds(last.pts) + last.duration.unwrap() as i64
        - last.discard_end as i64;
    assert!((end - 800_000_000).abs() <= 1_000_000, "{end}");
    let duration = back.header.duration.unwrap();
    assert!(
        (795_000_000..=805_000_000).contains(&duration),
        "{duration}"
    );
    // A start past the end leaves nothing, and says so.
    let late = MediaOptions {
        start: Some(60_000_000_000),
        ..MediaOptions::default()
    };
    assert!(convert(Container::WebM, Container::WebM, &webm, late).is_err());
}

#[test]
fn a_flac_file_and_ogg_flac_hold_the_same_frames() {
    let flac = fixture("cover.flac");
    let (ogg, _) = convert(
        Container::Flac,
        Container::Ogg,
        &flac,
        MediaOptions::default(),
    )
    .unwrap();
    let (back, _) = convert(
        Container::Ogg,
        Container::Flac,
        &ogg,
        MediaOptions::default(),
    )
    .unwrap();
    let (first, _) = demux(Container::Flac, &flac, true).unwrap();
    let (second, _) = demux(Container::Flac, &back, true).unwrap();
    assert_eq!(first.packets, second.packets);
    assert_eq!(
        first.header.tracks[0].private,
        second.header.tracks[0].private
    );
    // The file decodes: the audio reader checks it against the
    // signature the stream description still carries.
    let mut cursor = Cursor::new(&back);
    let mut source = Source::seekable(&mut cursor);
    let mut samples = sublime::audio::Collect::default();
    sublime::converters::audio::read_audio(
        sublime::converters::audio::AudioFormat::Flac,
        &mut source,
        &mut samples,
    )
    .expect("the FLAC decodes and its signature holds");
    assert_eq!(samples.ints.len(), 88_200);
}

#[test]
fn damaged_files_are_refused_not_panicked_on() {
    for entry in fs::read_dir(fixture_dir()).expect("the fixtures") {
        let path = entry.expect("an entry").path();
        let file = path.file_name().unwrap().to_str().unwrap().to_string();
        if file == "expected.txt" {
            continue;
        }
        let container = container_of(&file);
        let bytes = fs::read(&path).expect("a fixture");
        // Cut short at every length up to the headers' end, then at
        // steps; then with bytes flipped through the file.
        let mut lengths: Vec<usize> = (0..bytes.len().min(600)).collect();
        lengths.extend((600..bytes.len()).step_by(997));
        for length in lengths {
            for seekable in [true, false] {
                let _ = demux_quietly(container, &bytes[..length], seekable);
            }
        }
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..300 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let mut damaged = bytes.clone();
            let at = (state % damaged.len() as u64) as usize;
            damaged[at] ^= (state >> 32) as u8 | 1;
            let second = ((state >> 20) % damaged.len() as u64) as usize;
            damaged[second] = (state >> 40) as u8;
            let _ = demux_quietly(container, &damaged, true);
            let mut output = Vec::new();
            let mut cursor = Cursor::new(&damaged);
            let mut source = Source::seekable(&mut cursor);
            let _ = remux(
                container,
                Container::Matroska,
                &mut source,
                &mut output,
                MediaOptions::default(),
            );
        }
    }
}

fn demux_quietly(container: Container, bytes: &[u8], seekable: bool) -> Result<(), MediaError> {
    let mut collect = Collect::default();
    if seekable {
        let mut cursor = Cursor::new(bytes);
        let mut source = Source::seekable(&mut cursor);
        read_media(container, &mut source, &mut collect)?;
    } else {
        let mut reader: &[u8] = bytes;
        let mut source = Source::stream(&mut reader);
        read_media(container, &mut source, &mut collect)?;
    }
    Ok(())
}
