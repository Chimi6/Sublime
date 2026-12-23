//! What stands in for `io::wma` in a build without the wma family: a codec
//! no stream can be set up for. A Windows Media file is still told by its
//! container (`io::asf`), described, and refused by its codec's name.

use std::convert::Infallible;

use crate::audio::AudioError;
use crate::io::asf::{WaveFormat, codec_name};

fn absent(format: Option<WaveFormat<'_>>) -> AudioError {
    let name = format
        .and_then(|format| codec_name(format.tag))
        .unwrap_or("Windows Media Audio");
    AudioError::Unsupported(format!(
        "{name} (WMA) is not decoded in this build: it comes with the wma family"
    ))
}

/// A stream's parameters, which this build never has.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    pub sample_rate: u32,
    pub channels: usize,
    pub block_sizes: usize,
    absent: Infallible,
}

impl Setup {
    pub fn new(format: &WaveFormat<'_>) -> Result<Setup, AudioError> {
        Err(absent(Some(*format)))
    }

    pub fn frame_length(&self) -> usize {
        match self.absent {}
    }

    pub fn samples_in(&self, _packet: &[u8]) -> u64 {
        match self.absent {}
    }

    pub fn lead(&self) -> u64 {
        match self.absent {}
    }
}

/// A decoder, which this build never has.
pub struct Decoder {
    setup: Setup,
}

impl Decoder {
    pub fn new(format: &[u8]) -> Result<Decoder, AudioError> {
        Err(absent(WaveFormat::parse(format)))
    }

    pub fn setup(&self) -> &Setup {
        &self.setup
    }

    pub fn damaged(&self) -> u64 {
        match self.setup.absent {}
    }

    pub fn reset(&mut self, _sample: u64) {
        match self.setup.absent {}
    }

    pub fn decode(&mut self, _bytes: &[u8], _planes: &mut [Vec<f32>]) {
        match self.setup.absent {}
    }
}
