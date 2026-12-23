//! Windows Media files through the streaming decoder: `tests/fixtures/wma`
//! (`scripts/gen-wma-fixtures.py`), each beside every 13th frame of what
//! ffmpeg decodes it to, as floats. The two do the same arithmetic in
//! another order, so they differ in the last bits of a float. What ffmpeg
//! decodes otherwise (`DOCS/formats/wma.md`) has no reference and is held
//! to what must be true of it.

#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::audio::TagKey;
use sublime::audio::decode::{self, DecodeError, Info, Options, Reading, Step};

/// The largest difference from ffmpeg any sample may have, of full scale:
/// a fifth of a 16-bit step.
const CLOSE: f32 = 6e-6;

/// The reference holds one frame in this many.
const THINNED: usize = 13;

/// Each fixture with a reference: its name, sample rate, channels, the
/// length of a codec frame and the frames of sound in it.
const FIXTURES: [(&str, u32, usize, usize, usize); 13] = [
    ("ffmpeg-v1-44100-2-128k", 44_100, 2, 2048, 26_460),
    ("ffmpeg-v1-22050-1-32k", 22_050, 1, 1024, 13_230),
    ("ffmpeg-v2-44100-2-128k", 44_100, 2, 2048, 26_460),
    // Its muxer counts in milliseconds.
    ("ffmpeg-v2-48000-2-64k", 48_000, 2, 2048, 28_848),
    ("ffmpeg-v2-32000-1-48k", 32_000, 1, 2048, 19_200),
    ("ffmpeg-v2-16000-1-24k", 16_000, 1, 512, 9_600),
    ("ffmpeg-v2-8000-1-24k", 8_000, 1, 512, 4_800),
    ("made-reservoir-short", 44_100, 2, 2048, 39 * 2048),
    ("made-noise-short", 44_100, 1, 2048, 36 * 2048),
    ("made-noise-stereo", 22_050, 2, 1024, 40 * 1024),
    ("made-pairs", 22_050, 2, 1024, 23 * 1024),
    ("made-pairs-v1", 16_000, 1, 512, 40 * 512),
    ("made-spread-v1", 16_000, 1, 512, 40 * 512),
];

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/wma")
        .join(name);
    fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

struct Decoded {
    info: Info,
    channels: Vec<Vec<f32>>,
    /// The frame of the sound the first given is.
    at: u64,
}

fn decode_with(bytes: &[u8], options: Options) -> Result<Decoded, DecodeError> {
    let mut channels: Vec<Vec<f32>> = Vec::new();
    let mut at = None;
    let info = decode::decode_slice(bytes, options, &mut |chunk, start| {
        at.get_or_insert(start);
        channels.resize(chunk.channels.len(), Vec::new());
        for (channel, samples) in channels.iter_mut().zip(&chunk.channels) {
            channel.extend_from_slice(samples);
        }
    })?;
    Ok(Decoded {
        info,
        channels,
        at: at.unwrap_or(0),
    })
}

