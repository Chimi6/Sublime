//! What stands in for `converters::audio` in a build without the audio
//! family: what the WebAssembly module's `encode_audio` asks, which finds
//! no audio format, so samples are refused as not in this build before
//! anything is encoded.

use std::io::Write;

use crate::converter::{ConvertError, Fidelity};
use crate::event::Context;
use crate::format::Format;

/// Samples a caller holds, with no file around them.
pub enum Samples<'a> {
    /// Interleaved 16-bit integers.
    Int16(&'a [i16]),
    /// Interleaved floats, full scale at one.
    Float32(&'a [f32]),
    /// Floats a channel after another.
    Planar32(&'a [f32]),
}

/// Whether an audio codec reads or writes `format`: none does here.
pub fn is_audio_format(_format: &'static Format) -> bool {
    false
}

/// Writes samples as `to`, which this build cannot.
pub fn encode_samples(
    to: &'static Format,
    _sample_rate: u32,
    _channels: u16,
    _samples: &Samples<'_>,
    _output: &mut dyn Write,
    _context: &mut Context<'_>,
) -> Result<Fidelity, ConvertError> {
    Err(ConvertError::Unsupported(
        crate::families::not_in_build_message(to),
    ))
}

/// `encode_samples`, telling a progress callback: which this build has
/// nothing to tell of.
pub fn encode_samples_reporting(
    to: &'static Format,
    sample_rate: u32,
    channels: u16,
    samples: &Samples<'_>,
    output: &mut dyn Write,
    context: &mut Context<'_>,
    _progress: &mut dyn FnMut(f64),
) -> Result<Fidelity, ConvertError> {
    encode_samples(to, sample_rate, channels, samples, output, context)
}
