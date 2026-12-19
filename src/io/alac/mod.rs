//! ALAC: Apple Lossless, decoded. Knows nothing of containers: `Decoder`
//! takes a stream's magic cookie (the `ALACSpecificConfig` an MP4 or CAF
//! file carries) and its packets one at a time, and gives each packet's
//! samples bit for bit, at the stream's depth (16, 20, 24 or 32 bits),
//! one to eight channels.
//!
//! The format is Apple's open-source reference (`ALACDecoder.cpp`,
//! Apache-2.0): a packet is a run of elements like AAC's (a single
//! channel, a pair, a low-frequency channel, and an end marker), each an
//! adaptive Rice-coded residual run through an adaptive predictor, a
//! pair's two channels mixed, and the low bits of wide samples stored
//! apart.

mod decode;

pub use decode::{Cookie, Decoder, MAX_FRAME};
