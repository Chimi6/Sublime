//! WAV <-> AIFF against the Rust crates at hand. `hound` reads and writes
//! WAV only and no crate writes AIFF, so the crate reference for
//! WAV -> AIFF is hound reading the WAV and writing it again as a WAV: the
//! same samples through the conventional crate, without the byte swap.
//! AIFF -> WAV is `symphonia` reading the AIFF into hound. The reference
//! tools (`sox`, `ffmpeg`) are run by the pair's script.

use crate::common::run_ours;
use crate::pairs::wav_flac::{pair, symphonia_to_wav};

pub fn run(mode: &str, args: &[String]) -> Result<(), String> {
    match (mode, args) {
        ("ours-wav-aiff", [input, output]) => run_ours(pair("wav", "aiff")?, input, output),
        ("ours-aiff-wav", [input, output]) => run_ours(pair("aiff", "wav")?, input, output),
        ("hound-copy", [input, output]) => hound_copy(input, output),
        ("symphonia", [input, output]) => symphonia_to_wav(input, output),
        _ => Err("wav-aiff modes: ours-wav-aiff, ours-aiff-wav, hound-copy, symphonia <in> <out>".to_string()),
    }
}

fn hound_copy(input: &str, output: &str) -> Result<(), String> {
    let mut reader = hound::WavReader::open(input).map_err(|error| error.to_string())?;
    let mut writer = hound::WavWriter::create(output, reader.spec()).map_err(|error| error.to_string())?;
    for sample in reader.samples::<i32>() {
        let sample = sample.map_err(|error| error.to_string())?;
        writer.write_sample(sample).map_err(|error| error.to_string())?;
    }
    writer.finalize().map_err(|error| error.to_string())
}
