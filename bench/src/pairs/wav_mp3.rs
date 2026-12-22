//! WAV <-> MP3: the crates that decode MP3 (`minimp3`, `symphonia`), and
//! the score an encoder's output is judged by. The reference tools
//! (`lame`, `ffmpeg`, `mpg123`) are run by the pair's script.
//!
//! # The score
//!
//! `score <reference.wav> <decoded.wav>` compares a decoded file with
//! what was encoded, sample for sample (the two must be aligned and of
//! one length, which they are when the decoder cuts the encoder's
//! padding). It prints three numbers:
//!
//! - **NMR**, the noise-to-mask ratio in decibels: how far the coding
//!   noise lies above (positive) or below (negative) what the reference
//!   masks, averaged over bands and frames. Lower is better. It follows
//!   the definitions of ITU-R BS.1387 (PEAQ), basic version: frames of
//!   2048 samples under a Hann window at a listening level where a full
//!   scale sine is 92 dB, the outer and middle ear's weighting, the
//!   difference of the two magnitude spectra as the noise, bands a
//!   quarter of a Bark wide from 80 Hz to 18 kHz, internal noise, level
//!   dependent spreading over frequency, forward masking over time, and
//!   a mask 3 dB under the excitation below 12 Bark and a quarter of a
//!   decibel more for every band above.
//! - **disturbed**, the share of frames in which some band's noise is
//!   more than 1.5 dB over the mask (PEAQ's "relative disturbed frames").
//! - **SNR** and segmental SNR (the mean over 20 ms segments, each
//!   between -10 and 80 dB): the plain waveform measures, which reward
//!   an encoder for spending bits where nobody hears them.
//!
//! This is a proxy written here, not PEAQ: it is one of PEAQ's eleven
//! model variables, without the neural network that maps them to a
//! grade, and it has not been run against PEAQ's conformance data. It
//! is a different model from the encoder's own (other bands, other
//! spreading, other offsets), but it is the same kind of model, so it
//! favours an encoder that shapes its noise by masking, as ours and
//! LAME both do. It says nothing about pre-echo beyond a frame of 43 ms
//! or about stereo imaging. Listening tests are the only real judge.

use std::f64::consts::PI;
use std::fs::File;
use std::io::Read;

use super::wav_flac::{pair, symphonia_to_wav};
use crate::common::run_ours;

pub fn run(mode: &str, args: &[String]) -> Result<(), String> {
    match (mode, args) {
        ("ours-wav-mp3", [input, output]) => run_ours(pair("wav", "mp3")?, input, output),
        ("ours-mp3-wav", [input, output]) => run_ours(pair("mp3", "wav")?, input, output),
        ("minimp3", [input, output]) => minimp3_decode(input, output),
        ("symphonia", [input, output]) => symphonia_to_wav(input, output),
        ("score", [reference, decoded]) => score(reference, decoded),
        ("accuracy", [reference, decoded]) => accuracy(reference, decoded),
        _ => Err("wav-mp3 modes: ours-wav-mp3, ours-mp3-wav, minimp3, symphonia <in> <out>; score, accuracy <reference.wav> <decoded.wav>".to_string()),
    }
}

fn text<E: std::fmt::Display>(error: E) -> String {
    error.to_string()
}

fn minimp3_decode(input: &str, output: &str) -> Result<(), String> {
    let mut bytes = Vec::new();
    File::open(input).map_err(text)?.read_to_end(&mut bytes).map_err(text)?;
    let mut decoder = minimp3::Decoder::new(std::io::Cursor::new(bytes));
    let mut writer: Option<hound::WavWriter<std::io::BufWriter<File>>> = None;
    loop {
        match decoder.next_frame() {
            Ok(frame) => {
                if writer.is_none() {
                    let spec = hound::WavSpec {
                        channels: frame.channels as u16,
                        sample_rate: frame.sample_rate as u32,
                        bits_per_sample: 16,
                        sample_format: hound::SampleFormat::Int,
                    };
                    writer = Some(hound::WavWriter::create(output, spec).map_err(text)?);
                }
                if let Some(writer) = writer.as_mut() {
                    let mut block = writer.get_i16_writer(frame.data.len() as u32);
                    for sample in &frame.data {
                        block.write_sample(*sample);
                    }
                    block.flush().map_err(text)?;
                }
            }
            Err(minimp3::Error::Eof) => break,
            Err(error) => return Err(format!("{error:?}")),
        }
    }
    match writer {
        Some(writer) => writer.finalize().map_err(text),
        None => Err("no frames".to_string()),
    }
}

