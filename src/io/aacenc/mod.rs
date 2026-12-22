//! AAC: MPEG-4 Advanced Audio Coding (ISO/IEC 14496-3 subpart 4),
//! encoded. Knows nothing of conversion: `Encoder` takes samples and
//! gives raw data blocks (access units of the Low Complexity profile);
//! `PacketEncoder` takes planar samples a piece at a time and gives the
//! same units as they are made; `AdtsWriter` is an `AudioSink` that writes them as an ADTS stream
//! (`.aac`), and `M4aWriter` (with the media family) one that writes
//! them in an M4A file.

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

pub use adts::{AdtsWriter, TAGS_DROPPED, adts_header};
pub use encoder::{Encoder, FRAME, Options, PRIMING, Rate};
#[cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]
pub use m4a::{M4aWriter, Placement};
pub use packets::PacketEncoder;
