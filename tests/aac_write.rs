//! The AAC encoder: what it writes, as an ADTS stream or an M4A file,
//! is read back by our decoder (and by ffmpeg's, where it is installed,
//! without a warning) as long as what went in and close to it; an M4A
//! file's edit list cuts the priming and the padding to the sample; the
//! inputs at the edges (silence, a full-scale square, nothing at all,
//! a sample, not a number) code; what AAC cannot hold is refused.

#![cfg(any(feature = "audio", not(feature = "trimmed")))]

use std::io::Cursor;
use std::process::Command;

use sublime::audio::{Collect, Source};
use sublime::converter::{ConvertError, ConvertOptions};
use sublime::converters::audio::{AudioFormat, Samples, encode_samples, read_audio};
use sublime::event::{CollectingSink, Context, amend_bytes};
use sublime::format::{Effort, Format, formats};

/// `frames` of a sound in each of `channels`: a chord of tones that
/// differs by channel, a little noise, and a click each second.
fn sound(frames: usize, channels: usize, rate: u32) -> Vec<f32> {
    let mut seed = 7u32;
    let mut samples = Vec::with_capacity(frames * channels);
    for frame in 0..frames {
        let time = frame as f32 / rate as f32;
        for channel in 0..channels {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let noise = (seed >> 16) as f32 / 65_536.0 - 0.5;
            // A 5.1 stream's fourth channel is the low-frequency one.
            let base = if channels == 6 && channel == 3 {
                50.0
            } else {
                220.0 * (1.0 + channel as f32 * 0.37)
            };
            let mut value = 0.0;
            for harmonic in 1..5 {
                let frequency = base * harmonic as f32;
                if frequency < rate as f32 / 2.2 {
                    value +=
                        (std::f32::consts::TAU * frequency * time).sin() * 0.3 / harmonic as f32;
                }
            }
            let click = if frame % rate as usize == rate as usize / 2 {
                0.5
            } else {
                0.0
            };
            samples.push(value + noise * 0.02 + click);
        }
    }
    samples
}

fn options(quality: Option<u8>, bitrate: Option<u32>, effort: Effort) -> ConvertOptions {
    ConvertOptions {
        quality,
        bitrate,
        effort: Some(effort),
        dither: None,
        ..ConvertOptions::default()
    }
}

/// Encodes interleaved float samples as `format`, amendments applied.
fn encode(
    format: &'static Format,
    rate: u32,
    channels: u16,
    samples: &[f32],
    options: &ConvertOptions,
) -> Result<Vec<u8>, ConvertError> {
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, options);
    let mut output = Vec::new();
    encode_samples(
        format,
        rate,
        channels,
        &Samples::Float32(samples),
        &mut output,
        &mut context,
    )?;
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    Ok(output)
}

fn decode_adts(bytes: &[u8]) -> Collect {
    let mut collect = Collect::default();
    let mut cursor = Cursor::new(bytes);
    let mut source = Source::seekable(&mut cursor);
    read_audio(AudioFormat::Aac, &mut source, &mut collect).expect("our decoder reads it");
    collect
}

#[cfg(any(feature = "media", not(feature = "trimmed")))]
fn decode_m4a(bytes: &[u8]) -> Collect {
    let mut collect = Collect::default();
    let mut source: &[u8] = bytes;
    sublime::converters::m4a::read_m4a(&mut source, None, &mut collect)
        .expect("our decoder reads it");
    assert!(collect.finished);
    collect
}

/// The signal-to-noise ratio of `decoded` (16-bit) against `original`
/// (full scale at one) from `skip` frames into the decoded samples.
fn signal_to_noise(original: &[f32], decoded: &[i32], channels: usize, skip: usize) -> f64 {
    let mut signal = 0.0f64;
    let mut noise = 0.0f64;
    let decoded = decoded.get(skip * channels..).unwrap_or_default();
    for (one, other) in original.iter().zip(decoded) {
        let one = f64::from(*one).clamp(-1.0, 1.0) * 32768.0;
        let apart = one - f64::from(*other);
        signal += one * one;
        noise += apart * apart;
    }
    10.0 * (signal / noise.max(1e-9)).log10()
}