/// A WAV file's channels, each as samples with full scale at one.
fn channels_of(path: &str) -> Result<(u32, Vec<Vec<f64>>), String> {
    let mut reader = hound::WavReader::open(path).map_err(text)?;
    let spec = reader.spec();
    let count = usize::from(spec.channels);
    let mut channels = vec![Vec::new(); count];
    match spec.sample_format {
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1u64 << (spec.bits_per_sample - 1)) as f64;
            for (index, sample) in reader.samples::<i32>().enumerate() {
                channels[index % count].push(f64::from(sample.map_err(text)?) * scale);
            }
        }
        hound::SampleFormat::Float => {
            for (index, sample) in reader.samples::<f32>().enumerate() {
                channels[index % count].push(f64::from(sample.map_err(text)?));
            }
        }
    }
    Ok((spec.sample_rate, channels))
}

/// An in-place complex Fourier transform of a power-of-two size.
fn fourier(real: &mut [f64], imaginary: &mut [f64]) {
    let size = real.len();
    let bits = size.trailing_zeros();
    for index in 0..size {
        let target = (index as u32).reverse_bits() >> (32 - bits);
        if index < target as usize {
            real.swap(index, target as usize);
            imaginary.swap(index, target as usize);
        }
    }
    let mut span = 1;
    while span < size {
        for offset in 0..span {
            let angle = -PI * offset as f64 / span as f64;
            let (sin, cos) = angle.sin_cos();
            for low in (offset..size).step_by(2 * span) {
                let high = low + span;
                let turned_real = real[high] * cos - imaginary[high] * sin;
                let turned_imaginary = real[high] * sin + imaginary[high] * cos;
                real[high] = real[low] - turned_real;
                imaginary[high] = imaginary[low] - turned_imaginary;
                real[low] += turned_real;
                imaginary[low] += turned_imaginary;
            }
        }
        span *= 2;
    }
}

/// The ear model's fixed parts for one sample rate.
struct Ear {
    size: usize,
    window: Vec<f64>,
    /// The outer and middle ear's weighting of each bin, as power.
    weight: Vec<f64>,
    /// The first bin of each band, and the end.
    edges: Vec<usize>,
    /// Each band's centre in hertz.
    centres: Vec<f64>,
    /// The ear's own noise in each band.
    internal: Vec<f64>,
    /// What forward masking keeps of a band's excitation from one frame
    /// to the next.
    decay: Vec<f64>,
    /// The mask's distance under the excitation, as a power ratio.
    mask: Vec<f64>,
}

const BAND_BARK: f64 = 0.25;

fn bark(hertz: f64) -> f64 {
    7.0 * (hertz / 650.0).asinh()
}

impl Ear {
    fn new(rate: u32) -> Ear {
        let size = match rate {
            0..=12000 => 512,
            12001..=24000 => 1024,
            _ => 2048,
        };
        let rate = f64::from(rate);
        // A full scale sine is 92 dB: the window's and the transform's
        // gain taken out.
        let level = 10f64.powf(92.0 / 20.0) / (0.5 * size as f64 / 2.0);
        let window = (0..size)
            .map(|at| level * 0.5 * (1.0 - (2.0 * PI * at as f64 / (size - 1) as f64).cos()))
            .collect();
        let bins = size / 2;
        let weight = (0..bins)
            .map(|bin| {
                let kilohertz = (bin as f64 * rate / size as f64 / 1000.0).max(0.01);
                let decibels = -0.6 * 3.64 * kilohertz.powf(-0.8)
                    + 6.5 * (-0.6 * (kilohertz - 3.3) * (kilohertz - 3.3)).exp()
                    - 0.001 * kilohertz.powf(3.6);
                10f64.powf(decibels / 10.0)
            })
            .collect();
        let top = 18000f64.min(rate / 2.0 * 0.98);
        let lowest = bark(80.0);
        let count = ((bark(top) - lowest) / BAND_BARK).floor() as usize;
        let hertz_of = |place: f64| 650.0 * (place / 7.0).sinh();
        let mut edges = Vec::new();
        let mut centres = Vec::new();
        for band in 0..=count {
            let hertz = hertz_of(lowest + band as f64 * BAND_BARK);
            edges.push(((hertz * size as f64 / rate).round() as usize).min(bins));
            centres.push(hertz_of(lowest + (band as f64 + 0.5) * BAND_BARK));
        }
        centres.truncate(count);
        let hop_seconds = size as f64 / 2.0 / rate;
        let internal = centres
            .iter()
            .map(|hertz| 10f64.powf(0.4 * 0.364 * (hertz / 1000.0).powf(-0.8)))
            .collect();
        let decay = centres
            .iter()
            .map(|hertz| {
                let seconds = 0.008 + 100.0 / hertz * (0.030 - 0.008);
                (-hertz_seconds(hop_seconds, seconds)).exp()
            })
            .collect();
        let mask = (0..count)
            .map(|band| {
                let place = band as f64 * BAND_BARK;
                let decibels = if place <= 12.0 { 3.0 } else { 0.25 * place };
                10f64.powf(-decibels / 10.0)
            })
            .collect();
        Ear {
            size,
            window,
            weight,
            edges,
            centres,
            internal,
            decay,
            mask,
        }
    }

