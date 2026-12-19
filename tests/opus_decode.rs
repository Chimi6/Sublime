//! The Opus decoder against libopus: files opusenc wrote in every mode
//! and frame size, and a WebM file of ffmpeg's libopus
//! (`tests/fixtures/opus`, `scripts/gen-opus-fixtures.sh`), each beside
//! every 13th frame of what opusdec (or, for WebM, ffmpeg through
//! libopus) decodes it to, as floats. SILK is the reference's fixed
//! point to the sample; CELT is floating point in another order of
//! operations, so the two differ by rounding: the worst sample of any
//! fixture is under `CLOSE` of full scale.
//!
//! The packets come out of the Ogg and Matroska readers, so this file
//! needs both the audio and the media family.

#![cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::Source;
use sublime::converters::media::{Container, read_media};
use sublime::io::opus::Decoder;
use sublime::media::stream::{Codec, Collect};

/// The largest difference from libopus any sample may have, of full
/// scale: a few 24-bit steps. What is measured is less (see `measure`).
const CLOSE: f32 = 2e-6;

/// The reference holds one frame in this many.
const THINNED: usize = 13;

/// Each fixture: its file and channels.
const FIXTURES: [(&str, usize); 11] = [
    ("silk-nb-mono.opus", 1),
    ("silk-wb-60ms.opus", 1),
    ("silk-stereo.opus", 2),
    ("hybrid-stereo.opus", 2),
    ("hybrid-10ms.opus", 1),
    ("celt-stereo.opus", 2),
    ("celt-2.5ms.opus", 2),
    ("celt-5ms-mono.opus", 1),
    ("surround-5.1.opus", 6),
    ("celt-gain.opus", 2),
    ("ffmpeg-stereo.webm", 2),
];

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A file's first Opus track: its OpusHead and its audio packets, each
/// with the frames to drop from its end.
struct Stream {
    head: Vec<u8>,
    packets: Vec<(Vec<u8>, u64)>,
}

fn demux(name: &str) -> Stream {
    let bytes = fixture(&format!("opus/{name}"));
    let container = if name.ends_with(".webm") {
        Container::WebM
    } else {
        Container::Ogg
    };
    let mut collect = Collect::default();
    let mut cursor = Cursor::new(&bytes[..]);
    let mut source = Source::seekable(&mut cursor);
    read_media(container, &mut source, &mut collect).expect("a media file");
    let track = collect
        .header
        .tracks
        .iter()
        .position(|track| track.codec == Codec::Opus)
        .expect("an Opus track");
    Stream {
        head: collect.header.tracks[track].private.clone(),
        packets: collect
            .packets
            .into_iter()
            .filter(|packet| packet.track == track)
            .map(|packet| (packet.data, packet.discard_end))
            .collect(),
    }
}

/// The whole stream, a vector a channel, without what the container
/// says to drop from its end (in 48 kHz ticks for both containers'
/// Opus tracks once they reach here).
fn decode(stream: &Stream, timescale_to_frames: impl Fn(u64) -> usize) -> (Decoder, Vec<Vec<f32>>) {
    let mut decoder = Decoder::new(&stream.head).expect("a decoder");
    let mut planes = vec![Vec::new(); decoder.channels()];
    let mut out = Vec::new();
    for (packet, discard) in &stream.packets {
        let frames = decoder.decode(packet, &mut out).expect("an audio packet");
        let kept = frames.saturating_sub(timescale_to_frames(*discard));
        for (plane, decoded) in planes.iter_mut().zip(&out) {
            assert_eq!(decoded.len(), frames);
            plane.extend_from_slice(&decoded[..kept]);
        }
    }
    (decoder, planes)
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|four| f32::from_le_bytes([four[0], four[1], four[2], four[3]]))
        .collect()
}

/// For each fixture, how its container counts the end to drop: Ogg in
/// 48 kHz samples, Matroska in nanoseconds.
fn ticks(name: &str) -> impl Fn(u64) -> usize {
    let nanoseconds = name.ends_with(".webm");
    move |discard: u64| {
        if nanoseconds {
            (discard * 48_000).div_ceil(1_000_000_000) as usize
        } else {
            discard as usize
        }
    }
}