/// Of every setting, what comes back is as long as what went in (an
/// M4A file's) or that and the priming and padding (an ADTS stream's),
/// and close to it.
#[test]
fn what_is_encoded_decodes_close_to_what_went_in() {
    let settings = [
        (Some(80), None, Effort::Balanced, 14.0),
        (Some(30), None, Effort::Fast, 8.0),
        (Some(100), None, Effort::Max, 18.0),
        (None, Some(48), Effort::Balanced, 8.0),
        (None, Some(96), Effort::Fast, 10.0),
    ];
    for (rate, channels) in [(44_100u32, 2u16), (48_000, 1), (22_050, 2), (96_000, 2)] {
        let frames = rate as usize + 123;
        let samples = sound(frames, usize::from(channels), rate);
        for (quality, bitrate, effort, least) in settings {
            let options = options(
                quality,
                bitrate.map(|bits| bits * u32::from(channels)),
                effort,
            );
            let label =
                format!("{rate} Hz, {channels} channels, {quality:?} {bitrate:?} {effort:?}");
            let adts = encode(&formats::AAC, rate, channels, &samples, &options).expect("encodes");
            let decoded = decode_adts(&adts);
            let spec = decoded.spec.expect("a stream");
            assert_eq!(spec.sample_rate, rate, "{label}");
            assert_eq!(spec.channels, channels, "{label}");
            let blocks = (frames + 1024).div_ceil(1024);
            assert_eq!(
                decoded.ints.len(),
                blocks * 1024 * usize::from(channels),
                "{label}"
            );
            let ratio = signal_to_noise(&samples, &decoded.ints, usize::from(channels), 1024);
            assert!(ratio > least, "{label}: {ratio:.1} dB");
            #[cfg(any(feature = "media", not(feature = "trimmed")))]
            {
                let m4a =
                    encode(&formats::M4A, rate, channels, &samples, &options).expect("encodes");
                let decoded = decode_m4a(&m4a);
                assert_eq!(
                    decoded.ints.len(),
                    samples.len(),
                    "{label}: the length in M4A"
                );
                let ratio = signal_to_noise(&samples, &decoded.ints, usize::from(channels), 0);
                assert!(ratio > least, "{label}: {ratio:.1} dB in M4A");
            }
        }
    }
}

/// Clicks of a millisecond, the right channel's lower than the left's,
/// over silence and over tones, at places all over a block: each comes
/// back at most of its height. They were lost where a click reached a
/// little way into the short window beside its own: that window, coded
/// as finely as the silence it was grouped with, took the frame's bits.
#[test]
fn a_click_keeps_its_height_wherever_it_falls() {
    const CLICKS: usize = 64;
    const APART: usize = 5 * 1024 + 16;
    const LENGTH: usize = 44;
    const HEIGHT: f32 = 0.6;
    let frames = (CLICKS + 1) * APART;
    let settings = [
        (0.0f32, 0.9f32, 96, Effort::Balanced),
        (0.0, 0.5, 96, Effort::Balanced),
        (0.0, 0.5, 128, Effort::Fast),
        (0.1, 0.0, 64, Effort::Balanced),
        (0.1, 0.0, 96, Effort::Fast),
    ];
    for (tones, right, bitrate, effort) in settings {
        let mut samples: Vec<f32> = sound(frames, 2, 44_100)
            .iter()
            .map(|sample| sample * tones)
            .collect();
        let starts = (1..=CLICKS).map(|click| click * APART);
        for frame in starts.clone().flat_map(|start| start..start + LENGTH) {
            samples[frame * 2] += HEIGHT;
            samples[frame * 2 + 1] += HEIGHT * right;
        }
        let options = options(None, Some(bitrate), effort);
        let bytes = encode(&formats::AAC, 44_100, 2, &samples, &options).expect("it encodes");
        let decoded = decode_adts(&bytes).ints;
        for start in starts {
            for (channel, share) in [(0, 1.0), (1, right)] {
                // The mean over the click of what is not the tones'.
                let mean: f32 = (start..start + LENGTH)
                    .map(|frame| {
                        let click = HEIGHT * share;
                        let tone = samples[frame * 2 + channel] - click;
                        let heard = decoded[(frame + 1024) * 2 + channel] as f32 / 32_768.0;
                        heard - tone
                    })
                    .sum::<f32>()
                    / LENGTH as f32;
                assert!(
                    mean >= 0.7 * HEIGHT * share - 0.03,
                    "channel {channel}, right {right}, tones {tones}, {bitrate} kbps, {effort:?}: \
                     the click at {start} came back {mean} high of {}",
                    HEIGHT * share
                );
            }
        }
    }
}

