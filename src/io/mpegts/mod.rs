//! Reading an MPEG transport stream (ISO/IEC 13818-1: `.ts`, and the
//! 192-byte packets of `.m2ts`) into the media hub. The program tables
//! name the elementary streams of one program; each stream's PES packets
//! are put back together from the transport packets and cut into the
//! hub's packets: an access unit of H.264 or HEVC as length-prefixed NAL
//! units, a frame of AAC, MPEG audio, AC-3 or E-AC-3, a PES payload of
//! MPEG-2 video. Nothing is decoded.
//!
//! A transport stream states no configuration ahead of its data, so the
//! first packets are held until every stream has shown its own (the
//! parameter sets of the video, the first header of the sound); then the
//! header goes to the sink and the packets follow in the file's order.
//! `DOCS/formats/mpegts.md` says what is and is not read.

mod avc;
mod bits;
mod frames;
mod hevc;
mod mpeg2;
mod packets;
mod pes;
mod psi;
mod reader;
pub mod seek;
#[cfg(test)]
mod tests;
mod video;

pub use reader::{MpegTsReader, read_mpegts};
pub use video::record_of;

use crate::media::stream::{Audio, Codec, Video};

/// Ticks a second of every time in a transport stream.
pub const TIMESCALE: u32 = 90_000;

/// What a stream's first packets say of it: what the hub's `Track` needs
/// beside the program map's own fields.
#[derive(Debug, Clone, PartialEq)]
struct Config {
    codec: Codec,
    private: Vec<u8>,
    video: Option<Video>,
    audio: Option<Audio>,
}

/// One packet for the hub, as a range of `Output::data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Frame {
    start: usize,
    end: usize,
    /// Ticks of the stream's own clock, unwrapped but not yet moved to
    /// start at zero.
    pts: i64,
    dts: Option<i64>,
    duration: Option<u64>,
    keyframe: bool,
    /// The frame began in a PES packet before the one that ended it
    /// (an audio frame cut across two).
    carried: bool,
}

/// What an elementary stream's parser made of one PES packet: reused
/// from one to the next.
#[derive(Debug, Default)]
struct Output {
    data: Vec<u8>,
    frames: Vec<Frame>,
    /// The stream's configuration, the one time it is learnt.
    config: Option<Config>,
    /// Why the stream cannot be carried, when its parser finds so.
    failed: Option<String>,
}

impl Output {
    fn clear(&mut self) {
        self.data.clear();
        self.frames.clear();
        self.config = None;
        self.failed = None;
    }

    /// The bytes of `frame`.
    #[cfg(test)]
    fn bytes(&self, frame: &Frame) -> &[u8] {
        &self.data[frame.start..frame.end]
    }
}