fn whole(name: &str) -> Decoded {
    decode_with(&fixture(name), Options::default())
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

#[test]
fn every_fixture_decodes_as_ffmpeg_decodes_it() {
    for (name, rate, channels, frame, _) in FIXTURES {
        let decoded = whole(&format!("{name}.wma"));
        assert_eq!(decoded.info.codec, "wma", "{name}");
        assert_eq!(decoded.info.container, "asf", "{name}");
        assert_eq!(decoded.info.sample_rate, rate, "{name}");
        assert_eq!(decoded.channels.len(), channels, "{name}");
        assert!(decoded.info.decodable);
        assert!(decoded.info.warnings.is_empty(), "{:?}", decoded.info);
        let reference: Vec<f32> = fixture(&format!("{name}.ref"))
            .chunks_exact(4)
            .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            .collect();
        let rows = reference.len() / channels;
        // ffmpeg starts a frame late, and after the last block gives what
        // was left in its buffer: the last frame is not compared.
        let compared = rows.saturating_sub(frame.div_ceil(THINNED));
        let mut worst = 0f32;
        let mut loudest = 0f32;
        let mut seen = 0;
        for (row, expected) in reference.chunks_exact(channels).take(compared).enumerate() {
            let at = frame + row * THINNED;
            for (channel, expected) in decoded.channels.iter().zip(expected) {
                let Some(sample) = channel.get(at) else {
                    continue;
                };
                worst = worst.max((sample - expected).abs());
                loudest = loudest.max(expected.abs());
                seen += 1;
            }
        }
        assert!(seen > compared * channels / 2, "{name}: {seen} compared");
        assert!(loudest > 0.05, "{name}: nothing to hear, {loudest}");
        assert!(worst < CLOSE, "{name}: {worst} from ffmpeg");
    }
}

#[test]
fn the_sound_starts_and_ends_where_the_file_says() {
    for (name, rate, _, _, frames) in FIXTURES {
        let decoded = whole(&format!("{name}.wma"));
        assert_eq!(decoded.channels[0].len(), frames, "{name}");
        let info = decode::probe_slice(&fixture(&format!("{name}.wma"))).expect("a probe");
        assert_eq!(info.frames, Some(frames as u64), "{name}");
        assert!(!info.estimated, "{name}");
        let seconds = info.duration.expect("a duration");
        assert!((seconds - frames as f64 / f64::from(rate)).abs() < 1e-4);
        assert_eq!(info.start_us, Some(0), "{name}");
        assert_eq!(info.bits, None);
    }
    // The left tone of the source starts at its first sample: 440 Hz at
    // 0.3 beside a sweep at 0.1 and, at first, nothing else.
    let tone = &whole("ffmpeg-v2-44100-2-128k.wma").channels[0];
    let mut signal = 0.0;
    let mut error = 0.0;
    for (index, sample) in tone.iter().enumerate().take(8000).skip(200) {
        let time = index as f64 / 44_100.0;
        let turn = std::f64::consts::TAU;
        let source =
            0.3 * (turn * 440.0 * time).sin() + 0.1 * (turn * (900.0 + 2000.0 * time) * time).sin();
        signal += source * source;
        error += (f64::from(*sample) - source).powi(2);
    }
    let decibels = 10.0 * (signal / error).log10();
    assert!(decibels > 30.0, "{decibels:.1} dB from its source");
}

#[test]
fn a_span_is_what_a_whole_decode_has_there_however_the_file_is_fed() {
    for (name, rate, _, _, frames) in FIXTURES {
        let bytes = fixture(&format!("{name}.wma"));
        let all = whole(&format!("{name}.wma"));
        let reluctant = Options {
            reluctant: true,
            chunk_frames: 1000,
            source_chunk: 700,
            ..Options::default()
        };
        assert_eq!(
            decode_with(&bytes, reluctant).expect("decodes").channels,
            all.channels,
            "{name}"
        );
        let seconds = frames as f64 / f64::from(rate);
        for step in 0..12 {
            let start = seconds * (f64::from(step) + 0.31) / 12.0;
            let options = Options {
                start: Some(start),
                end: Some(start + 0.05),
                reluctant: step % 2 == 1,
                source_chunk: 1000,
                ..Options::default()
            };
            let part = decode_with(&bytes, options).expect("a span");
            let from = (start * f64::from(rate)).round() as usize;
            let to = ((start + 0.05) * f64::from(rate)).round() as usize;
            assert_eq!(part.at, from as u64, "{name}");
            for (part, all) in part.channels.iter().zip(&all.channels) {
                assert!(part == &all[from..to.min(frames)], "{name} at {start}");
            }
        }
    }
}

/// A file of made-noise-stereo's packets twenty times over is read for a
/// span near its end without its middle.
#[test]
fn a_span_far_in_is_reached_without_reading_all_before_it() {
    let bytes = long_file();
    let all = decode_with(&bytes, Options::default()).expect("decodes");
    let rate = f64::from(all.info.sample_rate);
    for indexed in [true, false] {
        let mut bytes = bytes.clone();
        if !indexed {
            let index = bytes.len() - 8;
            bytes.truncate(index);
        }
        let options = Options {
            start: Some(30.0),
            end: Some(30.5),
            source_chunk: 4096,
            ..Options::default()
        };
        let mut reading = Reading::new(bytes.len() as u64, options);
        let mut part: Vec<f32> = Vec::new();
        loop {
            match reading.advance().expect("reads") {
                Step::Need { offset, length } => {
                    let slice = bytes[offset as usize..(offset + length) as usize].to_vec();
                    reading.feed(offset, slice).expect("fed");
                }
                Step::Chunk => part.extend_from_slice(&reading.chunk().0.channels[0]),
                Step::Done => break,
                Step::Info | Step::Packet => {}
            }
        }
        let from = (30.0 * rate) as usize;
        assert_eq!(part, all.channels[0][from..from + part.len()]);
        assert_eq!(part.len(), (0.5 * rate) as usize);
        let (read, _) = reading.read();
        assert!(read < bytes.len() as u64 * 2 / 3, "{read} bytes read");
        assert_eq!(reading.remarks().len(), 1);
        assert_eq!(
            decode::warning_code(&reading.remarks()[0]),
            "asf-start-by-time"
        );
        assert!(reading.warnings().is_empty());
    }
}

fn number(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}

/// made-spread-v1 thirty times over, its times running on.
fn long_file() -> Vec<u8> {
    const TIMES: u64 = 30;
    let once = fixture("made-spread-v1.wma");
    let header = number(&once, 16) as usize;
    let data = number(&once, header + 16) as usize;
    let packets = number(&once, header + 40);
    let packet_bytes = (data - 50) / packets as usize;
    let mut bytes = once[..header + 50].to_vec();
    // Forty frames of 32 ms.
    let long = 1280u32;
    for time in 0..TIMES as u32 {
        let packets = once[header + 50..header + data].chunks_exact(packet_bytes);
        for (number, packet) in packets.enumerate() {
            let mut packet = packet.to_vec();
            // Send time, object number and presentation time.
            for at in [7, 24] {
                let before = u32::from_le_bytes(packet[at..at + 4].try_into().expect("a time"));
                let after = before + time * long;
                packet[at..at + 4].copy_from_slice(&after.to_le_bytes());
            }
            packet[14] = (number as u32 + time * 8) as u8;
            bytes.extend(packet);
        }
    }
    let count = packets * TIMES;
    let size = (data - 50) as u64 * TIMES + 50;
    bytes[header + 16..header + 24].copy_from_slice(&size.to_le_bytes());
    bytes[header + 40..header + 48].copy_from_slice(&count.to_le_bytes());
    // The File Properties Object comes first: its packet count and play
    // duration.
    bytes[30 + 56..30 + 64].copy_from_slice(&count.to_le_bytes());
    let play = (1579 + u64::from(long) * TIMES) * 10_000;
    bytes[30 + 64..30 + 72].copy_from_slice(&play.to_le_bytes());
    // A Simple Index, a second an entry.
    let mut index = vec![
        0x90, 0x08, 0x00, 0x33, 0xB1, 0xE5, 0xCF, 0x11, 0x89, 0xF4, 0x00, 0xA0, 0xC9, 0x03, 0x49,
        0xCB,
    ];
    let entries = 40u32;
    index.extend_from_slice(&(56 + u64::from(entries) * 6).to_le_bytes());
    index.extend_from_slice(&[0; 16]);
    index.extend_from_slice(&10_000_000u64.to_le_bytes());
    index.extend_from_slice(&1u32.to_le_bytes());
    index.extend_from_slice(&entries.to_le_bytes());
    for entry in 0..entries {
        let packet = (entry * 1000).saturating_sub(1579) / 160;
        index.extend_from_slice(&packet.to_le_bytes());
        index.extend_from_slice(&1u16.to_le_bytes());
    }
    bytes.extend(index);
    bytes
}

#[test]
fn tags_and_the_cover_are_kept_and_other_tracks_named() {
    let bytes = fixture("made-reservoir-short.wma");
    let beside = beside(&bytes);
    let first = |key: TagKey| beside.metadata.first(&key).map(str::to_string);
    assert_eq!(first(TagKey::Title).as_deref(), Some("A Made Song"));
    assert_eq!(first(TagKey::Artist).as_deref(), Some("Nobody"));
    assert_eq!(first(TagKey::Album).as_deref(), Some("Fixtures"));
    assert_eq!(first(TagKey::Track).as_deref(), Some("7"));
    assert_eq!(first(TagKey::Date).as_deref(), Some("2002"));
    assert_eq!(first(TagKey::Genre).as_deref(), Some("Noise"));
    let album_artist = TagKey::Other("ALBUMARTIST".to_string());
    assert_eq!(first(album_artist).as_deref(), Some("Ünïcode 音"));
    assert_eq!(beside.metadata.tags.len(), 8);
    let [cover] = &beside.metadata.pictures[..] else {
        panic!("one picture");
    };
    assert_eq!((cover.kind, cover.mime.as_str()), (3, "image/png"));
    assert_eq!((cover.width, cover.height), (8, 8));
    assert!(beside.left_out.is_empty());

    let video = fixture("made-noise-short.wma");
    let left_out = self::beside(&video).left_out;
    assert_eq!(left_out.len(), 1);
    assert!(left_out[0].contains("video track (WMV3)"), "{left_out:?}");
    // There is one audio track to ask for.
    let second = Options {
        track: Some(2),
        ..Options::default()
    };
    let error = decode_with(&video, second).err().expect("refused");
    assert_eq!(error.code(), "range-invalid");
}

fn beside(bytes: &[u8]) -> decode::Beside {
    let options = Options {
        probe: true,
        ..Options::default()
    };
    let mut reading = Reading::new(bytes.len() as u64, options);
    loop {
        match reading.advance().expect("reads") {
            Step::Need { offset, length } => {
                let slice = bytes[offset as usize..(offset + length) as usize].to_vec();
                reading.feed(offset, slice).expect("fed");
            }
            Step::Info => return reading.beside(),
            _ => panic!("no description"),
        }
    }
}

/// The same frames in packets they run over several of, and in one packet
/// that has them all.
#[test]
fn a_frame_longer_than_a_packet_is_put_together() {
    let bytes = fixture("made-long-frames.wma");
    let long = decode_with(&bytes, Options::default()).expect("decodes");
    let one = whole("made-one-packet.wma");
    assert!(long.info.warnings.is_empty(), "{:?}", long.info.warnings);
    // All but the last frame, whose overlap the one packet does not have
    // the next frame for.
    let same = 10 * 2048;
    for (long, one) in long.channels.iter().zip(&one.channels) {
        assert!(long[..same] == one[..same]);
        assert!(one[..same].iter().any(|sample| sample.abs() > 0.05));
    }
}

/// ffmpeg takes a short block's line spectral pairs for a long one's
/// envelope, so there is no reference: every frame is found and none is
/// damaged.
#[test]
fn line_spectral_pairs_of_short_blocks_decode() {
    let decoded = whole("made-pairs-short.wma");
    assert!(decoded.info.warnings.is_empty());
    assert_eq!(decoded.channels[0].len(), 30 * 1024);
    let loudest = decoded.channels[0]
        .iter()
        .fold(0f32, |loudest, sample| loudest.max(sample.abs()));
    assert!(loudest > 0.05 && loudest < 4.0, "{loudest}");
}

#[test]
fn a_protected_file_is_refused_by_name() {
    let bytes = fixture("made-encrypted.wma");
    let error = decode_with(&bytes, Options::default())
        .err()
        .expect("refused");
    assert_eq!(error.code(), "codec-unsupported");
    assert_eq!(error.codec(), Some("wma-drm"));
    assert!(error.to_string().contains("protected"), "{error}");
    let info = decode::probe_slice(&bytes).expect("a probe");
    assert!(!info.decodable);
    assert_eq!((info.sample_rate, info.channels), (44_100, 2));
}

/// Damage gives silence where a frame cannot be decoded, a warning, and
/// the same length; a file cut anywhere gives what is there; nothing
/// panics or runs on.
#[test]
fn damaged_and_cut_files_end_cleanly() {
    let mut damaged = 0;
    for (name, _, _, _, frames) in FIXTURES {
        let bytes = fixture(&format!("{name}.wma"));
        let mut state = 12_345u32;
        let mut random = |below: usize| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 8) as usize % below
        };
        for round in 0..60 {
            let mut hurt = bytes.clone();
            if round % 3 == 0 {
                hurt.truncate(random(bytes.len()));
            }
            for _ in 0..round % 7 + 1 {
                if !hurt.is_empty() {
                    let at = random(hurt.len());
                    hurt[at] = random(256) as u8;
                }
            }
            let mut given = 0usize;
            let mut finite = true;
            let options = Options {
                start: (round % 4 == 1).then_some(0.2),
                ..Options::default()
            };
            let ended = decode::decode_slice(&hurt, options, &mut |chunk, _| {
                given += chunk.frames();
                finite &= chunk
                    .channels
                    .iter()
                    .flatten()
                    .all(|value| value.is_finite());
            });
            assert!(finite, "{name}, round {round}");
            assert!(given <= frames * 16, "{name}, round {round}: {given}");
            damaged += usize::from(ended.is_ok_and(|info| !info.warnings.is_empty()));
        }
    }
    assert!(damaged > 50, "{damaged} files with a warning");
}
