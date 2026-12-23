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
//!
//! A media-only build has the encoder (`io::aacenc`) and no decoder: of
//! this module only `tables` and `SAMPLE_RATES`, which both read.

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod adts;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod config;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod decode;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub(crate) mod huffman;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod ics;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod packets;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod ps;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod reader;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod sbr;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
mod settle;
// The decoder's own tables among them are read by nothing without it.
#[cfg_attr(
    not(any(feature = "audio", not(feature = "trimmed"))),
    allow(dead_code)
)]
pub(crate) mod tables;
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub mod transform;

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use config::{AdtsHeader, Config};
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use decode::{Decoder, FRAME};
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub use reader::{Pcm16, read_aac};

/// The sampling frequencies an index names.
pub const SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];
