//! MP3: MPEG audio Layer III (ISO/IEC 11172-3 and 13818-3, and the
//! "2.5" extension to lower rates), read and written whole. Knows
//! nothing of conversion: `read_mp3` fills an `AudioSink`, `Mp3Writer` is
//! one.

pub mod bits;
mod codes;
pub mod decode;
pub mod encoder;
pub mod filter;
pub mod header;
pub mod huffman;
pub mod packets;
pub mod psycho;
pub mod quantize;
mod reader;
pub mod tables;
pub mod tags;
mod writer;

pub use encoder::{Options, Rate};
pub use reader::{DECODER_DELAY, Trim, read_mp3, read_mp3_with};
pub use writer::Mp3Writer;
