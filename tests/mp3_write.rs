//! The MP3 encoder: what it writes is read back by our decoder (and by
//! LAME's and ffmpeg's, where they are installed) as long as what went
//! in, to the sample, and close to it; tags and pictures cross; what the
//! format cannot hold is refused by name.

#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use std::io::Cursor;
use std::path::PathBuf;
use std::process::Command;

use sublime::audio::{
    AudioSink, Block, Collect, Layout, Notes, SampleFormat, Source, Spec, TagKey,
};
use sublime::converters::audio::{AudioFormat, read_audio};
use sublime::format::Effort;
use sublime::io::mp3::{Mp3Writer, Options, Rate};

fn fixture(set: &str, name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(set)
        .join(name);
    std::fs::read(path).expect("a fixture")
}

fn read(kind: AudioFormat, bytes: &[u8]) -> (Collect, Notes) {
    let mut collect = Collect::default();
    let mut cursor = Cursor::new(bytes);
    let mut source = Source::seekable(&mut cursor);
    let notes = read_audio(kind, &mut source, &mut collect).expect("reads");
    (collect, notes)
}

/// Encodes a WAV's bytes; the description frame is amended as a file's
/// would be.
fn encode(bytes: &[u8], options: Options) -> Vec<u8> {
    let mut out = Vec::new();
    let amendment = {
        let mut writer = Mp3Writer::new(&mut out, options);
        let mut cursor = Cursor::new(bytes);
        let mut source = Source::seekable(&mut cursor);
        read_audio(AudioFormat::Wav, &mut source, &mut writer).expect("encodes");
        writer.amendment().expect("a description to amend")
    };
    let at = amendment.0 as usize;
    out[at..at + amendment.1.len()].copy_from_slice(&amendment.1);
    out
}

/// The source's samples in 16-bit steps, whatever it holds.
fn sixteen(collect: &Collect) -> Vec<f64> {
    match collect.spec.expect("a stream").format {
        SampleFormat::Int(bits) => {
            let scale = 32768.0 / (1u64 << (bits - 1)) as f64;
            let samples = collect.ints.iter();
            samples.map(|sample| f64::from(*sample) * scale).collect()
        }
        SampleFormat::Float32 => {
            let samples = collect.floats.iter();
            samples.map(|sample| f64::from(*sample) * 32768.0).collect()
        }
        SampleFormat::Float64 => collect
            .doubles
            .iter()
            .map(|sample| sample * 32768.0)
            .collect(),
    }
}

fn signal_to_noise(original: &[f64], decoded: &[i32]) -> f64 {
    let mut signal = 0.0;
    let mut noise = 0.0;
    for (one, other) in original.iter().zip(decoded) {
        let apart = one - f64::from(*other);
        signal += one * one;
        noise += apart * apart;
    }
    10.0 * (signal / noise.max(1e-9)).log10()
}

/// Every kind of input, at every kind of setting, comes back from our
/// decoder as long as it went in and close to what it was.
#[test]
fn what_is_encoded_decodes_to_the_same_length_and_nearly_the_same_sound() {
    let settings = [
        (Rate::Variable(2.0), Effort::Balanced, 12.0),
        (Rate::Variable(0.0), Effort::Max, 15.0),
        (Rate::Variable(5.0), Effort::Fast, 8.0),
        (Rate::Constant(128), Effort::Balanced, 8.0),
        (Rate::Constant(320), Effort::Balanced, 15.0),
    ];
    let names = [
        "pcm16-stereo.wav",
        "pcm16-mono.wav",
        "pcm24-stereo.wav",
        "float32-stereo.wav",
    ];
    for name in names {
        let bytes = fixture("wav", name);
        let (original, _) = read(AudioFormat::Wav, &bytes);
        let spec = original.spec.expect("a stream");
        for (rate, effort, least) in settings {
            // The half rates have their own bitrates, 160 at most.
            let rate = match rate {
                Rate::Constant(kilobits) if spec.sample_rate < 32000 => {
                    Rate::Constant(kilobits / 2)
                }
                other => other,
            };
            let mp3 = encode(&bytes, Options { rate, effort });
            let (decoded, notes) = read(AudioFormat::Mp3, &mp3);
            assert!(notes.losses.is_empty(), "{name} {rate:?}: {notes:?}");
            let back = decoded.spec.expect("a stream");
            assert_eq!(back.channels, spec.channels, "{name}");
            assert_eq!(back.sample_rate, spec.sample_rate, "{name}");
            assert_eq!(back.frames, spec.frames, "{name} {rate:?}: the length");
            let ratio = signal_to_noise(&sixteen(&original), &decoded.ints);
            assert!(ratio > least, "{name} {rate:?}: {ratio:.1} dB");
        }
    }
}

