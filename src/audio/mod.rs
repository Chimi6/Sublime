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
//!
//! The media family shares part of this module, and a build with `media`
//! and without `audio` has that part alone: what a file carries beside
//! its samples (`metadata`), where its bytes come from (`source`), the
//! speaker `Layout` a Vorbis comment may state, and what a reader has to
//! say (`Notes`, `AudioError`, `cannot_hold`). The samples themselves
//! (`samples`: `Spec`, `Block`, `AudioSink`, `Collect`), the adapters
//! (`checked`, `fit`) and the PCM packing (`pcm`) are the audio family's.

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod checked;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod decode;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod fit;
pub mod metadata;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod pcm;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod samples;
pub mod source;
pub mod window;

use std::fmt;
use std::io;

pub use metadata::{Metadata, Picture, Tag, TagKey};
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use samples::{
    AudioSink, BLOCK_FRAMES, Block, Collect, MAX_BLOCK_SAMPLES, MAX_CHANNELS, SampleFormat, Spec,
};
pub use source::Source;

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

/// What a reader, an adapter or a writer has to say about a conversion
/// beside its result: what it tolerated, and what could not be carried.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notes {
    pub warnings: Vec<String>,
    pub losses: Vec<String>,
    /// How the work was done, with nothing known to be wrong: for the
    /// debug log.
    pub remarks: Vec<String>,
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
        self.remarks.extend(other.remarks);
    }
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
    #[cold]
    #[inline(never)]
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