    fn bands(&self) -> usize {
        self.centres.len()
    }

    /// The weighted magnitude of each bin of the frame at `start`.
    fn magnitudes(&self, samples: &[f64], start: usize, magnitudes: &mut Vec<f64>) {
        let mut real: Vec<f64> = (0..self.size)
            .map(|at| samples.get(start + at).copied().unwrap_or(0.0) * self.window[at])
            .collect();
        let mut imaginary = vec![0.0; self.size];
        fourier(&mut real, &mut imaginary);
        magnitudes.clear();
        for bin in 0..self.size / 2 {
            let power = real[bin] * real[bin] + imaginary[bin] * imaginary[bin];
            magnitudes.push((power * self.weight[bin]).sqrt());
        }
    }

    /// The power in each band, of whatever `power_of` gives a bin.
    fn group(&self, power_of: impl Fn(usize) -> f64, bands: &mut Vec<f64>) {
        bands.clear();
        for pair in self.edges.windows(2) {
            let mut power = 0.0;
            for bin in pair[0]..pair[1].max(pair[0] + 1).min(self.size / 2) {
                power += power_of(bin);
            }
            bands.push(power.max(1e-12));
        }
    }

    /// Spreads a pattern of band powers over frequency as the ear does:
    /// 27 dB a Bark downwards, and upwards a slope that flattens as the
    /// level rises; powers add to the power 0.4.
    fn spread(&self, bands: &[f64], spread: &mut Vec<f64>) {
        let count = bands.len();
        spread.clear();
        spread.resize(count, 0.0);
        let series = |ratio: f64, terms: usize| {
            if terms == 0 {
                0.0
            } else {
                ratio * (1.0 - ratio.powi(terms as i32)) / (1.0 - ratio)
            }
        };
        let down = 10f64.powf(-2.7 * BAND_BARK);
        for (masker, power) in bands.iter().enumerate() {
            let decibels = 10.0 * power.log10();
            let slope = (-24.0 - 230.0 / self.centres[masker] + 0.2 * decibels).min(-4.0);
            let up = 10f64.powf(slope / 10.0 * BAND_BARK);
            // The masker's own pattern holds its power in all.
            let whole = 1.0 + series(down, masker) + series(up, count - 1 - masker);
            let peak = (power / whole).powf(0.4);
            spread[masker] += peak;
            let mut reach = peak;
            let step = down.powf(0.4);
            for target in spread[..masker].iter_mut().rev() {
                reach *= step;
                *target += reach;
            }
            let mut reach = peak;
            let step = up.powf(0.4);
            for target in spread[masker + 1..].iter_mut() {
                reach *= step;
                *target += reach;
            }
        }
        for value in spread.iter_mut() {
            *value = value.powf(2.5);
        }
    }
}

fn hertz_seconds(hop: f64, seconds: f64) -> f64 {
    hop / seconds
}

struct Score {
    /// Sum over frames of the mean noise-to-mask ratio, and the frames.
    ratio: f64,
    frames: usize,
    disturbed: usize,
}