#[test]
fn every_fixture_decodes_as_libopus_does() {
    for (name, channels) in FIXTURES {
        let stream = demux(name);
        let (decoder, planes) = decode(&stream, ticks(name));
        assert_eq!(decoder.channels(), channels, "{name}");
        assert_eq!(decoder.sample_rate(), 48_000, "{name}");
        assert_eq!(decoder.concealed(), 0, "{name}");
        let frames = planes[0].len();
        let reference = floats(&fixture(&format!(
            "opus/{}.ref",
            name.rsplit_once('.').unwrap().0
        )));
        assert_eq!(
            reference.len(),
            frames.div_ceil(THINNED) * channels,
            "{name}: {frames} frames"
        );
        let mut worst = 0f32;
        let mut loudest = 0f32;
        for (index, expected) in reference.iter().enumerate() {
            let ours = planes[index % channels][index / channels * THINNED];
            worst = worst.max((ours - expected).abs());
            loudest = loudest.max(expected.abs());
        }
        assert!(loudest > 0.05, "{name}: the reference is silent");
        assert!(worst <= CLOSE, "{name}: off by {worst}");
    }
}

/// After a reset the decoder decodes as a new one does, pre-skip and
/// all.
#[test]
fn a_reset_decoder_starts_again() {
    let stream = demux("hybrid-stereo.opus");
    let mut fresh = Decoder::new(&stream.head).unwrap();
    let mut used = Decoder::new(&stream.head).unwrap();
    let mut expected = Vec::new();
    let mut out = Vec::new();
    for (packet, _) in stream.packets.iter().take(7) {
        used.decode(packet, &mut out).unwrap();
    }
    used.reset();
    for (packet, _) in stream.packets.iter().take(10) {
        let frames = fresh.decode(packet, &mut expected).unwrap();
        assert_eq!(used.decode(packet, &mut out).unwrap(), frames);
        assert_eq!(out, expected);
    }
}

/// Opus out of the other containers' fixtures: Matroska and WebM carry
/// the OpusHead as CodecPrivate.
#[test]
fn opus_decodes_out_of_every_container() {
    let cases = [
        ("containers/opusenc.opus", Container::Ogg),
        ("containers/tone.opus", Container::Ogg),
        ("containers/opus-only.webm", Container::WebM),
        ("containers/av1-opus.webm", Container::WebM),
        ("containers/live-opus.webm", Container::WebM),
    ];
    for (name, container) in cases {
        let bytes = fixture(name);
        let mut collect = Collect::default();
        let mut cursor = Cursor::new(&bytes[..]);
        let mut source = Source::seekable(&mut cursor);
        read_media(container, &mut source, &mut collect).expect("a media file");
        let track = collect
            .header
            .tracks
            .iter()
            .position(|track| track.codec == Codec::Opus)
            .expect("an Opus track");
        let mut decoder = Decoder::new(&collect.header.tracks[track].private).expect("a decoder");
        let mut out = Vec::new();
        let mut frames = 0;
        let mut loudest = 0f32;
        for packet in collect
            .packets
            .iter()
            .filter(|packet| packet.track == track)
        {
            frames += decoder
                .decode(&packet.data, &mut out)
                .expect("an audio packet");
            for plane in &out {
                for sample in plane {
                    loudest = loudest.max(sample.abs());
                }
            }
        }
        assert!(frames > 4800, "{name}: {frames} frames");
        assert!(loudest > 0.01 && loudest < 2.0, "{name}: peak {loudest}");
    }
}

/// A small generator of the same numbers every run.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit.max(1) as u64) as usize
    }
}

/// Damaged headers are refused or decode; damaged and cut packets are
/// refused or decode to as many frames as their first byte says, never
/// a panic (run in a debug build, where arithmetic that overflows would
/// panic).
#[test]
fn damaged_streams_fail_cleanly() {
    let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
    let mut out = Vec::new();
    for (name, _) in FIXTURES {
        let stream = demux(name);
        for _ in 0..100 {
            let mut head = stream.head.clone();
            let at = noise.below(head.len());
            head[at] = noise.next() as u8;
            if let Ok(mut decoder) = Decoder::new(&head) {
                for (packet, _) in stream.packets.iter().take(4) {
                    let _ = decoder.decode(packet, &mut out);
                }
            }
        }
        let mut decoder = Decoder::new(&stream.head).unwrap();
        let rounds = if cfg!(debug_assertions) { 400 } else { 3000 };
        for round in 0..rounds {
            let (packet, _) = &stream.packets[noise.below(stream.packets.len())];
            let mut packet = packet.clone();
            for _ in 0..1 + round % 4 {
                let at = noise.below(packet.len());
                if round % 3 == 0 {
                    packet[at] ^= 1 << noise.below(8);
                } else {
                    packet[at] = noise.next() as u8;
                }
            }
            if round % 5 == 0 {
                packet.truncate(noise.below(packet.len()));
            }
            if let Ok(frames) = decoder.decode(&packet, &mut out) {
                assert!(out.iter().all(|plane| plane.len() == frames));
                assert!(frames <= 5760);
                assert!(out.iter().flatten().all(|sample| sample.is_finite()));
            }
        }
    }
}

