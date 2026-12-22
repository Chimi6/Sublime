//! AAC: MPEG-4 Advanced Audio Coding (ISO/IEC 14496-3 subpart 4),
//! encoded. Knows nothing of conversion: `Encoder` takes samples and
//! gives raw data blocks (access units of the Low Complexity profile);
//! `PacketEncoder` takes planar samples a piece at a time and gives the
//! same units as they are made; `AdtsWriter` is an `AudioSink` that writes them as an ADTS stream
//! (`.aac`), and `M4aWriter` (with the media family) one that writes
//! them in an M4A file.
//!
//! The encoder and `PacketEncoder` are in a build with the audio or the
//! media family (a page that exports video encodes its sound with them);
//! `AdtsWriter` comes with audio, `M4aWriter` with both.

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod adts;
mod encoder;
mod huffman;
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
mod m4a;
mod math;
mod mdct;
mod packets;
mod psycho;
mod quantize;

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use adts::{AdtsWriter, TAGS_DROPPED, adts_header};
pub use encoder::{Encoder, FRAME, Options, PRIMING, QUALITY, Rate, settings};
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub use m4a::{M4aWriter, Placement};
pub use packets::PacketEncoder;
