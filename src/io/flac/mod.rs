//! FLAC: the Free Lossless Audio Codec, read and written whole. The
//! decoder takes every stream the format describes; the encoder writes
//! subset streams any decoder plays. Knows nothing of conversion:
//! `read_flac` fills an `AudioSink`, `FlacWriter` is one.
//!
//! The codec is the audio family's. What carries FLAC without decoding
//! it is the media family's too, and a build with `media` and without
//! `audio` has that alone: a frame's `header`, the checksums (`crc`),
//! the metadata blocks (`meta`: the stream description, Vorbis comments,
//! pictures), `md5` (the signature, which the tests of both take of
//! packets), and `stream`, a FLAC file as packets, which only a build
//! with `media` has.

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod bits;
pub mod crc;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod decode;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod encode;
pub mod header;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod lpc;
pub mod md5;
pub mod meta;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod packets;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod reader;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod rice;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod sign;
#[cfg(any(feature = "media", not(feature = "trimmed")))]
pub mod stream;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod writer;

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use reader::read_flac;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use writer::FlacWriter;
