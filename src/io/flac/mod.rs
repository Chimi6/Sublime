//! FLAC: the Free Lossless Audio Codec, read and written whole. The
//! decoder takes every stream the format describes; the encoder writes
//! subset streams any decoder plays. Knows nothing of conversion:
//! `read_flac` fills an `AudioSink`, `FlacWriter` is one.

pub mod bits;
pub mod crc;
pub mod decode;
pub mod md5;
pub mod meta;
mod reader;

pub use reader::read_flac;
