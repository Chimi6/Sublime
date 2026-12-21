//! AAC: MPEG-4 Advanced Audio Coding (ISO/IEC 14496-3 subpart 4), decoded.
//! Knows nothing of conversion or of containers: `Decoder` takes a
//! stream's setup (the AudioSpecificConfig an MP4 track carries) and its
//! access units one at a time and gives samples; `read_aac` reads a file
//! of ADTS frames (`.aac`) into an `AudioSink`, and `packets` hands such
//! a file's frames to the streaming decoder (`audio::decode`).
//!
//! Decoded: the Low Complexity profile (AAC-LC) with every tool it has
//! (block switching, both window shapes, temporal noise shaping,
//! mid/side and intensity stereo, perceptual noise substitution, pulse
//! data), one to eight channels in the numbered arrangements or a
//! program configuration's; and HE-AAC, the LC core with spectral band
//! replication (`sbr`, v1) and parametric stereo (`ps`, v2), given at
//! twice the core's rate. Whether a stream has them its setup says, or
//! only its first frame does (implicit signalling): `Config::settle`
//! looks at that frame before the decoder is made. Not decoded: the
//! Main, SSR and LTP profiles, the error resilient and low delay object
//! types, xHE-AAC, frames of 960 samples, band replication that keeps
//! the core's rate (with a note) and coupling channels (read and left
//! out, with a note).

pub mod adts;
pub mod config;
mod decode;
mod huffman;
mod ics;
pub mod packets;
mod ps;
mod reader;
mod sbr;
mod settle;
pub(crate) mod tables;
pub mod transform;

pub use config::{AdtsHeader, Config};
pub use decode::{Decoder, FRAME};
pub use reader::{Pcm16, read_aac};
