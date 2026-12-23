//! ASF, the Advanced Systems Format: the container of `.wma` and `.wmv`
//! files. Read only, and only for its sound: `header` reads what the file
//! says of itself (its streams, tags, pictures, whether it is encrypted),
//! `payload` takes a data packet apart, and `packets` hands one audio
//! stream's packets to the streaming decoder (`audio::decode`). Written
//! from Microsoft's published specification (revision 01.20.05) and from
//! files; `DOCS/formats/wma.md` has the notes.

mod header;
mod packets;
mod payload;
mod wave;

pub use header::sniff;
pub use packets::AsfPackets;
pub use wave::{WaveFormat, codec_name};