#[test]
fn tags_and_pictures_cross_into_an_mp3_and_back() {
    let flac = fixture("flac", "tags-and-pictures.flac");
    let (original, _) = read(AudioFormat::Flac, &flac);
    let spec = original.spec.expect("a stream");
    let mut out = Vec::new();
    {
        let options = Options {
            rate: Rate::Variable(4.0),
            effort: Effort::Fast,
        };
        let mut writer = Mp3Writer::new(&mut out, options);
        writer.start(&spec, &original.metadata).expect("starts");
        writer
            .block(Block::Int(&original.ints))
            .expect("takes samples");
        writer.finish().expect("finishes");
    }
    let (decoded, _) = read(AudioFormat::Mp3, &out);
    for key in [TagKey::Title, TagKey::Artist, TagKey::Album] {
        let carried = decoded.metadata.first(&key);
        assert_eq!(carried, original.metadata.first(&key), "{key:?}");
    }
    assert_eq!(
        decoded.metadata.pictures.len(),
        original.metadata.pictures.len()
    );
    assert_eq!(
        decoded.metadata.pictures[0].data,
        original.metadata.pictures[0].data
    );
    // Unamended (as into a pipe), the start is still cut; the end runs on
    // into the encoder's padding.
    let frames = spec.frames.expect("a length");
    let got = decoded.spec.expect("a stream").frames.expect("a length");
    assert!(
        got >= frames && got < frames + 1152 + 1105,
        "{got} of {frames}"
    );
}

#[test]
fn what_mp3_cannot_hold_is_refused_by_name() {
    let refuse = |spec: Spec, rate: Rate| {
        let mut out = Vec::new();
        let options = Options {
            rate,
            effort: Effort::Balanced,
        };
        let mut writer = Mp3Writer::new(&mut out, options);
        let error = writer
            .start(&spec, &Default::default())
            .expect_err("refused");
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        error.to_string()
    };
    let spec = |channels: u16, sample_rate: u32| Spec {
        channels,
        sample_rate,
        format: SampleFormat::Int(16),
        layout: Layout::UNSPECIFIED,
        frames: None,
    };
    assert!(refuse(spec(2, 96000), Rate::Variable(2.0)).contains("96000"));
    assert!(refuse(spec(6, 44100), Rate::Variable(2.0)).contains("channels"));
    assert!(refuse(spec(2, 44100), Rate::Constant(100)).contains("320"));
    assert!(refuse(spec(2, 22050), Rate::Constant(320)).contains("160"));
}