/// Bursts of noise a millisecond long out of silence, one at every other
/// place of the stretch between two blocks (512 to 576 samples into a
/// frame), where the slope of a long block before the short one reached
/// over them: nothing is heard before any of them but within the reach
/// of a short window.
#[test]
fn an_attack_between_two_blocks_has_no_echo_before_it() {
    const BURSTS: usize = 40;
    const APART: usize = 6 * 1024 + 2;
    const LENGTH: usize = 44;
    const FIRST: usize = 2 * 1024 + 504;
    let frames = (BURSTS + 1) * APART;
    let starts = (0..BURSTS).map(|burst| FIRST + burst * APART);
    let mut seed = 11u32;
    let mut samples = vec![0.0f32; frames];
    for sample in starts.clone().flat_map(|start| start..start + LENGTH) {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        samples[sample] = (seed >> 16) as f32 / 65_536.0 - 0.5;
    }
    for bitrate in [48, 64, 128] {
        let options = options(None, Some(bitrate), Effort::Balanced);
        let bytes = encode(&formats::AAC, 44_100, 1, &samples, &options).expect("it encodes");
        let decoded = decode_adts(&bytes).ints;
        let energy = |from: usize, to: usize| -> f64 {
            let heard = decoded[from + 1024..to + 1024].iter();
            heard
                .map(|sample| (f64::from(*sample) / 32_768.0).powi(2))
                .sum()
        };
        for start in starts.clone() {
            let before = energy(start - 1000, start - 256);
            let burst = energy(start, start + LENGTH);
            let level = 10.0 * (before / burst).max(1e-12).log10();
            assert!(
                level < -60.0,
                "{bitrate} kbps, the burst at {} of a frame: {level:.1} dB before it",
                start % 1024
            );
        }
    }
}

/// A constant rate is the rate asked for, through the reservoir.
#[test]
fn a_constant_rate_holds_its_rate() {
    let rate = 44_100;
    let frames = rate as usize * 8;
    let samples = sound(frames, 2, rate);
    for kilobits in [96u32, 128, 256] {
        let options = options(None, Some(kilobits), Effort::Balanced);
        let adts = encode(&formats::AAC, rate, 2, &samples, &options).expect("encodes");
        let blocks = (frames + 1024).div_ceil(1024);
        let payload = (adts.len() - 7 * blocks) as f64 * 8.0;
        let seconds = (blocks * 1024) as f64 / f64::from(rate);
        let measured = payload / seconds / 1000.0;
        let wanted = f64::from(kilobits);
        assert!(
            (measured - wanted).abs() < wanted * 0.02,
            "{kilobits}: {measured:.1} kbps"
        );
    }
}

