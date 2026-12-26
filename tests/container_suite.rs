//! The containers against ffmpeg: every fixture under
//! `tests/fixtures/containers` (made by `scripts/gen-container-fixtures.sh` with
//! ffmpeg, mkvmerge, opusenc and flac) is demuxed and held to what ffmpeg
//! read from it (`expected.txt`, from `scripts/gen-container-expected.sh`):
//! the streams, each one's packet count, the MD5 of its packets' bytes,
//! its key frames and every packet's time. Then every fixture goes into
//! every container that holds one of its codecs and is read back.
#![cfg(any(feature = "media", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::{Source, TagKey};
use sublime::converters::media::{Container, read_media, remux};
use sublime::event::amend_bytes;
use sublime::io::flac::md5::Md5;
use sublime::media::stream::filter::MediaOptions;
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

/// The fixture with subtitles, which it now says are pictures (PGS): what
/// no container but Matroska holds.
fn with_pictures_for_text() -> Vec<u8> {
    let mut bytes = fixture("h264-aac-srt.mkv");
    let id = b"S_TEXT/UTF8";
    let at = bytes
        .windows(id.len())
        .position(|found| found == id)
        .expect("the subtitles' codec");
    bytes[at..at + id.len()].copy_from_slice(b"S_HDMV/PGS\0");
    bytes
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
        // What a target does not hold is dropped here, to see that what
        // it does hold survives; that such a copy is refused unasked is
        // `a_stream_the_target_cannot_hold_is_refused_unless_dropping_is_asked_for`.
        let dropping = MediaOptions {
            drop_unsupported: true,
            ..MediaOptions::default()
        };
        for to in TARGETS {
            // Subtitles are rewritten for WebM: `tests/subtitle_suite.rs`.
            let dropping = MediaOptions {
                no_subtitles: to == Container::WebM,
                ..dropping
            };
            let converted = convert(from, to, &bytes, dropping);
            let (output, _) = match converted {
                Ok(converted) => converted,
                // No track of the fixture is something the target holds.
                Err(MediaError::Io(error)) if error.kind() == std::io::ErrorKind::Unsupported => {
                    continue;
                }
                // Dropped, every track there was to write.
                Err(MediaError::Unsupported(message))
                    if message.starts_with("nothing is left to write") =>
                {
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
        no_video: true,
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
    // signature the stream description still carries. Where the build
    // has the FLAC codec, which the media family alone does not.
    #[cfg(any(feature = "audio", not(feature = "trimmed")))]
    {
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

// Crossing between the two families of container: this file's (the
// streaming half, `media::stream`) and MP4, MOV and M4A (the shared
// model), through `bridge::Pull`, `container::write_from` and
// `bridge::drain`.

use sublime::converter::{ConvertError, ConvertOptions, Input};
use sublime::event::{Context, Event, Sink};
use sublime::io::isobmff::demux::Mp4Demuxer;
use sublime::media::options::CopyOptions;
use sublime::media::{Data, Demuxer};

/// What a conversion said.
#[derive(Default)]
struct Gather {
    losses: Vec<String>,
    warnings: Vec<String>,
    refusal: Option<sublime::media::options::StreamsUnsupported>,
}

impl Sink for Gather {
    fn emit(&mut self, event: &Event) {
        match event {
            Event::LossDetected { description, .. } => self.losses.push(description.clone()),
            Event::Warning { message } => self.warnings.push(message.clone()),
            Event::StreamsUnsupported { refusal, .. } => self.refusal = Some(refusal.clone()),
            _ => {}
        }
    }
}

/// A conversion's output, its losses and its warnings.
type Crossed = (Vec<u8>, Vec<String>, Vec<String>);

/// Converts `bytes` with the one registered converter from `from` to
/// `to`, as the command line would, with `copy`'s options.
fn cross(bytes: &[u8], from: &str, to: &str, copy: CopyOptions) -> Result<Crossed, ConvertError> {
    let known = sublime::registry::all_formats();
    let from = sublime::format::find_by_id(from, &known).expect("from");
    let to = sublime::format::find_by_id(to, &known).expect("to");
    let plan = sublime::registry::plan(from, to, &Default::default(), copy.is_set())
        .unwrap_or_else(|_| panic!("no path from {} to {}", from.id, to.id));
    assert_eq!(
        plan.hops.len(),
        1,
        "{} to {}: one stream copy",
        from.id,
        to.id
    );
    assert!(plan.hops[0].converter.copies_streams());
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
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    Ok((output, sink.losses, sink.warnings))
}

/// The format id a fixture's name stands for.
fn id_of(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("") {
        "mkv" | "mka" => "mkv",
        "webm" => "webm",
        "ogg" | "oga" | "ogv" => "ogg",
        "opus" => "opus",
        "flac" => "flac",
        "ts" | "m2ts" => "ts",
        "mov" => "mov",
        "m4a" => "m4a",
        "3gp" => "3gp",
        "mp4" => "mp4",
        other => panic!("no format for .{other}"),
    }
}

/// One packet as the comparisons take it: when it is presented, in
/// microseconds from the file's start, whether it is a key frame, and
/// its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    micros: i64,
    keyframe: bool,
    data: Vec<u8>,
}

/// One track, by the short name both models give its codec.
#[derive(Debug)]
struct Lane {
    codec: String,
    video: bool,
    packets: Vec<Shown>,
}

/// The tracks of a file of this half, as the stream demuxers read it.
fn lanes_of_stream(container: Container, bytes: &[u8]) -> Vec<Lane> {
    let (collect, _) = demux(container, bytes, true).expect("the file reads");
    collect
        .header
        .tracks
        .iter()
        .enumerate()
        .map(|(index, track)| Lane {
            codec: sublime::media::stream::bridge::shared_codec(&track.codec)
                .name()
                .to_string(),
            video: track.kind == Kind::Video,
            packets: collect
                .packets
                .iter()
                .filter(|packet| packet.track == index)
                .map(|packet| Shown {
                    micros: track.to_nanoseconds(packet.pts).div_euclid(1000),
                    keyframe: packet.keyframe,
                    data: packet.data.clone(),
                })
                .collect(),
        })
        .collect()
}

/// The tracks of an MP4, MOV or M4A file, as its own demuxer reads it:
/// each packet's presentation time is its `pts` through the track's
/// edit list (a gap before it, the media skipped at its start).
fn lanes_of_mp4(bytes: &[u8]) -> Vec<Lane> {
    let mut source: &[u8] = bytes;
    let mut demuxer = Mp4Demuxer::open(&mut source).expect("the MP4 reads");
    let media = demuxer.media().clone();
    let mut lanes: Vec<Lane> = media
        .tracks
        .iter()
        .map(|track| Lane {
            codec: track.codec.name().to_string(),
            video: track.kind == sublime::media::TrackKind::Video,
            packets: Vec::new(),
        })
        .collect();
    let mut last = vec![i64::MIN; media.tracks.len()];
    while let Some(packet) = demuxer.next_packet().expect("a packet") {
        let Data::Range { offset, length } = packet.data else {
            panic!("a file's packets are ranges");
        };
        let mut data = vec![0u8; length as usize];
        sublime::media::Source::read_at(&mut source, offset, &mut data).expect("its bytes");
        let track = &media.tracks[packet.track];
        assert!(
            packet.dts >= last[packet.track],
            "decode times never go back"
        );
        last[packet.track] = packet.dts;
        let mut gap = 0i128;
        let mut skipped = 0i64;
        for edit in &track.edits {
            match edit.media_time {
                None => gap += i128::from(edit.duration),
                Some(media_time) => {
                    skipped = media_time;
                    break;
                }
            }
        }
        let shown = i128::from(packet.pts - skipped) * 1_000_000 / i128::from(track.timescale)
            + gap * 1_000_000 / i128::from(media.timescale.max(1));
        lanes[packet.track].packets.push(Shown {
            micros: shown as i64,
            keyframe: packet.keyframe,
            data,
        });
    }
    lanes
}

/// Holds `after` to `before`: for each of `after`'s tracks, the next of
/// `before`'s with its codec has the same packets (bytes and key
/// frames), each presented within `limit` microseconds of where it was,
/// counted from the earliest track's start in each file.
fn same_streams(what: &str, before: &[Lane], after: &[Lane], limit: i64) {
    assert!(!after.is_empty(), "{what}: no track");
    let start = |lanes: &[Lane], kept: &[usize]| {
        kept.iter()
            .filter_map(|index| lanes[*index].packets.first())
            .map(|packet| packet.micros)
            .min()
            .unwrap_or(0)
    };
    let mut pairs = Vec::new();
    let mut searched = 0;
    for (index, lane) in after.iter().enumerate() {
        let source = (searched..before.len())
            .find(|candidate| before[*candidate].codec == lane.codec)
            .unwrap_or_else(|| panic!("{what}: a {} track from nowhere", lane.codec));
        searched = source + 1;
        pairs.push((source, index));
    }
    let before_kept: Vec<usize> = pairs.iter().map(|pair| pair.0).collect();
    let after_kept: Vec<usize> = pairs.iter().map(|pair| pair.1).collect();
    let before_start = start(before, &before_kept);
    let after_start = start(after, &after_kept);
    for (source, index) in pairs {
        let (was, is) = (&before[source], &after[index]);
        assert_eq!(
            was.packets.len(),
            is.packets.len(),
            "{what}: {} packets",
            is.codec
        );
        for (number, (old, new)) in was.packets.iter().zip(&is.packets).enumerate() {
            assert!(
                old.data == new.data,
                "{what}: {} packet {number} bytes",
                is.codec
            );
            assert_eq!(
                old.keyframe, new.keyframe,
                "{what}: {} packet {number}",
                is.codec
            );
            let moved = (new.micros - after_start) - (old.micros - before_start);
            assert!(
                moved.abs() <= limit,
                "{what}: {} packet {number} at {} µs, was {}",
                is.codec,
                new.micros - after_start,
                old.micros - before_start
            );
        }
    }
}

/// The codecs of this half's fixtures that an MP4 file holds.
fn mp4_holds(codec: &str) -> bool {
    matches!(
        codec,
        "h264" | "hevc" | "vp8" | "vp9" | "av1" | "aac" | "opus" | "flac" | "mp3" | "ac3" | "eac3"
    )
}

/// A millisecond of Matroska's rounding, and the half a millisecond its
/// times may already be off by.
const MILLISECOND: i64 = 1_600;

#[test]
fn every_fixture_mp4_holds_crosses_into_mp4_and_back() {
    let mut files: Vec<PathBuf> = fs::read_dir(fixture_dir())
        .expect("the fixtures")
        .map(|entry| entry.expect("an entry").path())
        .collect();
    let transport = fixture_dir().join("../ts");
    files.extend(
        fs::read_dir(transport)
            .expect("the transport streams")
            .map(|entry| entry.expect("an entry").path()),
    );
    let mut crossed = 0;
    for path in files {
        let file = path.file_name().unwrap().to_str().unwrap().to_string();
        let known = [
            "mkv", "mka", "webm", "ogg", "oga", "ogv", "opus", "flac", "ts", "m2ts",
        ];
        if !path.is_file() || !known.contains(&file.rsplit('.').next().unwrap_or("")) {
            continue;
        }
        let bytes = fs::read(&path).expect("a fixture");
        let container = container_of(&file);
        let original = lanes_of_stream(container, &bytes);
        let wanted = original
            .iter()
            .filter(|lane| mp4_holds(&lane.codec))
            .count();
        // Subtitles are rewritten, not copied: `tests/subtitle_suite.rs`.
        let dropping = CopyOptions {
            drop_unsupported: true,
            no_subtitles: true,
            ..CopyOptions::default()
        };
        let converted = cross(&bytes, id_of(&file), "mp4", dropping);
        if wanted == 0 {
            assert!(
                converted.is_err(),
                "{file}: nothing MP4 holds, yet it converted"
            );
            continue;
        }
        let (mp4, losses, _) = converted.unwrap_or_else(|error| panic!("{file} to mp4: {error}"));
        crossed += 1;
        let in_mp4 = lanes_of_mp4(&mp4);
        assert_eq!(in_mp4.len(), wanted, "{file}: tracks in the MP4");
        // A track left out is said to be.
        if wanted < original.len() {
            assert!(!losses.is_empty(), "{file}: a track was dropped silently");
        }
        // Within a track MPEG-TS and Ogg times cross exactly; where a
        // track starts against the others is an edit counted in the
        // movie's milliseconds. Matroska's times are rounded to the
        // millisecond already, and sound is put back on its own sample
        // grid within that.
        let rounded = matches!(container, Container::Matroska | Container::WebM);
        let limit = if rounded {
            2 * MILLISECOND
        } else {
            MILLISECOND
        };
        same_streams(&format!("{file} to mp4"), &original, &in_mp4, limit);
        for lane in in_mp4.iter().filter(|lane| lane.video) {
            assert!(
                lane.packets[0].keyframe,
                "{file}: the MP4's video starts on a key frame"
            );
        }

        // And back into Matroska: the packets the fixture had.
        let (mkv, _, _) = cross(&mp4, "mp4", "mkv", CopyOptions::default())
            .unwrap_or_else(|error| panic!("{file} to mp4 to mkv: {error}"));
        let back = lanes_of_stream(Container::Matroska, &mkv);
        assert_eq!(back.len(), wanted, "{file}: tracks back in Matroska");
        same_streams(
            &format!("{file} to mp4 to mkv"),
            &original,
            &back,
            limit + MILLISECOND,
        );

        // The configuration each codec needs came through both ways.
        let (first, _) = demux(container, &bytes, true).expect("reads");
        let (last, _) = demux(Container::Matroska, &mkv, true).expect("reads");
        for track in &last.header.tracks {
            let source = first
                .header
                .tracks
                .iter()
                .find(|candidate| candidate.codec == track.codec)
                .expect("the track's source");
            match track.codec {
                Codec::H264 | Codec::Hevc | Codec::Aac | Codec::Flac => {
                    assert!(
                        track.private == source.private,
                        "{file}: {:?} configuration",
                        track.codec
                    );
                }
                Codec::Opus => {
                    // The identification header's fields: channels,
                    // pre-skip, input rate, gain, mapping family.
                    assert_eq!(
                        track.private.get(9..19),
                        source.private.get(9..19),
                        "{file}: OpusHead"
                    );
                    assert_eq!(track.codec_delay, source.codec_delay, "{file}: Opus delay");
                }
                _ => {}
            }
            assert_eq!(
                track
                    .audio
                    .map(|audio| (audio.channels, audio.sample_rate as u32)),
                source
                    .audio
                    .map(|audio| (audio.channels, audio.sample_rate as u32)),
                "{file}: the sound's shape"
            );
            assert_eq!(
                track.video.map(|video| (video.width, video.height)),
                source.video.map(|video| (video.width, video.height)),
                "{file}: the picture's size"
            );
        }
    }
    assert!(crossed >= 24, "{crossed} fixtures crossed");
}

fn mp4_fixture(name: &str) -> Vec<u8> {
    fs::read(fixture_dir().join("../mp4").join(name)).expect("an MP4 fixture")
}

#[test]
fn mp4_fixtures_cross_into_matroska_webm_ogg_and_back() {
    // Each fixture, the targets it goes into, and how many of its
    // tracks each target holds.
    let cases: [(&str, &[(&str, usize)]); 14] = [
        ("h264-aac.mp4", &[("mkv", 2)]),
        ("h264-aac-faststart.mp4", &[("mkv", 2)]),
        ("h264-aac-fragmented.mp4", &[("mkv", 2)]),
        ("h264-aac.mov", &[("mkv", 2)]),
        ("hevc-aac.mp4", &[("mkv", 2)]),
        (
            "vp9-opus.mp4",
            &[("mkv", 2), ("webm", 2), ("opus", 1), ("ogg", 1)],
        ),
        ("av1-opus.mp4", &[("mkv", 2), ("webm", 2), ("opus", 1)]),
        ("flac.mp4", &[("mkv", 1), ("flac", 1), ("ogg", 1)]),
        ("h264-mp3.mp4", &[("mkv", 2)]),
        ("h264-ac3.mp4", &[("mkv", 2)]),
        ("aac-tags-cover.m4a", &[("mkv", 1)]),
        ("alac.m4a", &[("mkv", 1)]),
        ("audio-late.mp4", &[("mkv", 2)]),
        ("phone.3gp", &[("mkv", 2)]),
    ];
    for (name, targets) in cases {
        let bytes = mp4_fixture(name);
        let original = lanes_of_mp4(&bytes);
        for (to, tracks) in targets {
            let what = format!("{name} to {to}");
            let (output, _, _) = cross(&bytes, id_of(name), to, CopyOptions::default())
                .unwrap_or_else(|error| panic!("{what}: {error}"));
            let container = container_of(&format!("x.{to}"));
            let written = lanes_of_stream(container, &output);
            assert_eq!(written.len(), *tracks, "{what}: tracks");
            // An Ogg or FLAC file counts samples: exact. Matroska
            // rounds to the millisecond.
            let limit = match *to {
                "mkv" | "webm" => MILLISECOND,
                _ => 30,
            };
            same_streams(&what, &original, &written, limit);
            // And back: the MP4 written from it holds what the first
            // one did.
            let (again, _, _) = cross(&output, to, "mp4", CopyOptions::default())
                .unwrap_or_else(|error| panic!("{what}, and back to mp4: {error}"));
            let returned = lanes_of_mp4(&again);
            assert_eq!(returned.len(), *tracks, "{what} and back: tracks");
            same_streams(
                &format!("{what} and back"),
                &original,
                &returned,
                limit + MILLISECOND,
            );
        }
    }
    // Tags cross with the streams.
    let tagged_source = mp4_fixture("aac-tags-cover.m4a");
    let (mkv, _, _) =
        cross(&tagged_source, "m4a", "mkv", CopyOptions::default()).expect("m4a to mkv");
    let (tagged, _) = demux(Container::Matroska, &mkv, true).expect("reads");
    let source = {
        let mut source: &[u8] = &tagged_source;
        Mp4Demuxer::open(&mut source)
            .expect("reads")
            .media()
            .clone()
    };
    let title = source
        .metadata
        .first(&TagKey::Title)
        .expect("the fixture has a title");
    assert_eq!(tagged.header.metadata.first(&TagKey::Title), Some(title));
}

#[test]
fn what_does_not_cross_is_said() {
    // Subtitles that are pictures, a turned picture: neither has a place
    // on the other side.
    let plain = CopyOptions::default;
    let dropping = || CopyOptions {
        drop_unsupported: true,
        ..CopyOptions::default()
    };
    let (_, losses, _) =
        cross(&mp4_fixture("rotated-270.mp4"), "mp4", "mkv", plain()).expect("mp4 to mkv");
    assert!(
        losses.iter().any(|loss| loss.contains("rotation")),
        "{losses:?}"
    );
    let (_, losses, _) =
        cross(&with_pictures_for_text(), "mkv", "mp4", dropping()).expect("mkv to mp4");
    assert!(
        losses.iter().any(|loss| loss.contains("subtitle")),
        "{losses:?}"
    );
    // Vorbis is not something MP4 holds: asked to, the copy drops the
    // track and says so, and the video goes over.
    let (mp4, losses, _) =
        cross(&fixture("vp9-vorbis.webm"), "webm", "mp4", dropping()).expect("webm to mp4");
    assert!(
        losses.iter().any(|loss| loss.contains("vorbis")),
        "{losses:?}"
    );
    assert_eq!(lanes_of_mp4(&mp4).len(), 1);
    // M4A is sound alone.
    let (m4a, losses, _) =
        cross(&fixture("h264-aac-srt.mkv"), "mkv", "m4a", plain()).expect("mkv to m4a");
    let lanes = lanes_of_mp4(&m4a);
    assert_eq!(lanes.len(), 1);
    assert_eq!(lanes[0].codec, "aac");
    assert!(
        losses.iter().any(|loss| loss.contains("video")),
        "{losses:?}"
    );
}

#[test]
fn the_shared_options_mean_the_same_across_the_families() {
    let mkv = fixture("h264-aac-srt.mkv");
    // The file has a subtitle track, which MP4 holds rewritten: left
    // out, here, so the other options can be seen.
    let muted = CopyOptions {
        no_audio: true,
        no_subtitles: true,
        ..CopyOptions::default()
    };
    let (mp4, _, _) = cross(&mkv, "mkv", "mp4", muted).expect("muted");
    let lanes = lanes_of_mp4(&mp4);
    assert_eq!(lanes.len(), 1);
    assert!(lanes[0].video);
    let sound = CopyOptions {
        no_video: true,
        no_subtitles: true,
        ..CopyOptions::default()
    };
    let (mp4, _, _) = cross(&mkv, "mkv", "mp4", sound).expect("sound alone");
    let lanes = lanes_of_mp4(&mp4);
    assert_eq!(lanes.len(), 1);
    assert_eq!(lanes[0].codec, "aac");
    let turned = CopyOptions {
        rotate: Some(90),
        strip_metadata: true,
        no_subtitles: true,
        ..CopyOptions::default()
    };
    let (mp4, _, _) = cross(&mkv, "mkv", "mp4", turned).expect("turned");
    let media = {
        let mut source: &[u8] = &mp4;
        Mp4Demuxer::open(&mut source)
            .expect("reads")
            .media()
            .clone()
    };
    assert_eq!(media.tracks[0].video.map(|video| video.rotation), Some(90));
    assert!(media.metadata.is_empty(), "the tags were removed");
    // Matroska's default flag is not whether a track plays: every
    // track written is enabled.
    assert!(media.tracks.iter().all(|track| track.enabled));
    // A cut into MP4 from another family is refused, and says how.
    let cut = CopyOptions {
        start: Some(500_000),
        ..CopyOptions::default()
    };
    let refused = cross(&mkv, "mkv", "mp4", cut).expect_err("a cut is refused");
    assert!(refused.to_string().contains("cut"), "{refused}");
    // In pieces, for streaming: read back, the same packets.
    let pieces = CopyOptions {
        layout: Some(sublime::media::options::Layout::Fragmented),
        no_subtitles: true,
        ..CopyOptions::default()
    };
    let (fragmented, _, _) = cross(&mkv, "mkv", "mp4", pieces).expect("fragmented");
    let original = lanes_of_stream(Container::Matroska, &mkv);
    same_streams(
        "fragmented",
        &original,
        &lanes_of_mp4(&fragmented),
        2 * MILLISECOND,
    );

    // Out of MP4, the filter of this half carries the options out.
    let two = mp4_fixture("two-audio.mp4");
    let second = CopyOptions {
        audio_track: Some(2),
        ..CopyOptions::default()
    };
    let (output, _, _) = cross(&two, "mp4", "mkv", second).expect("the second audio track");
    let before = lanes_of_mp4(&two);
    let after = lanes_of_stream(Container::Matroska, &output);
    assert_eq!(after.len(), before.len() - 1);
    let audio: Vec<&Lane> = before.iter().filter(|lane| !lane.video).collect();
    let kept: Vec<&Lane> = after.iter().filter(|lane| !lane.video).collect();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].packets[0].data == audio[1].packets[0].data);
    let third = CopyOptions {
        audio_track: Some(3),
        ..CopyOptions::default()
    };
    assert!(
        cross(&two, "mp4", "mkv", third).is_err(),
        "there is no third audio track"
    );
    let source = mp4_fixture("h264-aac.mp4");
    let cut = CopyOptions {
        start: Some(600_000),
        no_audio: true,
        ..CopyOptions::default()
    };
    let (output, _, _) = cross(&source, "mp4", "mkv", cut).expect("a cut out of mp4");
    let after = lanes_of_stream(Container::Matroska, &output);
    let before = lanes_of_mp4(&source);
    assert_eq!(after.len(), 1);
    assert!(
        after[0].packets[0].keyframe,
        "the cut starts on a key frame"
    );
    assert!(after[0].packets.len() < before[0].packets.len());
    assert!(
        after[0].packets[0].micros.abs() <= MILLISECOND,
        "the cut starts at zero"
    );
}

#[test]
fn two_stream_copies_are_never_planned_in_a_row() {
    let known = sublime::registry::all_formats();
    let plans = |from: &str, to: &str| {
        let from = sublime::format::find_by_id(from, &known).expect("from");
        let to = sublime::format::find_by_id(to, &known).expect("to");
        sublime::registry::plan(from, to, &Default::default(), false).is_ok()
    };
    // Each would need two copies (through mkv or mp4), and the second
    // could carry only what all three containers hold.
    assert!(!plans("ts", "webm"));
    assert!(!plans("3gp", "webm"));
    // With the audio family, their sound is decoded and written as
    // FLAC, which Ogg holds: no copy follows another.
    let decodes = cfg!(any(feature = "audio", not(feature = "trimmed")));
    assert_eq!(plans("3gp", "ogg"), decodes);
    assert_eq!(plans("ts", "ogg"), decodes);
    for (from, to) in [
        ("mkv", "mp4"),
        ("webm", "mp4"),
        ("ts", "mp4"),
        ("ogg", "m4a"),
        ("opus", "m4a"),
        ("flac", "mp4"),
        ("mkv", "mov"),
        ("mp4", "mkv"),
        ("mp4", "webm"),
        ("m4a", "opus"),
        ("mov", "mkv"),
        ("3gp", "mkv"),
        ("mp4", "flac"),
    ] {
        assert!(plans(from, to), "{from} to {to}");
    }
}

#[test]
fn a_pulled_file_comes_in_decode_order_with_lengths() {
    use sublime::converters::media::pull;
    let transport = fixture_dir().join("../ts");
    let files = [
        fixture_dir().join("h264-aac-srt.mkv"),
        fixture_dir().join("hevc-flac.mkv"),
        fixture_dir().join("vp8-opus.webm"),
        fixture_dir().join("tone.opus"),
        fixture_dir().join("cover.flac"),
        transport.join("h264-bframes-mp3.ts"),
        transport.join("hevc-ac3.ts"),
    ];
    for path in files {
        let file = path.file_name().unwrap().to_str().unwrap().to_string();
        let bytes = fs::read(&path).expect("a fixture");
        // From a pipe as from a file: nothing is sought.
        for seekable in [true, false] {
            let mut cursor = Cursor::new(&bytes);
            let mut reader: &[u8] = &bytes;
            let mut source = if seekable {
                Source::seekable(&mut cursor)
            } else {
                Source::stream(&mut reader)
            };
            let mut pulled = pull(container_of(&file), &mut source).expect("opens");
            let media = pulled.media().clone();
            let mut last: Vec<Option<i64>> = vec![None; media.tracks.len()];
            let mut before: Option<(i64, u32)> = None;
            let mut reordered = false;
            let mut count = 0;
            while let Some(packet) = pulled.next_packet().expect("a packet") {
                count += 1;
                let track = &media.tracks[packet.track];
                assert!(matches!(packet.data, Data::Bytes(_)));
                if let Some(earlier) = last[packet.track] {
                    assert!(packet.dts >= earlier, "{file}: decode times never go back");
                }
                last[packet.track] = Some(packet.dts);
                assert!(
                    packet.dts <= packet.pts,
                    "{file}: decoded before it is shown"
                );
                reordered |= packet.dts != packet.pts;
                // Sound lasts what it decodes to; a picture, the gap
                // to the next.
                let is_sound = track.kind == sublime::media::TrackKind::Audio;
                assert!(packet.duration > 0 || !is_sound, "{file}: a length");
                if let Some((time, scale)) = before {
                    let order = sublime::media::earlier(time, scale, packet.dts, track.timescale);
                    assert!(
                        order.is_le(),
                        "{file}: packets come by decode time across tracks"
                    );
                }
                before = Some((packet.dts, track.timescale));
            }
            assert!(count > 20, "{file}");
            // The files with B-frames show them: an edit skips the
            // offset so the first picture is shown at zero.
            let has_b_frames = [
                "h264-aac-srt.mkv",
                "hevc-flac.mkv",
                "h264-bframes-mp3.ts",
                "hevc-ac3.ts",
            ];
            if has_b_frames.contains(&file.as_str()) {
                assert!(
                    reordered,
                    "{file}: reordered frames get decode times of their own"
                );
                let skipped = media.tracks[0]
                    .edits
                    .first()
                    .and_then(|edit| edit.media_time);
                assert!(
                    skipped.is_some_and(|ticks| ticks > 0),
                    "{file}: {skipped:?}"
                );
            }
        }
    }
}

#[test]
fn hostile_and_damaged_files_cross_without_panicking() {
    let hostile = fixture_dir().join("../hostile");
    for entry in fs::read_dir(hostile).expect("the hostile fixtures") {
        let path = entry.expect("an entry").path();
        let file = path.file_name().unwrap().to_str().unwrap().to_string();
        if !path.is_file() {
            continue;
        }
        let bytes = fs::read(&path).expect("a fixture");
        if file.starts_with("container-") {
            for to in ["mp4", "m4a"] {
                let _ = cross(&bytes, id_of(&file), to, CopyOptions::default());
            }
        } else if file.starts_with("media-") {
            for to in ["mkv", "webm", "opus"] {
                let _ = cross(&bytes, "mp4", to, CopyOptions::default());
            }
        }
    }
    // Bytes flipped through whole files, and files cut short, in both
    // directions.
    let transport = fixture_dir().join("../ts/h264-bframes-mp3.ts");
    let sources = [
        (fixture("h264-aac-srt.mkv"), "mkv", "mp4"),
        (fixture("vp8-opus.webm"), "webm", "mp4"),
        (fixture("tone.opus"), "opus", "m4a"),
        (fs::read(transport).expect("a fixture"), "ts", "mp4"),
        (mp4_fixture("h264-aac.mp4"), "mp4", "mkv"),
        (mp4_fixture("vp9-opus.mp4"), "mp4", "webm"),
    ];
    for (bytes, from, to) in sources {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..200 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let mut damaged = bytes.clone();
            let at = (state % damaged.len() as u64) as usize;
            damaged[at] ^= (state >> 32) as u8 | 1;
            let second = ((state >> 20) % damaged.len() as u64) as usize;
            damaged[second] = (state >> 40) as u8;
            let _ = cross(&damaged, from, to, CopyOptions::default());
        }
        for length in (0..bytes.len()).step_by(bytes.len() / 60 + 1) {
            let _ = cross(&bytes[..length], from, to, CopyOptions::default());
        }
    }
}

/// What a copy left out, removed or cut is said in the same words
/// whatever the two containers: a page (or a script) that reads the
/// losses of an MP4 copy reads the same of a WebM one.
#[test]
fn every_family_says_what_a_copy_left_out_in_the_same_words() {
    let webm = fixture("vp8-opus.webm");
    let mp4 = mp4_fixture("h264-aac.mp4");
    let ogv = fixture("theora-vorbis.ogv");
    let muted = || CopyOptions {
        no_audio: true,
        ..CopyOptions::default()
    };
    let silent = || CopyOptions {
        no_video: true,
        ..CopyOptions::default()
    };
    let has = |said: &[String], wanted: &str| said.iter().any(|line| line == wanted);
    // Every family at one end or both: MP4's own pairs, Matroska's own,
    // and the two crossings.
    for (bytes, from, to, video, audio) in [
        (&mp4, "mp4", "mp4", "h264", "aac"),
        (&mp4, "mp4", "mov", "h264", "aac"),
        (&mp4, "mp4", "mkv", "h264", "aac"),
        (&webm, "webm", "webm", "vp8", "opus"),
        (&webm, "webm", "mkv", "vp8", "opus"),
        (&webm, "webm", "mp4", "vp8", "opus"),
        (&ogv, "ogg", "mkv", "mkv:V_THEORA", "vorbis"),
    ] {
        let what = format!("{from} to {to}");
        let (_, losses, _) = cross(bytes, from, to, muted()).expect(&what);
        let wanted = format!("the audio track ({audio}) was left out");
        assert!(has(&losses, &wanted), "{what}, muted: {losses:?}");
        let (_, losses, _) = cross(bytes, from, to, silent()).expect(&what);
        let wanted = format!("the video track ({video}) was left out");
        assert!(has(&losses, &wanted), "{what}, no video: {losses:?}");
    }
    // A plain copy of the same files loses none of that.
    for (bytes, from, to) in [(&webm, "webm", "webm"), (&mp4, "mp4", "mkv")] {
        let (_, losses, _) = cross(bytes, from, to, CopyOptions::default()).expect("plain");
        assert!(
            !losses.iter().any(|loss| loss.contains("left out")),
            "{from} to {to}: {losses:?}"
        );
    }
    // One audio track of two.
    let two = mp4_fixture("two-audio.mp4");
    let second = || CopyOptions {
        audio_track: Some(2),
        ..CopyOptions::default()
    };
    for to in ["mp4", "mkv"] {
        let (_, losses, _) = cross(&two, "mp4", to, second()).expect("the second track");
        let said = losses
            .iter()
            .any(|loss| loss.starts_with("audio track 1 (") && loss.ends_with(") was left out"));
        assert!(said, "mp4 to {to}: {losses:?}");
    }
    // Tags removed.
    let stripped = || CopyOptions {
        strip_metadata: true,
        ..CopyOptions::default()
    };
    let tagged = mp4_fixture("gps.mp4");
    for (bytes, from, to) in [
        (&tagged, "mp4", "mp4"),
        (&tagged, "mp4", "mkv"),
        (&webm, "webm", "webm"),
        (&webm, "webm", "mkv"),
        (&webm, "webm", "mp4"),
        (&fixture("opusenc.opus"), "opus", "ogg"),
        (&fixture("cover.flac"), "flac", "flac"),
    ] {
        let (_, losses, _) = cross(bytes, from, to, stripped()).expect("stripped");
        assert!(
            has(&losses, "tags and other metadata were removed"),
            "{from} to {to}: {losses:?}"
        );
    }
    // A cut, and the key frame it moved back to: vp8-opus.webm has key
    // frames a second apart, h264-aac.mp4 at 0 and 0.5 s.
    for (bytes, from, to, start, end, key) in [
        (&webm, "webm", "webm", 1_300_000, 1_800_000, "1.000"),
        (&webm, "webm", "mkv", 1_300_000, 1_800_000, "1.000"),
        (&mp4, "mp4", "mp4", 700_000, 900_000, "0.500"),
        (&mp4, "mp4", "mkv", 700_000, 900_000, "0.500"),
    ] {
        let what = format!("{from} to {to}");
        let cut = CopyOptions {
            start: Some(start),
            end: Some(end),
            ..CopyOptions::default()
        };
        let (_, losses, warnings) = cross(bytes, from, to, cut).expect(&what);
        let seconds = |micros: u64| format!("{:.3}", micros as f64 / 1e6);
        let stretch = format!("cut to the stretch from {key} s to {} s", seconds(end));
        assert!(has(&losses, &stretch), "{what}: {losses:?}");
        let moved = format!(
            "the cut starts at {key} s, the key frame before {} s: nothing is re-encoded, so it cannot start between key frames",
            seconds(start)
        );
        assert!(has(&warnings, &moved), "{what}: {warnings:?}");
    }
    // Sound alone is cut where it was asked: a loss, and no warning.
    let opus = fixture("tone.opus");
    let cut = CopyOptions {
        start: Some(250_000),
        ..CopyOptions::default()
    };
    let (_, losses, warnings) = cross(&opus, "opus", "opus", cut).expect("an Opus cut");
    assert!(
        has(&losses, "cut to the stretch from 0.250 s to the end"),
        "{losses:?}"
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    // An end alone.
    let cut = CopyOptions {
        end: Some(1_500_000),
        ..CopyOptions::default()
    };
    let (_, losses, warnings) = cross(&webm, "webm", "webm", cut).expect("an end");
    assert!(
        has(&losses, "cut to the stretch from 0.000 s to 1.500 s"),
        "{losses:?}"
    );
    assert!(warnings.is_empty(), "{warnings:?}");
}

/// The tags of the MP4 a conversion wrote.
fn mp4_tags(bytes: &[u8]) -> Vec<(String, String)> {
    let mut source: &[u8] = bytes;
    let media = Mp4Demuxer::open(&mut source)
        .expect("reads")
        .media()
        .clone();
    media
        .metadata
        .tags
        .iter()
        .map(|tag| (tag.key.name().to_string(), tag.value.clone()))
        .collect()
}

/// `from-mp4.mkv` is what `ffmpeg -i clip.mp4 -c copy clip.mkv` writes:
/// the old MP4's brands and ffmpeg's own name as tags of the file, and
/// the MP4 tracks' handler names as tags of the tracks. They describe a
/// file that is gone, so they stay behind when the container changes
/// family, and the tags a person set go over.
#[test]
fn tags_that_describe_the_old_file_do_not_cross_families() {
    let mkv = fixture("from-mp4.mkv");
    let (before, _) = demux(Container::Matroska, &mkv, true).unwrap();
    let names = |tags: &[sublime::audio::Tag]| -> Vec<String> {
        tags.iter().map(|tag| tag.key.name().to_string()).collect()
    };
    let read = names(&before.header.metadata.tags);
    for expected in [
        "TITLE",
        "COMMENT",
        "MAJOR_BRAND",
        "MINOR_VERSION",
        "COMPATIBLE_BRANDS",
        "ENCODER",
    ] {
        assert!(read.contains(&expected.to_string()), "{expected}: {read:?}");
    }
    assert_eq!(
        names(&before.header.tracks[0].tags),
        ["HANDLER_NAME", "ENCODER"]
    );
    assert_eq!(names(&before.header.tracks[1].tags), ["HANDLER_NAME"]);

    for to in ["mp4", "mov", "m4a"] {
        let (output, losses, _) = cross(&mkv, "mkv", to, CopyOptions::default()).expect(to);
        let tags = mp4_tags(&output);
        let mut kept: Vec<&str> = tags.iter().map(|(name, _)| name.as_str()).collect();
        kept.sort_unstable();
        assert_eq!(kept, ["COMMENT", "TITLE"], "mkv to {to}: {tags:?}");
        assert!(tags.contains(&("TITLE".to_string(), "A title".to_string())));
        assert!(tags.contains(&("COMMENT".to_string(), "Kept".to_string())));
        // The video track's ENCODER (the codec's: still true of the
        // stream) has no place in an MP4 track and is said to be lost;
        // the handler names are not a loss.
        let of_tracks: Vec<&String> = losses
            .iter()
            .filter(|loss| loss.contains("tags of single tracks"))
            .collect();
        assert_eq!(
            of_tracks,
            ["tags of single tracks are left out: ENCODER"],
            "mkv to {to}: {losses:?}"
        );
    }

    // Within the family everything stays, as ffmpeg leaves it.
    let (output, _, _) = cross(&mkv, "mkv", "mkv", CopyOptions::default()).expect("mkv to mkv");
    let (after, _) = demux(Container::Matroska, &output, true).unwrap();
    assert_eq!(names(&after.header.metadata.tags), read);
    assert_eq!(
        names(&after.header.tracks[0].tags),
        ["HANDLER_NAME", "ENCODER"]
    );

    // Out of MP4, the name of the program that wrote the MP4 (`©too`)
    // stays behind as well.
    let (mp4, _, _) = cross(&mkv, "mkv", "mp4", CopyOptions::default()).expect("mkv to mp4");
    let mut options = sublime::io::isobmff::mux::WriterOptions {
        brand: sublime::io::isobmff::mux::Brand::Mp4,
        layout: sublime::io::isobmff::mux::Layout::End,
        metadata: Default::default(),
    };
    options
        .metadata
        .add(TagKey::from_name("ENCODER"), "Lavf62.12.103");
    options.metadata.add(TagKey::Title, "A title");
    let written = {
        let mut source: &[u8] = &mp4;
        let mut demuxer = Mp4Demuxer::open(&mut source).expect("reads");
        let mut tracks = demuxer.media().tracks.clone();
        for track in &mut tracks {
            track.native = None;
        }
        let mut writer = sublime::io::isobmff::mux::Mp4Writer::new(tracks, options).unwrap();
        let mut out = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            let Data::Range { offset, length } = packet.data else {
                panic!("ranges");
            };
            let mut data = vec![0u8; length as usize];
            sublime::media::Source::read_at(&mut source, offset, &mut data).unwrap();
            let time = sublime::io::isobmff::mux::PacketTime {
                dts: packet.dts,
                pts: packet.pts,
                duration: Some(packet.duration),
                keyframe: packet.keyframe,
            };
            writer.write(packet.track, time, &data, &mut out).unwrap();
        }
        let finished = writer.finish(&mut out).unwrap();
        for patch in finished.patches {
            let start = patch.offset as usize;
            out[start..start + patch.bytes.len()].copy_from_slice(&patch.bytes);
        }
        out
    };
    let tagged = mp4_tags(&written);
    assert!(
        tagged.iter().any(|(name, _)| name == "ENCODER"),
        "{tagged:?}"
    );
    let (output, _, _) = cross(&written, "mp4", "mkv", CopyOptions::default()).expect("to mkv");
    let (after, _) = demux(Container::Matroska, &output, true).unwrap();
    assert_eq!(names(&after.header.metadata.tags), ["TITLE"], "mp4 to mkv");
    // Into its own family it stays.
    let (output, _, _) = cross(&written, "mp4", "mp4", CopyOptions::default()).expect("to mp4");
    assert!(
        mp4_tags(&output).iter().any(|(name, _)| name == "ENCODER"),
        "mp4 to mp4 keeps the tags as they are"
    );

    // Matroska into Ogg: the handler name is not written into the
    // stream's comments, and the codec's encoder is.
    let mut header = demux(Container::WebM, &fixture("opus-only.webm"), true)
        .unwrap()
        .0;
    for name in [
        "MAJOR_BRAND",
        "MINOR_VERSION",
        "COMPATIBLE_BRANDS",
        "ENCODER",
    ] {
        header
            .header
            .metadata
            .add(TagKey::from_name(name), "of the old file");
    }
    for (name, value) in [
        ("HANDLER_NAME", "SoundHandler"),
        ("VENDOR_ID", "[0][0][0][0]"),
    ] {
        header.header.tracks[0].tags.push(sublime::audio::Tag {
            key: TagKey::from_name(name),
            value: value.to_string(),
        });
    }
    let mut matroska = Vec::new();
    {
        use sublime::media::stream::MediaSink;
        let mut writer = sublime::io::matroska::MatroskaWriter::new(&mut matroska, false);
        writer.start(&header.header).unwrap();
        for packet in &header.packets {
            writer
                .packet(&sublime::media::stream::Packet {
                    track: packet.track,
                    pts: packet.pts,
                    dts: packet.dts,
                    duration: packet.duration,
                    keyframe: packet.keyframe,
                    discard_end: packet.discard_end,
                    data: &packet.data,
                    origin: None,
                })
                .unwrap();
        }
        writer.finish().unwrap();
    }
    for to in ["ogg", "opus"] {
        let (output, _, _) = cross(&matroska, "mkv", to, CopyOptions::default()).expect(to);
        let (after, _) = demux(container_of(&format!("x.{to}")), &output, true).unwrap();
        let mut found = names(&after.header.metadata.tags);
        found.extend(names(&after.header.tracks[0].tags));
        found.sort_unstable();
        found.dedup();
        assert_eq!(found, ["ARTIST", "DATE", "ENCODER", "TITLE"], "mkv to {to}");
        // The file's ENCODER (the program that wrote the old file) is
        // gone; the track's (the codec's, which ffmpeg wrote) is kept.
        let encoders: Vec<&str> = after
            .header
            .metadata
            .tags
            .iter()
            .chain(&after.header.tracks[0].tags)
            .filter(|tag| tag.key.name() == "ENCODER")
            .map(|tag| tag.value.as_str())
            .collect();
        assert_eq!(encoders.len(), 1, "mkv to {to}: {encoders:?}");
        assert!(
            encoders[0].ends_with("libopus"),
            "mkv to {to}: {encoders:?}"
        );
    }
}

/// A conversion that must be refused for streams the target cannot
/// hold: the error's words, the refusal the event carried, and how
/// many bytes had been written.
fn refused(
    bytes: &[u8],
    from: &str,
    to: &str,
    copy: CopyOptions,
) -> (String, sublime::media::options::StreamsUnsupported) {
    let known = sublime::registry::all_formats();
    let from_format = sublime::format::find_by_id(from, &known).expect("from");
    let to_format = sublime::format::find_by_id(to, &known).expect("to");
    let plan = sublime::registry::plan(from_format, to_format, &Default::default(), copy.is_set())
        .unwrap_or_else(|_| panic!("no path from {from} to {to}"));
    assert_eq!(plan.hops.len(), 1, "{from} to {to}: one stream copy");
    let options = ConvertOptions {
        copy,
        ..ConvertOptions::default()
    };
    let mut sink = Gather::default();
    let mut context = Context::new(&mut sink, &options);
    let mut input = Cursor::new(bytes);
    let mut output = Vec::new();
    let outcome =
        plan.hops[0]
            .converter
            .convert(Input::Rewindable(&mut input), &mut output, &mut context);
    let error = match outcome {
        Ok(()) => panic!("{from} to {to} was not refused"),
        Err(error) => error,
    };
    assert!(
        matches!(error, ConvertError::Unsupported(_)),
        "{from} to {to}: {error:?}"
    );
    assert!(
        output.is_empty(),
        "{from} to {to}: refused before anything is written"
    );
    let refusal = sink
        .refusal
        .unwrap_or_else(|| panic!("{from} to {to}: no refusal beside the error: {error}"));
    assert_eq!(error.to_string(), refusal.to_string(), "{from} to {to}");
    assert_eq!(refusal.target, to);
    (error.to_string(), refusal)
}

/// A refusal's streams as `index kind codec: holders`.
fn listed(refusal: &sublime::media::options::StreamsUnsupported) -> Vec<String> {
    refusal
        .streams
        .iter()
        .map(|stream| {
            format!(
                "{} {} {}: {}",
                stream.index,
                stream.kind,
                stream.codec,
                stream.holdable_in.join(" ")
            )
        })
        .collect()
}

/// A whole stream does not vanish unasked. A copy into a container
/// that cannot hold one of the file's video, audio or subtitle streams
/// is refused before a byte is written, naming every such stream and
/// the containers that hold it; leaving the stream out, or asking for
/// what the target cannot hold to be dropped, lets the copy go ahead,
/// with a loss that names each stream. Every pair of families.
#[test]
fn a_stream_the_target_cannot_hold_is_refused_unless_dropping_is_asked_for() {
    let plain = CopyOptions::default;
    let dropping = || CopyOptions {
        drop_unsupported: true,
        ..CopyOptions::default()
    };
    let mkv = with_pictures_for_text();
    let webm = fixture("vp9-vorbis.webm");
    let ogv = fixture("theora-vorbis.ogv");
    let transport = fs::read(fixture_dir().join("../ts/mpeg2-mp2.ts")).expect("a transport stream");
    let subtitled = mp4_fixture("subtitle.mp4");

    // Matroska into WebM: H.264, AAC and PGS are none of them WebM's.
    // Every stream is listed, not the first alone.
    let (message, refusal) = refused(&mkv, "mkv", "webm", plain());
    assert_eq!(
        listed(&refusal),
        [
            "0 video h264: mkv mp4 mov",
            "1 audio aac: mkv mp4 mov m4a",
            "2 subtitle mkv:S_HDMV/PGS: mkv",
        ]
    );
    assert_eq!(
        message,
        "webm cannot hold track 1 (video, h264; mkv, mp4 and mov can) or track 2 (audio, aac; mkv, mp4, mov and m4a can) or track 3 (subtitle, mkv:S_HDMV/PGS; mkv can). Streams are copied, never re-encoded: convert to a container that holds them, leave the tracks out (--no-video, --no-audio, --no-subtitles), or pass --drop-unsupported to drop what webm cannot hold (each reported as a loss)"
    );
    // Left out, a stream is not what the copy is refused for.
    let muted = CopyOptions {
        no_audio: true,
        ..CopyOptions::default()
    };
    let (_, refusal) = refused(&mkv, "mkv", "webm", muted);
    assert_eq!(
        listed(&refusal),
        [
            "0 video h264: mkv mp4 mov",
            "2 subtitle mkv:S_HDMV/PGS: mkv"
        ]
    );

    // Matroska into MP4: the subtitle track. Vorbis in WebM into MP4:
    // the sound, which would otherwise be a silent MP4.
    let (_, refusal) = refused(&mkv, "mkv", "mp4", plain());
    assert_eq!(listed(&refusal), ["2 subtitle mkv:S_HDMV/PGS: mkv"]);
    let (_, refusal) = refused(&webm, "webm", "mp4", plain());
    assert_eq!(listed(&refusal), ["1 audio vorbis: mkv webm ogg"]);
    let (_, refusal) = refused(&webm, "webm", "mov", plain());
    assert_eq!(listed(&refusal), ["1 audio vorbis: mkv webm ogg"]);
    // Asked to, the copy drops it and names it.
    let (mp4, losses, _) = cross(&webm, "webm", "mp4", dropping()).expect("dropping");
    assert_eq!(lanes_of_mp4(&mp4).len(), 1);
    assert!(
        losses.contains(&"track 2 (audio, vorbis) was dropped: mp4 does not hold it".to_string()),
        "{losses:?}"
    );
    // Left out, it is a track left out, as anywhere.
    let silent = CopyOptions {
        no_audio: true,
        ..CopyOptions::default()
    };
    let (mp4, losses, _) = cross(&webm, "webm", "mp4", silent).expect("muted");
    assert_eq!(lanes_of_mp4(&mp4).len(), 1);
    assert!(
        losses.contains(&"the audio track (vorbis) was left out".to_string()),
        "{losses:?}"
    );
    let (mp4, losses, _) = cross(&mkv, "mkv", "mp4", dropping()).expect("dropping");
    assert_eq!(lanes_of_mp4(&mp4).len(), 2);
    assert!(
        losses.contains(
            &"track 3 (subtitle, mkv:S_HDMV/PGS) was dropped: mp4 does not hold it".to_string()
        ),
        "{losses:?}"
    );

    // Left out by asking, the same in every family.
    let unsubtitled = || CopyOptions {
        no_subtitles: true,
        ..CopyOptions::default()
    };
    for to in ["mp4", "mov", "mkv"] {
        let (made, losses, _) = cross(&mkv, "mkv", to, unsubtitled()).expect("no subtitles");
        let left = if to == "mkv" {
            lanes_of_stream(Container::Matroska, &made)
        } else {
            lanes_of_mp4(&made)
        };
        assert_eq!(left.len(), 2, "{to}");
        assert!(
            losses.contains(&"the subtitle track (mkv:S_HDMV/PGS) was left out".to_string()),
            "{to}: {losses:?}"
        );
    }
    let (made, losses, _) = cross(&subtitled, "mp4", "mkv", unsubtitled()).expect("no subtitles");
    assert_eq!(lanes_of_stream(Container::Matroska, &made).len(), 2);
    assert!(
        losses.contains(&"the subtitle track (text) was left out".to_string()),
        "{losses:?}"
    );

    // Ogg into MP4: neither Theora nor Vorbis. A transport stream of
    // MPEG-2 video and layer II sound: the same, and nothing but
    // Matroska holds either.
    let (_, refusal) = refused(&ogv, "ogg", "mp4", plain());
    assert_eq!(
        listed(&refusal),
        ["0 video mkv:V_THEORA: mkv", "1 audio vorbis: mkv webm ogg"]
    );
    let (_, refusal) = refused(&transport, "ts", "mp4", plain());
    assert_eq!(
        listed(&refusal),
        ["0 video mkv:V_MPEG2: mkv", "1 audio mkv:A_MPEG/L2: mkv"]
    );
    // Dropping all of it leaves nothing, which is an error of its own.
    assert!(cross(&transport, "ts", "mp4", dropping()).is_err());
    let (output, _, _) = cross(&transport, "ts", "mkv", plain()).expect("Matroska holds both");
    assert_eq!(lanes_of_stream(Container::Matroska, &output).len(), 2);

    // A target that is sound alone leaves pictures and text out by its
    // nature (as writing .m4a always has), each said; sound it cannot
    // hold is still refused.
    let (m4a, losses, _) = cross(&mkv, "mkv", "m4a", plain()).expect("mkv to m4a");
    assert_eq!(lanes_of_mp4(&m4a).len(), 1);
    for left_out in [
        "the video track (h264) was left out",
        "the subtitle track (mkv:S_HDMV/PGS) was left out",
    ] {
        assert!(losses.contains(&left_out.to_string()), "{losses:?}");
    }
    let (_, losses, _) =
        cross(&fixture("vp8-opus.webm"), "webm", "opus", plain()).expect("webm to opus");
    assert_eq!(losses, ["the video track (vp8) was left out"]);
    let (_, losses, _) = cross(&ogv, "ogg", "ogg", plain()).expect("ogv to ogg");
    assert_eq!(losses, ["the video track (mkv:V_THEORA) was left out"]);
    let (_, refusal) = refused(&mkv, "mkv", "ogg", plain());
    assert_eq!(listed(&refusal), ["1 audio aac: mkv mp4 mov m4a"]);
    // With the audio family the AAC is decoded into FLAC instead
    // (`converters::decode`, `tests/decode_suite.rs`); a copy alone
    // refuses it.
    #[cfg(not(any(feature = "audio", not(feature = "trimmed"))))]
    {
        let (_, refusal) = refused(&mkv, "mkv", "flac", plain());
        assert_eq!(listed(&refusal), ["1 audio aac: mkv mp4 mov m4a"]);
    }
    let (_, refusal) = refused(&transport, "ts", "m4a", plain());
    assert_eq!(listed(&refusal), ["1 audio mkv:A_MPEG/L2: mkv"]);

    // H.264 and AAC out of MP4 into WebM: both, by their places.
    let (_, refusal) = refused(&mp4_fixture("h264-aac.mp4"), "mp4", "webm", plain());
    assert_eq!(
        listed(&refusal),
        ["0 video h264: mkv mp4 mov", "1 audio aac: mkv mp4 mov m4a"]
    );
    // Into an Opus file the picture stays out and AAC is refused.
    let (_, refusal) = refused(&mp4_fixture("h264-aac.mp4"), "mp4", "ogg", plain());
    assert_eq!(listed(&refusal), ["1 audio aac: mkv mp4 mov m4a"]);

    // Subtitles of text go everywhere pictures do.
    for (bytes, from, targets) in [
        (&subtitled, "mp4", ["mkv", "mov", "mp4"]),
        (&fixture("h264-aac-srt.mkv"), "mkv", ["mkv", "mov", "mp4"]),
    ] {
        for to in targets {
            let (made, _, _) = cross(bytes, from, to, plain()).expect("text crosses");
            let lanes = if to == "mkv" {
                lanes_of_stream(Container::Matroska, &made)
            } else {
                lanes_of_mp4(&made)
            };
            assert_eq!(lanes.len(), 3, "{from} to {to}");
        }
    }
    let (_, losses, _) = cross(&subtitled, "mp4", "mp4", dropping()).expect("within MP4");
    assert!(
        !losses.iter().any(|loss| loss.contains("dropped")),
        "{losses:?}"
    );
    let (_, losses, _) = cross(&subtitled, "mp4", "m4a", plain()).expect("mp4 to m4a");
    assert!(
        !losses.iter().any(|loss| loss.contains("dropped")),
        "{losses:?}"
    );
    // A codec this code does not name is described by the QuickTime
    // file's own sample entry, which an MP4 cannot take: here H.264
    // under a made-up name.
    let mut unnamed = mp4_fixture("h264-aac.mov");
    let entries: Vec<usize> = unnamed
        .windows(4)
        .enumerate()
        .filter(|(_, window)| window == b"avc1")
        .map(|(at, _)| at)
        .collect();
    assert_eq!(entries.len(), 1, "one sample entry names the codec");
    unnamed[entries[0]..entries[0] + 4].copy_from_slice(b"zzzz");
    let (_, refusal) = refused(&unnamed, "mov", "mp4", plain());
    assert_eq!(listed(&refusal), ["0 video mp4:zzzz: mov"]);
    let (mp4, losses, _) = cross(&unnamed, "mov", "mp4", dropping()).expect("dropping");
    assert_eq!(lanes_of_mp4(&mp4).len(), 1);
    assert!(
        losses.contains(&"track 1 (video, mp4:zzzz) was dropped: mp4 does not hold it".to_string()),
        "{losses:?}"
    );
    let (_, losses, _) = cross(&unnamed, "mov", "mov", plain()).expect("within QuickTime");
    assert!(losses.is_empty(), "{losses:?}");

    // A file the target holds all of is never refused, asked to drop
    // or not, and loses nothing for the asking.
    for (bytes, from, to) in [
        (fixture("vp8-opus.webm"), "webm", "mkv"),
        (fixture("vp8-opus.webm"), "webm", "mp4"),
        (mp4_fixture("h264-aac.mp4"), "mp4", "mkv"),
        (mp4_fixture("h264-aac.mp4"), "mp4", "mov"),
    ] {
        let (one, losses, _) = cross(&bytes, from, to, plain()).expect("plain");
        let (other, dropped, _) = cross(&bytes, from, to, dropping()).expect("dropping");
        assert!(one == other, "{from} to {to}: the same file either way");
        assert_eq!(losses, dropped, "{from} to {to}");
    }
}

/// A file of pictures with B-frames (two seconds, a key frame every
/// half) and sound with an encoder's priming, one of them starting
/// `late` microseconds after the other, as `createMuxer` writes it; and
/// when each packet is shown, by its bytes, in microseconds.
fn started_late(
    brand: sublime::io::isobmff::mux::Brand,
    layout: sublime::io::isobmff::mux::Layout,
    late_picture: bool,
    late: i64,
    webm: bool,
) -> (Vec<u8>, std::collections::HashMap<Vec<u8>, i64>) {
    use sublime::io::isobmff::mux::{Mp4Writer, PacketTime, WriterOptions};
    let described = mp4_fixture(if webm { "vp9-opus.mp4" } else { "h264-aac.mp4" });
    let mut described: &[u8] = &described;
    let demuxer = Mp4Demuxer::open(&mut described).expect("reads");
    let mut tracks = demuxer.media().tracks.clone();
    for track in &mut tracks {
        track.native = None;
        let video = track.kind == sublime::media::TrackKind::Video;
        track.timescale = if video { 90_000 } else { 48_000 };
    }
    let picture = tracks
        .iter()
        .position(|track| track.kind == sublime::media::TrackKind::Video)
        .expect("a picture");
    let sound = 1 - picture;
    // Each packet: its track, when it is decoded and shown in
    // microseconds, its times in ticks, whether it is a key frame.
    let mut packets = Vec::new();
    let (picture_at, sound_at) = if late_picture { (late, 0) } else { (0, late) };
    for group in 0..4i64 {
        for (place, frame) in [0i64, 3, 1, 2, 6, 4, 5, 9, 7, 8, 12, 10, 11, 14, 13]
            .into_iter()
            .enumerate()
        {
            let at = picture_at * 90 / 1000;
            let dts = at + (group * 15 + place as i64 - 2) * 3000;
            let pts = at + (group * 15 + frame) * 3000;
            packets.push((
                picture,
                dts * 100 / 9,
                pts * 100 / 9,
                dts,
                pts,
                3000,
                place == 0,
            ));
        }
    }
    for number in 0..95i64 {
        let ticks = sound_at * 48 / 1000 + number * 1024;
        let shown = (ticks - 1024) * 1000 / 48;
        packets.push((sound, shown, shown, ticks, ticks, 1024, true));
    }
    packets.sort_by_key(|packet| packet.1);
    let options = WriterOptions {
        brand,
        layout,
        metadata: Default::default(),
    };
    let mut writer = Mp4Writer::new(tracks, options).expect("a muxer");
    writer.set_shown_times();
    writer.set_priming(sound, 1024);
    let mut out = Vec::new();
    let mut shown = std::collections::HashMap::new();
    for (number, (track, _, micros, dts, pts, duration, keyframe)) in
        packets.into_iter().enumerate()
    {
        let mut data = vec![0u8; 24];
        data[0] = track as u8;
        data[8..16].copy_from_slice(&(number as u64).to_be_bytes());
        let time = PacketTime {
            dts,
            pts,
            duration: Some(duration),
            keyframe,
        };
        writer.write(track, time, &data, &mut out).expect("written");
        shown.insert(data, micros);
    }
    let finished = writer.finish(&mut out).expect("finished");
    for patch in finished.patches {
        let start = patch.offset as usize;
        out[start..start + patch.bytes.len()].copy_from_slice(&patch.bytes);
    }
    if let Some(insert) = finished.insert {
        let at = insert.offset as usize;
        out.splice(at..at, insert.bytes);
    }
    (out, shown)
}

#[test]
fn a_track_that_starts_late_stays_late_in_every_copy() {
    use sublime::io::isobmff::mux::{Brand, Layout};
    let mut wrong = Vec::new();
    let mut held = 0;
    let layouts = [
        Layout::End,
        Layout::Fragmented(200),
        Layout::Fragmented(5000),
    ];
    let cuts = [
        (None, None),
        (Some(1_200_000), None),
        (None, Some(1_500_000)),
    ];
    for (late_picture, late) in [
        (true, 166_667),
        (true, 700_000),
        (false, 166_667),
        (false, 700_000),
    ] {
        for layout in layouts {
            for (from, brand, webm) in [
                ("mp4", Brand::Mp4, false),
                ("mov", Brand::Mov, false),
                ("mp4", Brand::Mp4, true),
            ] {
                let (bytes, shown) = started_late(brand, layout, late_picture, late, webm);
                let targets: &[&str] = if webm {
                    &["mp4", "webm"]
                } else {
                    &["mp4", "mov", "mkv"]
                };
                let mut files = vec![("as written", None, from, bytes.clone())];
                for to in targets {
                    for (start, end) in cuts {
                        for layout in [None, Some(sublime::media::options::Layout::Fragmented)] {
                            if layout.is_some() && !matches!(*to, "mp4" | "mov") {
                                continue;
                            }
                            let copy = CopyOptions {
                                start,
                                end,
                                layout,
                                ..CopyOptions::default()
                            };
                            let (output, _, _) = if from == *to {
                                same(&bytes, from, copy)
                            } else {
                                cross(&bytes, from, to, copy)
                            }
                            .expect("copied");
                            files.push(("copied", start, to, output));
                        }
                    }
                }
                for (step, start, to, output) in files {
                    let lanes = match to {
                        "mp4" | "mov" => lanes_of_mp4(&output),
                        _ => lanes_of_stream(container_of(&format!("x.{to}")), &output),
                    };
                    assert_eq!(lanes.len(), 2, "{from} to {to}");
                    // Every packet of both tracks moved alike: not at
                    // all, or by where the cut starts.
                    let moved: Vec<i64> = lanes
                        .iter()
                        .flat_map(|lane| &lane.packets)
                        .map(|packet| shown[&packet.data] - packet.micros)
                        .collect();
                    if step == "copied" && !webm && start.is_none() && files_whole(&lanes, &shown) {
                        assert_plays_whole(&output, to);
                    }
                    let least = moved.iter().min().copied().unwrap_or(0);
                    let most = moved.iter().max().copied().unwrap_or(0);
                    let whole = start.is_some() || (least.abs() <= 1500 && most.abs() <= 1500);
                    held += 1;
                    if most - least > 2000 || !whole {
                        wrong.push(format!(
                            "{from} {layout:?}, {} late {late}, {step} to {to}, from {start:?}: moved {least} to {most}",
                            if late_picture { "picture" } else { "sound" }
                        ));
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {held}:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Whether every packet of `shown` is in `lanes`.
fn files_whole(lanes: &[Lane], shown: &std::collections::HashMap<Vec<u8>, i64>) -> bool {
    lanes.iter().map(|lane| lane.packets.len()).sum::<usize>() == shown.len()
}

/// Holds an MP4 or MOV to edit lists that say how long each track plays:
/// two seconds of pictures, and the sound less its priming.
fn assert_plays_whole(bytes: &[u8], format: &str) {
    if !matches!(format, "mp4" | "mov") {
        return;
    }
    let mut source: &[u8] = bytes;
    let demuxer = Mp4Demuxer::open(&mut source).expect("reads");
    let media = demuxer.media();
    for track in &media.tracks {
        let plays = track
            .edits
            .iter()
            .filter(|edit| edit.media_time.is_some())
            .map(|edit| edit.duration as f64 / f64::from(media.timescale))
            .sum::<f64>();
        let wanted = match track.kind {
            sublime::media::TrackKind::Video => 2.0,
            _ => 94.0 * 1024.0 / 48_000.0,
        };
        assert!((plays - wanted).abs() < 0.0021, "{format}: plays {plays} s");
    }
}

#[test]
fn a_fragmented_file_cut_from_a_longer_one_starts_at_its_first_track() {
    use sublime::io::isobmff::demux;
    use sublime::io::isobmff::mux::{Brand, Layout};
    use sublime::io::isobmff::remux::settle_starts;
    let (bytes, _) = started_late(Brand::Mp4, Layout::Fragmented(5000), true, 500_000, false);
    let mut source: &[u8] = &bytes;
    let movie = demux::read(&mut source).expect("reads");
    let mut plain = movie.clone();
    settle_starts(&mut plain);
    let edits = |movie: &demux::Movie| -> Vec<_> {
        let tables = movie.tracks.iter();
        tables.map(|table| table.track.edits.clone()).collect()
    };
    // A movie settled stays as it is.
    let mut again = plain.clone();
    settle_starts(&mut again);
    assert_eq!(edits(&again), edits(&plain));
    // Every track ten seconds on, as in a piece of a longer file: the
    // same presentation.
    let mut moved = movie.clone();
    for table in &mut moved.tracks {
        table.start += 10 * i64::from(table.track.timescale);
    }
    settle_starts(&mut moved);
    assert_eq!(edits(&moved), edits(&plain));
    assert!(moved.tracks.iter().all(|table| table.start == 0));
    // And with edit lists that count from there: nothing is skipped but
    // the sound's priming, and the picture is as late.
    let mut counted = movie.clone();
    for table in &mut counted.tracks {
        let ten = 10 * i64::from(table.track.timescale);
        table.start += ten;
        for edit in &mut table.track.edits {
            edit.media_time = edit.media_time.map(|time| time + ten);
        }
    }
    settle_starts(&mut counted);
    assert_eq!(edits(&counted), edits(&plain));
}

/// `cross` for a format copied into itself.
fn same(bytes: &[u8], id: &str, copy: CopyOptions) -> Result<Crossed, ConvertError> {
    let known = sublime::registry::all_formats();
    let format = sublime::format::find_by_id(id, &known).expect("a format");
    let entry = sublime::converters::container::same_format(format).expect("copies itself");
    let options = ConvertOptions {
        copy,
        ..ConvertOptions::default()
    };
    let mut sink = Gather::default();
    let mut context = Context::new(&mut sink, &options);
    let mut input = Cursor::new(bytes);
    let mut output = Vec::new();
    entry
        .converter
        .convert(Input::Rewindable(&mut input), &mut output, &mut context)?;
    Ok((output, sink.losses, sink.warnings))
}
