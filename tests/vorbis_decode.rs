//! The Vorbis decoder against libvorbis: files oggenc and ffmpeg's own
//! encoder wrote (`tests/fixtures/vorbis`, `scripts/gen-vorbis-fixtures.sh`),
//! each beside every 13th frame of what libvorbis decodes it to, as
//! floats. The two decoders do the same arithmetic in a different order
//! (another transform, tables made another way), so they differ in the
//! last bits of a float and no more: the worst sample of any fixture is
//! under `CLOSE` of full scale.
//!
//! The packets come out of the Ogg reader, so this file needs both the
//! audio and the media family.

#![cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::Source;
use sublime::converters::media::{Container, read_media};
use sublime::io::vorbis::Decoder;
use sublime::media::stream::xiph::split_headers;
use sublime::media::stream::{Codec, Collect};

/// The largest difference from libvorbis any sample may have, of full
/// scale: a tenth of a 16-bit step. What is measured is a hundred times
/// less (see `measure`).
const CLOSE: f32 = 3e-6;

/// The reference holds one frame in this many.
const THINNED: usize = 13;

/// Each fixture: its name, channels, sample rate and frames.
const FIXTURES: [(&str, usize, u32, usize); 8] = [
    ("mono-44k-q0", 1, 44100, 30870),
    ("stereo-44k-q-1", 2, 44100, 30870),
    ("stereo-48k-q9", 2, 48000, 24000),
    ("stereo-44k-q5", 2, 44100, 26460),
    ("surround-48k-q3", 6, 48000, 24000),
    ("mono-8k-q1", 1, 8000, 8000),
    ("stereo-96k-q6", 2, 96000, 24000),
    ("ffmpeg-stereo-44k", 2, 44100, 26496),
];

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A file's first Vorbis track: its three header packets and its audio
/// packets, each with the frames to drop from its end.
struct Stream {
    headers: Vec<Vec<u8>>,
    packets: Vec<(Vec<u8>, u64)>,
}

fn demux(bytes: &[u8], container: Container) -> Stream {
    let mut collect = Collect::default();
    let mut cursor = Cursor::new(bytes);
    let mut source = Source::seekable(&mut cursor);
    read_media(container, &mut source, &mut collect).expect("a media file");
    let track = collect
        .header
        .tracks
        .iter()
        .position(|track| track.codec == Codec::Vorbis)
        .expect("a Vorbis track");
    let headers = split_headers(&collect.header.tracks[track].private).expect("laced headers");
    assert_eq!(headers.len(), 3);
    Stream {
        headers: headers.iter().map(|header| header.to_vec()).collect(),
        packets: collect
            .packets
            .into_iter()
            .filter(|packet| packet.track == track)
            .map(|packet| (packet.data, packet.discard_end))
            .collect(),
    }
}

fn decoder_of(stream: &Stream) -> Decoder {
    Decoder::new(&stream.headers[0], &stream.headers[1], &stream.headers[2]).expect("a decoder")
}