/// Silence decodes to silence; a full-scale square, nothing at all and
/// lengths around a frame code and come back as long as they went in.
#[cfg(any(feature = "media", not(feature = "trimmed")))]
#[test]
fn the_edges_code() {
    let rate = 44_100;
    let options = options(None, None, Effort::Balanced);
    let silence = vec![0.0f32; 2 * 10_000];
    let decoded = decode_m4a(&encode(&formats::M4A, rate, 2, &silence, &options).expect("encodes"));
    assert_eq!(decoded.ints.len(), silence.len());
    assert!(
        decoded.ints.iter().all(|sample| *sample == 0),
        "silence is silence"
    );
    let square: Vec<f32> = (0..2 * 30_000)
        .map(|index| if (index / 2 / 50) % 2 == 0 { 1.0 } else { -1.0 })
        .collect();
    let decoded = decode_m4a(&encode(&formats::M4A, rate, 2, &square, &options).expect("encodes"));
    assert_eq!(decoded.ints.len(), square.len());
    let ratio = signal_to_noise(&square, &decoded.ints, 2, 0);
    assert!(ratio > 10.0, "the square: {ratio:.1} dB");
    for frames in [0usize, 1, 2, 1023, 1024, 1025, 2047, 2049] {
        let samples = sound(frames, 1, rate);
        let m4a = encode(&formats::M4A, rate, 1, &samples, &options).expect("encodes");
        let decoded = decode_m4a(&m4a);
        assert_eq!(decoded.ints.len(), frames, "{frames} frames");
        let adts = encode(&formats::AAC, rate, 1, &samples, &options).expect("encodes");
        let decoded = decode_adts(&adts);
        assert_eq!(
            decoded.ints.len(),
            (frames + 1024).div_ceil(1024) * 1024,
            "{frames} frames"
        );
    }
    // Far past full scale codes (clipped by the decoder), and what is
    // not a number is silence.
    let loud: Vec<f32> = sound(5000, 2, rate)
        .iter()
        .map(|sample| sample * 1.0e30)
        .collect();
    let decoded = decode_m4a(&encode(&formats::M4A, rate, 2, &loud, &options).expect("encodes"));
    assert_eq!(decoded.ints.len(), loud.len());
    let mut broken = sound(5000, 2, rate);
    for (index, sample) in broken.iter_mut().enumerate().step_by(7) {
        *sample = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY][index % 3];
    }
    let decoded = decode_m4a(&encode(&formats::M4A, rate, 2, &broken, &options).expect("encodes"));
    assert_eq!(decoded.ints.len(), broken.len());
}

/// Each of 5.1's channels comes back in its place.
#[test]
fn surround_keeps_each_channel_in_its_place() {
    let rate = 48_000;
    let channels = 6usize;
    let frames = rate as usize * 2;
    let samples = sound(frames, channels, rate);
    let options = options(Some(90), None, Effort::Balanced);
    let adts = encode(&formats::AAC, rate, channels as u16, &samples, &options).expect("encodes");
    let decoded = decode_adts(&adts);
    assert_eq!(decoded.spec.expect("a stream").channels, 6);
    for channel in 0..channels {
        let own: Vec<f32> = samples
            .iter()
            .skip(channel)
            .step_by(channels)
            .copied()
            .collect();
        let back: Vec<i32> = decoded
            .ints
            .iter()
            .skip(channel)
            .step_by(channels)
            .copied()
            .collect();
        let ratio = signal_to_noise(&own, &back, 1, 1024);
        assert!(ratio > 10.0, "channel {channel}: {ratio:.1} dB");
    }
}

/// What AAC cannot hold is refused by name.
#[test]
fn what_aac_cannot_hold_is_refused() {
    let options = options(None, None, Effort::Balanced);
    let samples = sound(100, 7, 44_100);
    let refused = encode(&formats::AAC, 44_100, 7, &samples, &options).expect_err("seven channels");
    assert!(refused.to_string().contains("channels"), "{refused}");
    let samples = sound(100, 2, 44_000);
    let refused = encode(&formats::AAC, 44_000, 2, &samples, &options).expect_err("44 kHz");
    assert!(refused.to_string().contains("44000"), "{refused}");
    let low = ConvertOptions {
        bitrate: Some(2),
        ..ConvertOptions::default()
    };
    let samples = sound(100, 2, 44_100);
    let refused = encode(&formats::AAC, 44_100, 2, &samples, &low).expect_err("2 kbps");
    assert!(refused.to_string().contains("kbps"), "{refused}");
}