/// Prints, for every fixture, how far this decoder is from opusdec over
/// every sample: run by hand with
/// `cargo test --release --test opus_decode measure -- --ignored --nocapture`.
/// Needs opusdec and ffmpeg.
#[test]
#[ignore = "needs opusdec and ffmpeg; prints a table"]
fn measure() {
    let work = std::env::temp_dir().join(format!("sublime-opus-measure-{}", std::process::id()));
    fs::create_dir_all(&work).unwrap();
    println!("fixture, frames, max error, SNR dB");
    for (name, channels) in FIXTURES {
        let stream = demux(name);
        let (_, planes) = decode(&stream, ticks(name));
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/opus")
            .join(name);
        let ogg = if name.ends_with(".webm") {
            let copy = work.join("copy.opus");
            let status = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-i"])
                .arg(&path)
                .args(["-c:a", "copy"])
                .arg(&copy)
                .status()
                .expect("ffmpeg");
            assert!(status.success());
            copy
        } else {
            path
        };
        let raw = work.join("decoded.raw");
        let status = std::process::Command::new("opusdec")
            .args(["--quiet", "--float", "--rate", "48000"])
            .arg(&ogg)
            .arg(&raw)
            .status()
            .expect("opusdec");
        assert!(status.success());
        let reference = floats(&fs::read(&raw).unwrap());
        let frames = planes[0].len();
        let mut worst = 0f64;
        let mut noise = 0f64;
        let mut signal = 0f64;
        for (index, expected) in reference.iter().take(frames * channels).enumerate() {
            let ours = planes[index % channels][index / channels];
            let error = f64::from(ours) - f64::from(*expected);
            worst = worst.max(error.abs());
            noise += error * error;
            signal += f64::from(*expected) * f64::from(*expected);
        }
        let ratio = 10.0 * (signal / noise.max(f64::MIN_POSITIVE)).log10();
        println!("{name}, {frames}, {worst:.3e}, {ratio:.1}");
    }
    let _ = fs::remove_dir_all(&work);
}

/// The samples of a WAV file of 32-bit floats.
fn wav_floats(bytes: &[u8]) -> Vec<f32> {
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        if &bytes[at..at + 4] == b"data" {
            return floats(&bytes[at + 8..at + 8 + size]);
        }
        at += 8 + size + (size & 1);
    }
    panic!("no data chunk");
}

/// The command line converts Opus files, in Ogg and in WebM, to WAV: the
/// same samples as the decoder's, more than two channels put in WAV's
/// order (5.1: front left, front right, centre, LFE, rear left, rear
/// right).
#[test]
fn the_command_line_decodes_to_wav() {
    let work = std::env::temp_dir().join(format!("sublime-opus-cli-{}", std::process::id()));
    fs::create_dir_all(&work).unwrap();
    for (name, channels) in [
        ("silk-stereo.opus", 2),
        ("surround-5.1.opus", 6),
        ("ffmpeg-stereo.webm", 2),
    ] {
        const WAV_ORDER: [usize; 6] = [0, 2, 1, 5, 3, 4];
        let input = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/opus")
            .join(name);
        let output = work.join("out.wav");
        let status = std::process::Command::new(env!("CARGO_BIN_EXE_sublime"))
            .args(["-q", "convert"])
            .arg(&input)
            .arg(&output)
            .status()
            .expect("the binary");
        assert!(status.success(), "{name}");
        let written = wav_floats(&fs::read(&output).unwrap());
        let stream = demux(name);
        let (_, planes) = decode(&stream, ticks(name));
        assert_eq!(written.len(), planes[0].len() * channels, "{name}");
        for (index, sample) in written.iter().enumerate() {
            let channel = index % channels;
            let source = if channels == 6 {
                WAV_ORDER[channel]
            } else {
                channel
            };
            assert_eq!(
                *sample,
                planes[source][index / channels],
                "{name} at {index}"
            );
        }
    }
    let _ = fs::remove_dir_all(&work);
}
