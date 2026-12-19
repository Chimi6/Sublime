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
