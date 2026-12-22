//! What the audio pairs and the container pairs share of the converter
//! layer: a converter's file input as the seekable source their readers
//! take, and a reader's error as a conversion's. Here, and not in
//! `converters::audio`, so that a build with the containers and no audio
//! codec has it.

use std::io::Read;

use crate::audio::AudioError;
use crate::audio::source::Seekable;
use crate::converter::{ConvertError, Location, RewindableRead};

/// A converter's file input as the hub's seekable source.
pub(crate) struct File<'a>(pub(crate) &'a mut dyn RewindableRead);

impl Read for File<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buffer)
    }
}

impl Seekable for File<'_> {
    fn seek_to(&mut self, position: u64) -> std::io::Result<()> {
        self.0.seek_to(position)
    }

    fn length(&self) -> Option<u64> {
        self.0.length()
    }
}

impl From<AudioError> for ConvertError {
    fn from(error: AudioError) -> Self {
        match error {
            AudioError::Malformed(message) => ConvertError::Malformed {
                location: Location::default(),
                message,
            },
            AudioError::Unsupported(message) => ConvertError::Unsupported(message),
            // A sink's refusal of a stream its format cannot hold.
            AudioError::Io(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                ConvertError::Unsupported(error.to_string())
            }
            AudioError::Io(error) => ConvertError::Io(error),
        }
    }
}
