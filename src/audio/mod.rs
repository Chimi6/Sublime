//! The audio hub: PCM samples every audio format reads into and writes
//! from. A reader hands a sink the stream's shape (`Spec`) and what it
//! carries beside the samples (`Metadata`), then the samples a block of
//! whole frames at a time, so a file of any length converts in the memory
//! of one block. Samples are interleaved: a frame is one sample for each
//! channel, in the file's channel order.
//!
//! Integers travel as `i32`, sign-extended and right-justified at the
//! spec's bit depth (a 16-bit sample is -32768 to 32767, whatever the
//! container was); floats travel as they are, so a float file's bits
//! survive. Nothing is resampled or mixed here: an adapter between a
//! reader and a writer (`fit::Fitted`) changes the sample format only
//! where the target cannot hold the source's, and says what that cost.

pub mod checked;
pub mod fit;
pub mod metadata;
pub mod pcm;
pub mod source;

use std::fmt;
use std::io;

pub use metadata::{Metadata, Picture, Tag, TagKey};
pub use source::Source;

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

/// Which speaker each channel feeds, as the bit mask WAV's extensible
/// header defines (`dwChannelMask`; channels come in the order of their
/// bits). Zero when the file does not say: the channel count alone then
/// implies the usual assignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Layout(pub u32);

impl Layout {
    pub const UNSPECIFIED: Layout = Layout(0);
    pub const FRONT_LEFT: u32 = 0x1;
    pub const FRONT_RIGHT: u32 = 0x2;
    pub const FRONT_CENTER: u32 = 0x4;
    pub const LOW_FREQUENCY: u32 = 0x8;
    pub const BACK_LEFT: u32 = 0x10;
    pub const BACK_RIGHT: u32 = 0x20;
    pub const BACK_CENTER: u32 = 0x100;
    pub const SIDE_LEFT: u32 = 0x200;
    pub const SIDE_RIGHT: u32 = 0x400;

    /// The assignment a channel count implies when nothing says
    /// otherwise: FLAC's fixed assignments, which are also what a WAV
    /// writer puts in an extensible header. Zero past eight channels.
    pub fn implied(channels: u16) -> Layout {
        let mask = match channels {
            1 => Layout::FRONT_CENTER,
            2 => 0x3,
            3 => 0x7,
            4 => 0x33,
            5 => 0x37,
            6 => 0x3F,
            7 => 0x70F,
            8 => 0x63F,
            _ => 0,
        };
        Layout(mask)
    }

    pub fn is_specified(self) -> bool {
        self.0 != 0
    }

    /// Whether the layout says more than the channel count does.
    pub fn differs_from_implied(self, channels: u16) -> bool {
        self.is_specified() && self != Layout::implied(channels)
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

/// What a reader, an adapter or a writer has to say about a conversion
/// beside its result: what it tolerated, and what could not be carried.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notes {
    pub warnings: Vec<String>,
    pub losses: Vec<String>,
}

impl Notes {
    pub fn warn(&mut self, message: impl Into<String>) {
        let message = message.into();
        if !self.warnings.contains(&message) {
            self.warnings.push(message);
        }
    }

    pub fn lose(&mut self, message: impl Into<String>) {
        let message = message.into();
        if !self.losses.contains(&message) {
            self.losses.push(message);
        }
    }

    pub fn append(&mut self, other: Notes) {
        for warning in other.warnings {
            self.warn(warning);
        }
        for loss in other.losses {
            self.lose(loss);
        }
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

/// What goes wrong reading an audio file: the file, a feature of its
/// format there is no reader for yet, or the sink or source.
#[derive(Debug)]
pub enum AudioError {
    Io(io::Error),
    Malformed(String),
    Unsupported(String),
}

impl AudioError {
    #[cold]
    #[inline(never)]
    pub fn malformed(message: impl Into<String>) -> AudioError {
        AudioError::Malformed(message.into())
    }

    #[cold]
    #[inline(never)]
    pub fn unsupported(message: impl Into<String>) -> AudioError {
        AudioError::Unsupported(message.into())
    }
}

impl fmt::Display for AudioError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::Io(error) => write!(formatter, "{error}"),
            AudioError::Malformed(message) | AudioError::Unsupported(message) => {
                formatter.write_str(message)
            }
        }
    }
}

impl std::error::Error for AudioError {}

impl From<io::Error> for AudioError {
    fn from(error: io::Error) -> AudioError {
        // A source that ends inside a structure is the file's fault.
        if error.kind() == io::ErrorKind::UnexpectedEof {
            return AudioError::malformed("the file ends before its audio does");
        }
        AudioError::Io(error)
    }
}

/// An error a sink raises for a stream its format cannot hold: the
/// converter reports it as unsupported, not as a failed write.
#[cold]
#[inline(never)]
pub fn cannot_hold(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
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
