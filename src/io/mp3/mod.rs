//! MP3: MPEG audio Layer III (ISO/IEC 11172-3 and 13818-3, and the
//! "2.5" extension to lower rates), read and written whole. Knows
//! nothing of conversion: `read_mp3` fills an `AudioSink`, `Mp3Writer` is
//! one.

pub mod bits;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod codes;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod decode;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod description;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod encoder;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod filter;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod header;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod huffman;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod packets;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod psycho;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod quantize;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod reader;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod tables;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod tags;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod writer;

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use encoder::{Options, Rate};
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use reader::{DECODER_DELAY, Trim, read_mp3, read_mp3_with, read_tags};
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use writer::Mp3Writer;
