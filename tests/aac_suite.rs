//! The AAC decoder against ffmpeg's: every ADTS file under
//! `tests/fixtures/aac` (made by `scripts/gen-aac-fixtures.sh` with
//! ffmpeg's own encoder and libfdk_aac, at several rates, bitrates and
//! channel counts) beside what ffmpeg's decoder makes of it, rounded to
//! 16 bits (`<name>.pcm`). Both decoders compute in single precision, so
//! a sample may land on the other side of a rounding step: one step
//! apart is the same decoding. HE-AAC (`he-*`, `he2-*`, from
//! libfdk_aac) is held to a ratio and a few steps instead: band
//! replication's predictor is ill-conditioned in places, and there the
//! last bits of the two QMF analyses move it (`DOCS/formats/aac.md`).
//!
//! The one place the two part ways on purpose is noise substitution in a
//! band a channel pair codes as mid and side: the standard (ISO/IEC
//! 14496-3, 4.6.13.3) has both channels take the same noise there, and
//! ffmpeg draws new noise for the second. libfdk_aac writes such bands
//! (`fdk-96-44-stereo`), so in that file the second channel's noise
//! differs; everything else matches.
#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::{Collect, Notes, SampleFormat, Source};
use sublime::converters::audio::{AudioFormat, read_audio};
use sublime::io::aac::{AdtsHeader, Config, Decoder};

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/aac")
        .join(name);
    fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn reference(name: &str) -> Vec<i32> {
    fixture(name)
        .chunks_exact(2)
        .map(|pair| i32::from(i16::from_le_bytes([pair[0], pair[1]])))
        .collect()
}

fn decode(bytes: &[u8]) -> (Collect, Notes) {
    let mut collect = Collect::default();
    let mut cursor = Cursor::new(bytes);
    let mut source = Source::seekable(&mut cursor);
    let notes = read_audio(AudioFormat::Aac, &mut source, &mut collect).expect("an AAC file");
    (collect, notes)
}

/// The largest difference in each channel.
fn worst(ours: &[i32], theirs: &[i32], channels: usize) -> Vec<i32> {
    let mut worst = vec![0; channels];
    for (index, (one, other)) in ours.iter().zip(theirs).enumerate() {
        let apart = (one - other).abs();
        let channel = index % channels;
        worst[channel] = worst[channel].max(apart);
    }
    worst
}

#[test]
fn every_lc_stream_decodes_as_ffmpeg_does() {
    let streams = [
        ("lc-128-44-stereo", 44100, 2),
        ("lc-64-48-mono", 48000, 1),
        ("lc-40-44-stereo-low", 44100, 2),
        ("lc-96-32-stereo", 32000, 2),
        ("lc-48-22-mono", 22050, 1),
        ("lc-320-48-surround", 48000, 6),
        ("fdk-96-44-stereo", 44100, 2),
        ("fdk-24-16-mono", 16000, 1),
    ];
    for (name, rate, channels) in streams {
        let (collect, notes) = decode(&fixture(&format!("{name}.aac")));
        let spec = collect.spec.expect("a stream");
        assert_eq!(spec.sample_rate, rate, "{name}");
        assert_eq!(usize::from(spec.channels), channels, "{name}");
        assert_eq!(spec.format, SampleFormat::Int(16), "{name}");
        assert!(notes.losses.is_empty(), "{name}: {:?}", notes.losses);
        let theirs = reference(&format!("{name}.pcm"));
        assert_eq!(collect.ints.len(), theirs.len(), "{name}: the length");
        let worst = worst(&collect.ints, &theirs, channels);
        for (channel, apart) in worst.iter().enumerate() {
            // The second channel of the libfdk_aac file: noise the
            // standard shares between the pair (see above).
            if name == "fdk-96-44-stereo" && channel == 1 {
                continue;
            }
            assert!(
                *apart <= 1,
                "{name}, channel {channel}: {apart} steps apart"
            );
        }
    }
}

