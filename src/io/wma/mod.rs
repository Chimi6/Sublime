//! Windows Media Audio 1 and 2, decoded: the codec of nearly every
//! `.wma` file (format tags 0x0160 and 0x0161; the later "Windows Media
//! Audio 9" Standard writes version 2). Knows nothing of conversion or of
//! containers: `Decoder` takes a stream's WAVEFORMATEX and its packets one
//! at a time and gives samples. The file they come from is `io::asf`.
//!
//! A transform codec: frames of 512, 1,024 or 2,048 samples, each one
//! block or (`variable` in the stream's flags) several shorter ones, an
//! inverse MDCT with sine windows. A block's spectrum is a gain, an
//! envelope (scale factors as AAC codes them, or ten line spectral pairs)
//! and run-length coded levels. At low bitrates the high bands may be
//! sent as a level of noise only, and a little noise is added everywhere
//! else (`noise` in `setup`). With the bit reservoir a packet holds
//! several frames and the last runs on into the next packet.
//!
//! Microsoft described none of it. The behaviour was learnt from FFmpeg's
//! decoder (LGPL) and checked against its output; the code is our own, and
//! `tables` says where the numbers come from. `DOCS/formats/wma.md` has
//! what was found out on the way.
//!
//! Not decoded: Windows Media Audio 9 Professional, Lossless and Voice,
//! which are other codecs under the same name.

mod block;
mod books;
mod decode;
mod envelope;
mod setup;
#[rustfmt::skip]
mod tables;

pub use decode::Decoder;
pub use setup::{Setup, WaveFormat, codec_name};