/// LAME's decoder and ffmpeg's, where they are installed, read our
/// files: the same number of samples as went in.
#[test]
fn other_decoders_read_what_is_written() {
    let directory = std::env::temp_dir().join(format!("sublime-mp3-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("scratch");
    let bytes = fixture("wav", "pcm16-stereo.wav");
    let frames = (bytes.len() - 44) / 4;
    let rates = [Rate::Variable(2.0), Rate::Constant(192)];
    for (index, rate) in rates.into_iter().enumerate() {
        let options = Options {
            rate,
            effort: Effort::Balanced,
        };
        let mp3 = directory.join(format!("{index}.mp3"));
        std::fs::write(&mp3, encode(&bytes, options)).expect("writes");
        let by_lame = directory.join(format!("{index}-lame.raw"));
        let lame = Command::new("lame")
            .args(["--quiet", "--decode", "-t"])
            .arg(&mp3)
            .arg(&by_lame)
            .status();
        if lame.is_ok_and(|status| status.success()) {
            let decoded = std::fs::read(&by_lame).expect("lame's samples");
            assert_eq!(decoded.len() / 4, frames, "lame, {rate:?}");
        }
        let by_ffmpeg = directory.join(format!("{index}-ffmpeg.raw"));
        let ffmpeg = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-i"])
            .arg(&mp3)
            .args(["-f", "s16le"])
            .arg(&by_ffmpeg)
            .status();
        if ffmpeg.is_ok_and(|status| status.success()) {
            let decoded = std::fs::read(&by_ffmpeg).expect("ffmpeg's samples");
            assert_eq!(decoded.len() / 4, frames, "ffmpeg, {rate:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&directory);
}

/// A stereo WAV of 16 bits at 44.1 kHz from the left channel's samples
/// and the right one's level against it.
fn stereo_wav(left: &[f64], right: f64) -> Vec<u8> {
    let length = left.len() as u32 * 4;
    let mut bytes = Vec::with_capacity(left.len() * 4 + 44);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(length + 36).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&44_100u32.to_le_bytes());
    bytes.extend_from_slice(&176_400u32.to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&length.to_le_bytes());
    for sample in left {
        for level in [1.0, right] {
            bytes.extend_from_slice(&((sample * level * 32767.0) as i16).to_le_bytes());
        }
    }
    bytes
}

/// Bursts of noise two milliseconds long, held under about 8 kHz, at
/// places all over a granule: the samples of each and where they start.
fn bursts(count: usize, apart: usize) -> Vec<(usize, Vec<f64>)> {
    const LENGTH: usize = 88;
    let mut seed = 11u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        f64::from(seed >> 16) / 65_536.0 - 0.5
    };
    (1..=count)
        .map(|burst| {
            let raw: Vec<f64> = (0..LENGTH + 3).map(|_| noise()).collect();
            let smooth = raw.windows(4).map(|four| four.iter().sum::<f64>() * 0.6);
            (burst * apart, smooth.collect())
        })
        .collect()
}

/// A burst of noise over tones at a low bitrate keeps its shape and
/// height: the frame's rationing took whole bands of it out, since a
/// burst's lines are all small and a tone's few are large.
#[test]
fn a_burst_over_tones_is_not_rationed_away() {
    const APART: usize = 6 * 1152 + 37;
    let bursts = bursts(48, APART);
    let mut left: Vec<f64> = (0..APART * 50)
        .map(|at| {
            let time = at as f64 / 44_100.0;
            (1..12)
                .map(|harmonic| f64::from(harmonic) * 196.0)
                .map(|hertz| (std::f64::consts::TAU * hertz * time).sin() * 12.0 / hertz)
                .sum()
        })
        .collect();
    let tones = left.clone();
    for (start, burst) in &bursts {
        for (sample, value) in left[*start..].iter_mut().zip(burst) {
            *sample += value;
        }
    }
    let wav = stereo_wav(&left, 0.9);
    for kilobits in [48, 64, 96] {
        let options = Options {
            rate: Rate::Constant(kilobits),
            effort: Effort::Balanced,
        };
        let (decoded, _) = read(AudioFormat::Mp3, &encode(&wav, options));
        for (start, burst) in &bursts {
            let mut alike = 0.0;
            let mut whole = 0.0;
            for (at, value) in (*start..).zip(burst) {
                alike += (f64::from(decoded.ints[at * 2]) / 32_768.0 - tones[at]) * value;
                whole += value * value;
            }
            let height = alike / whole;
            assert!(
                height > 0.6,
                "{kilobits} kbps: the burst at {} of a granule came back {height:.2} high",
                start % 576
            );
        }
    }
}

/// Bursts out of silence, at places all over a granule: little is heard
/// before any. One that fell where a block's last short window ends was
/// left to the block after it, a long one.
#[test]
fn an_attack_between_two_blocks_has_no_echo_before_it() {
    const APART: usize = 7 * 576 + 13;
    let bursts = bursts(45, APART);
    let mut left = vec![0.0; APART * 47];
    for (start, burst) in &bursts {
        left[*start..start + burst.len()].copy_from_slice(burst);
    }
    let wav = stereo_wav(&left, 0.9);
    for kilobits in [48, 64, 128] {
        let options = Options {
            rate: Rate::Constant(kilobits),
            effort: Effort::Balanced,
        };
        let (decoded, _) = read(AudioFormat::Mp3, &encode(&wav, options));
        let energy = |from: usize, to: usize| -> f64 {
            let heard = decoded.ints[from * 2..to * 2].iter();
            heard.map(|sample| f64::from(*sample).powi(2)).sum()
        };
        for (start, burst) in &bursts {
            let before = energy(start - 900, start - 32);
            let level = 10.0 * (before / energy(*start, start + burst.len())).log10();
            assert!(
                level < -13.0,
                "{kilobits} kbps, the burst at {} of a granule: {level:.1} dB before it",
                start % 576
            );
        }
    }
}
