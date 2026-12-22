//! The samples half of the audio hub: a stream's shape (`Spec`), its
//! samples a block at a time (`Block`), and where they go (`AudioSink`).
//! Only a build with the audio family has it; `audio`'s own items are
//! what the containers share (see `src/audio/mod.rs`).

use std::fmt;
use std::io;

use super::{Layout, Metadata, Notes};

/// The most channels a stream may have: WAV's field is 16 bits, but a
/// frame is allocated whole many times over, and nothing real passes 64.
pub const MAX_CHANNELS: u16 = 255;

/// The frames a reader aims to put in one block. A sink takes any size.
pub const BLOCK_FRAMES: usize = 4096;

/// The most samples (frames times channels) one block may hold: what a
/// sink may be asked to buffer at once.
pub const MAX_BLOCK_SAMPLES: usize = 1 << 22;

/// How one sample is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    /// A signed integer of 1 to 32 bits.
    Int(u8),
    /// IEEE 754 single precision, full scale at 1.0.
    Float32,
    /// IEEE 754 double precision, full scale at 1.0.
    Float64,
}

impl SampleFormat {
    /// The bits of one sample.
    pub fn bits(self) -> u32 {
        match self {
            SampleFormat::Int(bits) => u32::from(bits),
            SampleFormat::Float32 => 32,
            SampleFormat::Float64 => 64,
        }
    }

    /// The whole bytes a sample takes in a byte-aligned container.
    pub fn bytes(self) -> usize {
        self.bits().div_ceil(8) as usize
    }

    pub fn is_float(self) -> bool {
        !matches!(self, SampleFormat::Int(_))
    }
}

impl fmt::Display for SampleFormat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SampleFormat::Int(bits) => write!(formatter, "{bits}-bit integer"),
            SampleFormat::Float32 => formatter.write_str("32-bit float"),
            SampleFormat::Float64 => formatter.write_str("64-bit float"),
        }
    }
}

/// The shape of a stream: settled before the first sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    pub channels: u16,
    /// Frames a second.
    pub sample_rate: u32,
    pub format: SampleFormat,
    pub layout: Layout,
    /// The frames to come, when the source knows (a stream of unknown
    /// length does not). A sink told a count gets exactly that many.
    pub frames: Option<u64>,
}

impl Spec {
    /// The bytes a frame takes in a byte-aligned container.
    pub fn frame_bytes(&self) -> usize {
        usize::from(self.channels) * self.format.bytes()
    }
}

/// Some whole frames of interleaved samples, in the spec's format.
#[derive(Debug, Clone, Copy)]
pub enum Block<'a> {
    Int(&'a [i32]),
    Float32(&'a [f32]),
    Float64(&'a [f64]),
}

impl Block<'_> {
    /// The samples in the block (frames times channels).
    pub fn samples(&self) -> usize {
        match self {
            Block::Int(samples) => samples.len(),
            Block::Float32(samples) => samples.len(),
            Block::Float64(samples) => samples.len(),
        }
    }

    /// Whether the block is in `format`'s representation.
    pub fn is(&self, format: SampleFormat) -> bool {
        matches!(
            (self, format),
            (Block::Int(_), SampleFormat::Int(_))
                | (Block::Float32(_), SampleFormat::Float32)
                | (Block::Float64(_), SampleFormat::Float64)
        )
    }
}

/// Where audio goes as it is read: `start` once, then `block` with whole
/// frames until the stream is over, then `finish`. A writer is a sink; so
/// are the adapters between a reader and a writer.
pub trait AudioSink {
    /// The sample format the sink will store a stream of `spec` in: the
    /// spec's own unless the target cannot hold it. `fit::Fitted` asks
    /// before `start` and converts the samples when the answer differs.
    fn holds(&self, spec: &Spec) -> SampleFormat {
        spec.format
    }

    /// The stream's shape and everything it carries beside samples.
    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()>;

    /// Whole frames, interleaved, in the format `start` was given.
    fn block(&mut self, block: Block<'_>) -> io::Result<()>;

    /// The stream is over: every frame has been given.
    fn finish(&mut self) -> io::Result<()>;

    /// Adds what the sink tolerated and what it could not hold to
    /// `notes`; asked once, after `finish`.
    fn notes(&mut self, _notes: &mut Notes) {}
}

/// A sink that keeps everything: the whole-file readers of tests and of
/// callers that want the samples in memory.
#[derive(Debug, Default)]
pub struct Collect {
    pub spec: Option<Spec>,
    pub metadata: Metadata,
    pub ints: Vec<i32>,
    pub floats: Vec<f32>,
    pub doubles: Vec<f64>,
    pub finished: bool,
}

impl AudioSink for Collect {
    fn start(&mut self, spec: &Spec, metadata: &Metadata) -> io::Result<()> {
        self.spec = Some(*spec);
        self.metadata = metadata.clone();
        Ok(())
    }

    fn block(&mut self, block: Block<'_>) -> io::Result<()> {
        match block {
            Block::Int(samples) => self.ints.extend_from_slice(samples),
            Block::Float32(samples) => self.floats.extend_from_slice(samples),
            Block::Float64(samples) => self.doubles.extend_from_slice(samples),
        }
        Ok(())
    }

    fn finish(&mut self) -> io::Result<()> {
        self.finished = true;
        Ok(())
    }
}
