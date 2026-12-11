//! MP3: MPEG audio Layer III (ISO/IEC 11172-3 and 13818-3, and the
//! "2.5" extension to lower rates), read and written whole. Knows
//! nothing of conversion: `read_mp3` fills an `AudioSink`.

pub mod bits;
mod codes;
pub mod decode;
pub mod filter;
pub mod header;
pub mod huffman;
mod reader;
pub mod tables;
pub mod tags;

pub use reader::{DECODER_DELAY, Trim, read_mp3, read_mp3_with};
