//! Ogg (RFC 3533): logical streams of packets laced into checksummed
//! pages, with the mappings of Opus (RFC 7845), Vorbis, FLAC and, read
//! only, Theora. The reader hands packets to a `MediaSink`; the writer
//! is one.

pub mod codecs;
pub mod page;
mod reader;
mod writer;

pub(crate) use reader::flac_private;
pub use reader::{OggReader, read_ogg};
pub use writer::{OggWriter, holds};