/// A tagged source encoded into ADTS starts with a frame, its tags
/// dropped and said as a loss (some players, Firefox's, refuse an ADTS
/// stream behind an ID3 tag); `adts_tags` writes them ahead.
#[test]
fn adts_is_written_without_tags_unless_asked() {
    use sublime::converter::Input;
    use sublime::event::Event;
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/mp3/lame/tagged.mp3"
    ))
    .expect("fixture");
    let known = sublime::registry::all_formats();
    let plan = sublime::registry::plan(&formats::MP3, &formats::AAC, &Default::default(), false)
        .expect("a plan");
    assert!(!known.is_empty());
    let [hop] = plan.hops.as_slice() else {
        panic!("mp3 -> aac is one pair");
    };
    let run = |options: &ConvertOptions| {
        let mut sink = CollectingSink::new();
        let mut context = Context::new(&mut sink, options);
        let mut output = Vec::new();
        let mut cursor = Cursor::new(bytes.clone());
        hop.converter
            .convert(Input::Rewindable(&mut cursor), &mut output, &mut context)
            .expect("converts");
        let losses: Vec<String> = sink
            .events()
            .iter()
            .filter_map(|event| match event {
                Event::LossDetected { description, .. } => Some(description.clone()),
                _ => None,
            })
            .collect();
        (output, losses)
    };
    let (plain, losses) = run(&ConvertOptions::default());
    assert_eq!(&plain[..2], &[0xFF, 0xF1], "a frame first");
    assert!(
        losses
            .iter()
            .any(|loss| loss == sublime::io::aacenc::TAGS_DROPPED),
        "{losses:?}"
    );
    let asked = ConvertOptions {
        adts_tags: true,
        ..ConvertOptions::default()
    };
    let (tagged, losses) = run(&asked);
    assert!(tagged.starts_with(b"ID3"));
    assert!(
        !losses
            .iter()
            .any(|loss| loss.contains("ADTS stream has no place"))
    );
    let tag = sublime::io::id3::tag_length(&tagged).expect("a tag");
    assert_eq!(&tagged[tag..], &plain[..]);
}

/// ffmpeg, where it is installed, reads both forms without a word, and
/// cuts an M4A file's priming as its edit list says.
#[test]
fn ffmpeg_reads_what_is_written() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        return;
    }
    let directory = std::env::temp_dir().join(format!("sublime-aac-write-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("a scratch directory");
    let rate = 44_100;
    let frames = rate as usize * 2 + 77;
    let samples = sound(frames, 2, rate);
    let settings = [
        options(Some(80), None, Effort::Balanced),
        options(None, Some(128), Effort::Fast),
        options(Some(20), None, Effort::Max),
    ];
    let mut kinds: Vec<(&'static Format, &str)> = vec![(&formats::AAC, "aac")];
    if cfg!(any(feature = "media", not(feature = "trimmed"))) {
        kinds.push((&formats::M4A, "m4a"));
    }
    for (index, options) in settings.iter().enumerate() {
        for (format, extension) in &kinds {
            let bytes = encode(format, rate, 2, &samples, options).expect("encodes");
            let path = directory.join(format!("{index}.{extension}"));
            std::fs::write(&path, bytes).expect("writes");
            let output = Command::new("ffmpeg")
                .args(["-nostdin", "-v", "warning", "-i"])
                .arg(&path)
                .args(["-f", "s16le", "-"])
                .output()
                .expect("ffmpeg runs");
            let said = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{extension} {index}: {said}");
            // An ADTS stream says nothing of its length; ffmpeg says
            // so when it guesses one.
            let warnings: Vec<&str> = said
                .lines()
                .filter(|line| !line.contains("Estimating duration from bitrate"))
                .collect();
            assert!(warnings.is_empty(), "{extension} {index}: {said}");
            let decoded: Vec<i32> = output
                .stdout
                .chunks_exact(2)
                .map(|pair| i32::from(i16::from_le_bytes([pair[0], pair[1]])))
                .collect();
            let skip = if *extension == "m4a" { 0 } else { 1024 };
            // ffmpeg keeps the padding at the end, and cuts the priming.
            assert!(decoded.len() >= (frames + skip) * 2, "{extension} {index}");
            assert!(
                decoded.len() < (frames + skip + 1024) * 2,
                "{extension} {index}"
            );
            let ratio = signal_to_noise(&samples, &decoded, 2, skip);
            assert!(ratio > 8.0, "{extension} {index}: {ratio:.1} dB");
        }
    }
    let _ = std::fs::remove_dir_all(&directory);
}