/// HE-AAC in ADTS, whose header says AAC-LC at the core's rate: the
/// first frame shows band replication (and parametric stereo), and the
/// stream decodes at twice the rate. Against ffmpeg's decoder, rounding
/// apart, but for where band replication's predictor is ill-conditioned
/// and the last bits of the two QMF analyses move it (a few steps, in
/// the replicated band: `DOCS/formats/aac.md`). ffmpeg gives a single
/// channel's HE-AAC as two equal channels; the reference is the first.
#[test]
fn every_he_stream_decodes_as_ffmpeg_does() {
    let streams = [
        ("he-48-44-stereo", 44100, 2),
        ("he-24-32-mono", 32000, 1),
        ("he2-24-48", 48000, 2),
    ];
    for (name, rate, channels) in streams {
        let (collect, notes) = decode(&fixture(&format!("{name}.aac")));
        let spec = collect.spec.expect("a stream");
        assert_eq!(spec.sample_rate, rate, "{name}");
        assert_eq!(usize::from(spec.channels), channels, "{name}");
        assert!(notes.losses.is_empty(), "{name}: {:?}", notes.losses);
        let theirs = reference(&format!("{name}.pcm"));
        assert_eq!(collect.ints.len(), theirs.len(), "{name}: the length");
        let worst = worst(&collect.ints, &theirs, channels);
        let mut signal = 0f64;
        let mut noise = 0f64;
        for (one, other) in collect.ints.iter().zip(&theirs) {
            signal += f64::from(*other).powi(2);
            noise += f64::from(one - other).powi(2);
        }
        let ratio = 10.0 * (signal / noise.max(1.0)).log10();
        println!("{name}: {ratio:.1} dB, at most {worst:?} steps apart");
        assert!(ratio > 80.0, "{name}: {ratio:.1} dB");
        assert!(worst.iter().all(|apart| *apart <= 8), "{name}: {worst:?}");
    }
}

/// What the setup leaves to the stream is settled by the first frame.
#[test]
fn the_first_frame_settles_band_replication() {
    for (name, parametric) in [("he-48-44-stereo.aac", false), ("he2-24-48.aac", true)] {
        let bytes = fixture(name);
        let header = AdtsHeader::parse(&bytes).expect("a frame");
        let mut config = Config::parse(&Config::from_adts(&header)).expect("a setup");
        assert!(config.unsettled());
        let payload = &bytes[header.payload_start()..header.frame_bytes];
        config.settle(payload);
        assert!(config.replicated(), "{name}");
        assert_eq!(config.parametric(), parametric, "{name}");
        // Restated, the setup says so without the stream.
        let explicit = config.explicit().expect("a numbered arrangement");
        let restated = Config::parse(&explicit).expect("the restated setup");
        assert!(!restated.unsettled());
        assert_eq!(restated.output_rate(), config.output_rate());
        assert_eq!(restated.parametric(), parametric);
    }
    // An AAC-LC stream settles as AAC-LC.
    let bytes = fixture("lc-64-48-mono.aac");
    let header = AdtsHeader::parse(&bytes).expect("a frame");
    let mut config = Config::parse(&Config::from_adts(&header)).expect("a setup");
    config.settle(&bytes[header.payload_start()..header.frame_bytes]);
    assert!(!config.replicated() && !config.unsettled());
}

/// A file is counted before it is decoded, so its length is stated;
/// a stream read once decodes to the same samples without it.
#[test]
fn a_stream_decodes_as_a_file_does() {
    let bytes = fixture("lc-128-44-stereo.aac");
    let (file, _) = decode(&bytes);
    let spec = file.spec.expect("a stream");
    assert_eq!(spec.frames, Some(file.ints.len() as u64 / 2));
    let mut streamed = Collect::default();
    let mut reader: &[u8] = &bytes;
    let mut source = Source::stream(&mut reader);
    read_audio(AudioFormat::Aac, &mut source, &mut streamed).expect("an AAC stream");
    assert_eq!(streamed.spec.expect("a stream").frames, None);
    assert!(streamed.ints == file.ints);
}