fn score_channel(ear: &Ear, reference: &[f64], decoded: &[f64], score: &mut Score) {
    let hop = ear.size / 2;
    let bands = ear.bands();
    let mut ones = Vec::new();
    let mut others = Vec::new();
    let mut heard = Vec::new();
    let mut noise = Vec::new();
    let mut spread = Vec::new();
    let mut held = vec![0f64; bands];
    let mut start = 0;
    while start + ear.size <= reference.len().min(decoded.len()) {
        ear.magnitudes(reference, start, &mut ones);
        ear.magnitudes(decoded, start, &mut others);
        ear.group(|bin| ones[bin] * ones[bin], &mut heard);
        ear.group(
            |bin| {
                let apart = others[bin] - ones[bin];
                apart * apart
            },
            &mut noise,
        );
        let loud: f64 = heard.iter().sum();
        for (band, power) in heard.iter_mut().enumerate() {
            *power += ear.internal[band];
        }
        ear.spread(&heard, &mut spread);
        let mut ratio = 0.0;
        let mut worst = 0f64;
        for band in 0..bands {
            // Forward masking: the excitation falls no faster than the
            // ear's own decay.
            held[band] = spread[band].max(held[band] * ear.decay[band]);
            let mask = held[band] * ear.mask[band];
            ratio += noise[band] / mask;
            worst = worst.max(noise[band] / mask);
        }
        start += hop;
        // Frames of digital silence say nothing.
        if loud < 1e-3 {
            continue;
        }
        score.ratio += ratio / bands as f64;
        score.frames += 1;
        score.disturbed += usize::from(10.0 * worst.log10() > 1.5);
    }
}

fn waveform(reference: &[Vec<f64>], decoded: &[Vec<f64>], rate: u32) -> (f64, f64) {
    let segment = (rate as usize / 50).max(1);
    let mut signal = 0.0;
    let mut noise = 0.0;
    let mut segments = 0.0;
    let mut count = 0usize;
    for (ones, others) in reference.iter().zip(decoded) {
        let length = ones.len().min(others.len());
        for start in (0..length).step_by(segment) {
            let end = (start + segment).min(length);
            let mut here = 0.0;
            let mut apart = 0.0;
            for at in start..end {
                here += ones[at] * ones[at];
                apart += (ones[at] - others[at]) * (ones[at] - others[at]);
            }
            signal += here;
            noise += apart;
            if here > 1e-7 * (end - start) as f64 {
                let ratio = 10.0 * (here / apart.max(1e-20)).log10();
                segments += ratio.clamp(-10.0, 80.0);
                count += 1;
            }
        }
    }
    let whole = 10.0 * (signal / noise.max(1e-20)).log10();
    (whole, segments / count.max(1) as f64)
}

fn score(reference: &str, decoded: &str) -> Result<(), String> {
    let (rate, ones) = channels_of(reference)?;
    let (other_rate, others) = channels_of(decoded)?;
    if rate != other_rate || ones.len() != others.len() {
        return Err("the two files differ in sample rate or channels".to_string());
    }
    let apart = ones[0].len().abs_diff(others[0].len());
    if apart > 0 {
        eprintln!("warning: the files differ in length by {apart} samples");
    }
    let ear = Ear::new(rate);
    let mut score = Score {
        ratio: 0.0,
        frames: 0,
        disturbed: 0,
    };
    for (one, other) in ones.iter().zip(&others) {
        score_channel(&ear, one, other, &mut score);
    }
    let frames = score.frames.max(1) as f64;
    let ratio = 10.0 * (score.ratio / frames).max(1e-12).log10();
    let (whole, segmental) = waveform(&ones, &others, rate);
    println!(
        "nmr {ratio:.2} disturbed {:.1} snr {whole:.2} segsnr {segmental:.2}",
        100.0 * score.disturbed as f64 / frames
    );
    Ok(())
}

/// How closely two decodings of one stream agree: the root mean square
/// and the largest difference in 16-bit steps, and the bits of accuracy
/// the first is (16 bits when the difference is the rounding's own).
fn accuracy(reference: &str, decoded: &str) -> Result<(), String> {
    let (_, ones) = channels_of(reference)?;
    let (_, others) = channels_of(decoded)?;
    let mut squares = 0.0;
    let mut worst = 0f64;
    let mut count = 0usize;
    for (one, other) in ones.iter().zip(&others) {
        for (left, right) in one.iter().zip(other) {
            let apart = (left - right).abs() * 32768.0;
            squares += apart * apart;
            worst = worst.max(apart);
            count += 1;
        }
    }
    let rms = (squares / count.max(1) as f64).sqrt();
    let bits = if rms > 0.0 { 15.0 - rms.log2() - 0.5 * 12f64.log2() + 1.0 } else { 24.0 };
    println!(
        "rms {rms:.4} worst {worst:.0} bits {bits:.1} samples {count} lengths {} {}",
        ones[0].len(),
        others[0].len()
    );
    Ok(())
}