/// The whole stream, a vector a channel, without what its last page
/// says to drop.
fn decode(stream: &Stream) -> (Decoder, Vec<Vec<f32>>) {
    let mut decoder = decoder_of(stream);
    let mut planes = vec![Vec::new(); decoder.channels()];
    let mut out = Vec::new();
    for (packet, discard) in &stream.packets {
        let frames = decoder.decode(packet, &mut out).expect("an audio packet");
        assert_eq!(out.len(), decoder.channels());
        let kept = frames.saturating_sub(*discard as usize);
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

#[test]
fn every_fixture_decodes_as_libvorbis_does() {
    for (name, channels, rate, frames) in FIXTURES {
        let stream = demux(&fixture(&format!("vorbis/{name}.ogg")), Container::Ogg);
        let (decoder, planes) = decode(&stream);
        assert_eq!(decoder.channels(), channels, "{name}");
        assert_eq!(decoder.sample_rate(), rate, "{name}");
        assert_eq!(planes.len(), channels, "{name}");
        for plane in &planes {
            assert_eq!(plane.len(), frames, "{name}");
        }
        let reference = floats(&fixture(&format!("vorbis/{name}.ref")));
        assert_eq!(
            reference.len(),
            frames.div_ceil(THINNED) * channels,
            "{name}"
        );
        let mut worst = 0f32;
        let mut loudest = 0f32;
        for (index, expected) in reference.iter().enumerate() {
            let ours = planes[index % channels][index / channels * THINNED];
            worst = worst.max((ours - expected).abs());
            loudest = loudest.max(expected.abs());
        }
        assert!(loudest > 0.1, "{name}: the reference is silent");
        assert!(worst <= CLOSE, "{name}: off by {worst}");
    }
}

/// After a reset the first packet yields nothing and the ones after it
/// what they yielded before: a block depends on the one before it and
/// on nothing older.
#[test]
fn a_reset_decoder_picks_up_after_one_packet() {
    for (name, _, _, _) in FIXTURES {
        let stream = demux(&fixture(&format!("vorbis/{name}.ogg")), Container::Ogg);
        let mut straight = decoder_of(&stream);
        let mut seeking = decoder_of(&stream);
        let middle = stream.packets.len() / 2;
        let mut expected = Vec::new();
        let mut out = Vec::new();
        for (number, (packet, _)) in stream.packets.iter().enumerate() {
            let frames = straight.decode(packet, &mut expected).unwrap();
            if number == 3 {
                seeking.decode(packet, &mut out).unwrap();
            }
            if number < middle {
                continue;
            }
            if number == middle {
                seeking.reset();
                assert_eq!(seeking.decode(packet, &mut out).unwrap(), 0, "{name}");
                assert!(out.iter().all(|plane| plane.is_empty()));
                continue;
            }
            assert_eq!(seeking.decode(packet, &mut out).unwrap(), frames, "{name}");
            assert_eq!(out, expected, "{name}: packet {number}");
        }
    }
}

/// The frames a packet yields are a quarter of the last block and a
/// quarter of its own, and none for the first.
#[test]
fn packets_yield_the_frames_between_block_centres() {
    let stream = demux(&fixture("vorbis/stereo-44k-q5.ogg"), Container::Ogg);
    let mut decoder = decoder_of(&stream);
    let [short, long] = decoder.blocksizes();
    assert_eq!([short, long], [256, 2048]);
    let mut out = Vec::new();
    let mut counts = std::collections::BTreeSet::new();
    for (number, (packet, _)) in stream.packets.iter().enumerate() {
        let frames = decoder.decode(packet, &mut out).unwrap();
        if number == 0 {
            assert_eq!(frames, 0);
        } else {
            counts.insert(frames);
        }
    }
    // Short after short, a long beside a short, long after long: the
    // clicks in the fixture make the encoder switch.
    let expected = [short / 2, (short + long) / 4, long / 2];
    assert_eq!(counts.into_iter().collect::<Vec<_>>(), expected);
}

#[test]
fn packets_that_are_not_audio_are_passed_over() {
    let stream = demux(&fixture("vorbis/mono-44k-q0.ogg"), Container::Ogg);
    let mut decoder = decoder_of(&stream);
    let mut out = Vec::new();
    let mut expected = Vec::new();
    decoder.decode(&stream.packets[0].0, &mut out).unwrap();
    // A header and nothing. (Every mode number this stream's one bit
    // can name exists, so no packet names a mode it lacks.)
    assert_eq!(decoder.decode(&stream.headers[1], &mut out).unwrap(), 0);
    assert_eq!(decoder.decode(&[], &mut out).unwrap(), 0);
    let frames = decoder.decode(&stream.packets[1].0, &mut out).unwrap();
    assert!(frames > 0);
    let mut straight = decoder_of(&stream);
    straight
        .decode(&stream.packets[0].0, &mut expected)
        .unwrap();
    straight
        .decode(&stream.packets[1].0, &mut expected)
        .unwrap();
    assert_eq!(out, expected);
}

#[test]
fn headers_that_are_not_a_stream_s_are_refused() {
    let stream = demux(&fixture("vorbis/mono-44k-q0.ogg"), Container::Ogg);
    let [identification, comment, setup] =
        [&stream.headers[0], &stream.headers[1], &stream.headers[2]];
    assert!(Decoder::new(setup, comment, identification).is_err());
    assert!(Decoder::new(identification, setup, setup).is_err());
    assert!(Decoder::new(identification, comment, comment).is_err());
    assert!(Decoder::new(&[], &[], &[]).is_err());
    for length in 0..identification.len() {
        assert!(Decoder::new(&identification[..length], comment, setup).is_err());
    }
    // Every cut of the setup header is refused: its last bit is the
    // mark it ends with.
    for length in 0..setup.len() {
        assert!(Decoder::new(identification, comment, &setup[..length]).is_err());
    }
    let mut version = identification.clone();
    version[7] = 1;
    assert!(Decoder::new(&version, comment, setup).is_err());
    let mut silent = identification.clone();
    silent[11] = 0;
    assert!(Decoder::new(&silent, comment, setup).is_err());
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

/// Damaged headers either are refused or make a decoder that takes the
/// stream's packets without panicking; damaged and cut packets decode
/// to something, never a panic.
#[test]
fn damaged_streams_fail_cleanly() {
    let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
    let mut out = Vec::new();
    for (name, _, _, _) in FIXTURES {
        let stream = demux(&fixture(&format!("vorbis/{name}.ogg")), Container::Ogg);
        // The setup header, a byte or a bit at a time.
        let mut accepted = 0;
        for round in 0..400 {
            let mut setup = stream.headers[2].clone();
            let at = noise.below(setup.len());
            if round % 2 == 0 {
                setup[at] = noise.next() as u8;
            } else {
                setup[at] ^= 1 << noise.below(8);
            }
            if round % 5 == 0 {
                let second = noise.below(setup.len());
                setup[second] = noise.next() as u8;
            }
            let Ok(mut decoder) = Decoder::new(&stream.headers[0], &stream.headers[1], &setup)
            else {
                continue;
            };
            accepted += 1;
            for (packet, _) in stream.packets.iter().take(12) {
                let frames = decoder
                    .decode(packet, &mut out)
                    .expect("no error is defined");
                assert!(out.iter().all(|plane| plane.len() == frames));
            }
        }
        assert!(accepted > 0, "{name}: no damaged setup header was taken");
        // The identification header.
        for _ in 0..200 {
            let mut identification = stream.headers[0].clone();
            let at = noise.below(identification.len());
            identification[at] = noise.next() as u8;
            let made = Decoder::new(&identification, &stream.headers[1], &stream.headers[2]);
            let Ok(mut decoder) = made else {
                continue;
            };
            for (packet, _) in stream.packets.iter().take(6) {
                decoder
                    .decode(packet, &mut out)
                    .expect("no error is defined");
            }
        }
        // The packets: bytes changed, and every packet cut short.
        let mut decoder = decoder_of(&stream);
        for round in 0..600 {
            let (packet, _) = &stream.packets[noise.below(stream.packets.len())];
            let mut packet = packet.clone();
            for _ in 0..1 + round % 3 {
                let at = noise.below(packet.len());
                packet[at] = noise.next() as u8;
            }
            if round % 4 == 0 {
                packet.truncate(noise.below(packet.len()));
            }
            let frames = decoder
                .decode(&packet, &mut out)
                .expect("no error is defined");
            assert!(out.iter().all(|plane| plane.len() == frames));
        }
    }
}

/// A packet cut short is decoded as far as it goes: the frames it
/// yields are as many, and the ones before the cut's block are whole.
#[test]
fn a_cut_packet_still_yields_its_frames() {
    let stream = demux(&fixture("vorbis/stereo-44k-q5.ogg"), Container::Ogg);
    let mut whole = decoder_of(&stream);
    let mut cut = decoder_of(&stream);
    let mut expected = Vec::new();
    let mut out = Vec::new();
    for (number, (packet, _)) in stream.packets.iter().enumerate().take(10) {
        let frames = whole.decode(packet, &mut expected).unwrap();
        let kept = if number == 6 {
            packet.len() / 2
        } else {
            packet.len()
        };
        assert_eq!(cut.decode(&packet[..kept], &mut out).unwrap(), frames);
        if !(6..=7).contains(&number) {
            assert_eq!(out, expected, "packet {number}");
        } else {
            assert_ne!(out, expected, "packet {number}");
        }
    }
}

/// Vorbis in the other containers: the headers come laced in
/// Matroska's CodecPrivate.
#[test]
fn vorbis_decodes_out_of_matroska_and_webm() {
    let cases = [
        ("containers/vp9-vorbis.webm", Container::WebM),
        ("containers/mkvmerge-vp9-vorbis.mkv", Container::Matroska),
        ("containers/theora-vorbis.ogv", Container::Ogg),
        ("containers/tone-vorbis.ogg", Container::Ogg),
    ];
    for (name, container) in cases {
        let stream = demux(&fixture(name), container);
        let (decoder, planes) = decode(&stream);
        assert!(decoder.channels() >= 1, "{name}");
        let loudest = planes
            .iter()
            .flatten()
            .fold(0f32, |loudest, sample| loudest.max(sample.abs()));
        assert!(planes[0].len() > 1000, "{name}: {} frames", planes[0].len());
        assert!(loudest > 0.01 && loudest < 1.5, "{name}: peak {loudest}");
    }
}

/// Prints, for every fixture, how far this decoder is from libvorbis
/// and from ffmpeg's own decoder over every sample: run by hand with
/// `cargo test --release --test vorbis_decode measure -- --ignored --nocapture`.
/// Needs ffmpeg built with libvorbis.
#[test]
#[ignore = "needs ffmpeg; prints a table"]
fn measure() {
    // ffmpeg's own decoder hands six channels out in ffmpeg's order;
    // through libvorbis they come in Vorbis's.
    const SURROUND: [usize; 6] = [0, 2, 1, 5, 3, 4];
    println!("fixture, decoder, frames, max error, SNR dB");
    for (name, channels, _, frames) in FIXTURES {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/vorbis")
            .join(format!("{name}.ogg"));
        let stream = demux(&fs::read(&path).unwrap(), Container::Ogg);
        let (_, planes) = decode(&stream);
        for reference_decoder in ["libvorbis", "vorbis"] {
            let output = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-c:a", reference_decoder, "-i"])
                .arg(&path)
                .args(["-f", "f32le", "-c:a", "pcm_f32le", "-"])
                .output()
                .expect("ffmpeg");
            // ffmpeg does not always cut the end the last granule
            // position asks for: the frames past it are left out.
            let mut reference = floats(&output.stdout);
            assert!(reference.len() >= frames * channels, "{name}");
            reference.truncate(frames * channels);
            let mut worst = 0f64;
            let mut noise = 0f64;
            let mut signal = 0f64;
            for (index, expected) in reference.iter().enumerate() {
                let channel = index % channels;
                let plane = if channels == 6 && reference_decoder == "vorbis" {
                    SURROUND[channel]
                } else {
                    channel
                };
                let ours = planes[plane][index / channels];
                let error = f64::from(ours) - f64::from(*expected);
                worst = worst.max(error.abs());
                noise += error * error;
                signal += f64::from(*expected) * f64::from(*expected);
            }
            let ratio = 10.0 * (signal / noise.max(f64::MIN_POSITIVE)).log10();
            println!("{name}, {reference_decoder}, {frames}, {worst:.3e}, {ratio:.1}");
        }
    }
}

/// The command line converts Ogg Vorbis to WAV: the decoder's samples,
/// 5.1 put in WAV's order (front left, front right, centre, LFE, rear
/// left, rear right).
#[test]
fn the_command_line_decodes_to_wav() {
    const WAV_ORDER: [usize; 6] = [0, 2, 1, 5, 3, 4];
    let work = std::env::temp_dir().join(format!("sublime-vorbis-cli-{}", std::process::id()));
    fs::create_dir_all(&work).unwrap();
    for (name, channels) in [("stereo-44k-q5", 2), ("surround-48k-q3", 6)] {
        let input = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/vorbis")
            .join(format!("{name}.ogg"));
        let output = work.join("out.wav");
        let status = std::process::Command::new(env!("CARGO_BIN_EXE_sublime"))
            .args(["-q", "convert"])
            .arg(&input)
            .arg(&output)
            .status()
            .expect("the binary");
        assert!(status.success(), "{name}");
        let bytes = fs::read(&output).unwrap();
        let data = bytes
            .windows(4)
            .position(|window| window == b"data")
            .expect("a data chunk");
        let size = u32::from_le_bytes(bytes[data + 4..data + 8].try_into().unwrap()) as usize;
        let written = floats(&bytes[data + 8..data + 8 + size]);
        let stream = demux(&fixture(&format!("vorbis/{name}.ogg")), Container::Ogg);
        let (_, planes) = decode(&stream);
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