/// Cut short anywhere, a byte changed anywhere: an error or audio,
/// never a panic.
#[test]
fn damaged_streams_never_panic() {
    for name in ["he-48-44-stereo.aac", "he2-24-48.aac", "he-24-32-mono.aac"] {
        damage(&fixture(name), 0x7F4A_7C15);
    }
    let bytes = fixture("lc-40-44-stereo-low.aac");
    for end in (0..bytes.len()).step_by(97) {
        let mut collect = Collect::default();
        let mut cursor = Cursor::new(&bytes[..end]);
        let mut source = Source::seekable(&mut cursor);
        let _ = read_audio(AudioFormat::Aac, &mut source, &mut collect);
    }
    let mut state = 0x2545_F491u32;
    for _ in 0..300 {
        let mut damaged = bytes.clone();
        for _ in 0..4 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let place = state as usize % damaged.len();
            damaged[place] ^= (state >> 24) as u8 | 1;
        }
        let mut collect = Collect::default();
        let mut cursor = Cursor::new(&damaged[..]);
        let mut source = Source::seekable(&mut cursor);
        let _ = read_audio(AudioFormat::Aac, &mut source, &mut collect);
    }
    // Raw access units of noise straight into the decoder.
    let mut decoder = Decoder::new(&[0x12, 0x10]).expect("a decoder");
    let mut planes = vec![Vec::new(); 2];
    for length in 0..600 {
        let packet: Vec<u8> = (0..length)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        let _ = decoder.decode(&packet, &mut planes);
    }
}

/// Cuts `bytes` short at many places and changes a few bytes of it many
/// times, decoding each: an error or audio, never a panic.
fn damage(bytes: &[u8], seed: u32) {
    for end in (0..bytes.len()).step_by(61) {
        let mut collect = Collect::default();
        let mut cursor = Cursor::new(&bytes[..end]);
        let mut source = Source::seekable(&mut cursor);
        let _ = read_audio(AudioFormat::Aac, &mut source, &mut collect);
    }
    let mut state = seed;
    for _ in 0..300 {
        let mut damaged = bytes.to_vec();
        for _ in 0..3 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Past the first frame's header, so that most frames decode
            // and band replication's data is what is damaged.
            let place = 7 + state as usize % (damaged.len() - 7);
            damaged[place] ^= (state >> 24) as u8 | 1;
        }
        let mut collect = Collect::default();
        let mut cursor = Cursor::new(&damaged[..]);
        let mut source = Source::seekable(&mut cursor);
        let _ = read_audio(AudioFormat::Aac, &mut source, &mut collect);
    }
}

/// Decodes the ADTS file `SUBLIME_AAC_IN` names to interleaved 32-bit
/// floats at `SUBLIME_AAC_OUT`: how `scripts/aac-compare.sh` measures
/// the decoder against ffmpeg's floats, before any rounding.
#[test]
#[ignore]
fn dump_floats() {
    let (Ok(input), Ok(output)) = (
        std::env::var("SUBLIME_AAC_IN"),
        std::env::var("SUBLIME_AAC_OUT"),
    ) else {
        return;
    };
    let bytes = std::fs::read(input).expect("the input");
    let mut at = 0;
    let mut decoder: Option<Decoder> = None;
    let mut planes: Vec<Vec<f32>> = vec![Vec::new(); 8];
    let mut floats: Vec<u8> = Vec::new();
    while let Some(header) = AdtsHeader::parse(&bytes[at..]) {
        let frame = &bytes[at..at + header.frame_bytes];
        let payload = &frame[header.payload_start()..];
        let decoder = decoder.get_or_insert_with(|| {
            let mut config = Config::parse(&Config::from_adts(&header)).expect("a setup");
            config.settle(payload);
            Decoder::with_config(config).expect("a decoder")
        });
        let frames = decoder
            .decode_blocks(payload, header.blocks, &mut planes)
            .expect("a frame");
        let channels = usize::from(decoder.channels());
        for frame in 0..frames {
            for plane in planes.iter().take(channels) {
                floats.extend_from_slice(&plane[frame].to_le_bytes());
            }
        }
        at += header.frame_bytes;
    }
    std::fs::write(output, floats).expect("the output");
}
