//! Vorbis I (the Xiph.Org specification of 2015-02-27, which is the
//! bitstream libvorbis 1.0 froze in 2002): a decoder from packets to
//! samples. Knows nothing of conversion or of containers: whoever holds
//! an Ogg or Matroska file hands `Decoder` the stream's three header
//! packets and then its audio packets, and gets planar floats back.
//!
//! All of Vorbis I is here: codebooks with and without vectors (lookup
//! types 0, 1 and 2, sparse and ordered), floors of type 0 and 1,
//! residues of type 0, 1 and 2, channel coupling, submaps, and both
//! block sizes from 64 to 8192 with the windows that join them.

mod bits;
mod codebook;
mod decoder;
mod floor;
mod mdct;
mod residue;
mod setup;
mod tables;

pub use decoder::Decoder;
pub use setup::Identification;

/// The decoded channel each WAV-order channel takes, for the channel
/// order Vorbis and Opus (mapping family 1) share (Vorbis I, section
/// 4.3.9): `None` for one and two channels, which need no reordering,
/// and for more than eight.
pub fn wav_order(channels: usize) -> Option<[usize; 8]> {
    let order = match channels {
        3 => [0, 2, 1, 0, 0, 0, 0, 0],
        5 => [0, 2, 1, 3, 4, 0, 0, 0],
        6 => [0, 2, 1, 5, 3, 4, 0, 0],
        7 => [0, 2, 1, 6, 5, 3, 4, 0],
        8 => [0, 2, 1, 7, 5, 6, 3, 4],
        _ => return None,
    };
    Some(order)
}
