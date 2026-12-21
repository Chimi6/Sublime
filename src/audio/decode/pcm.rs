//! An uncompressed file as packets: WAV and AIFF. The format's own code
//! finds where the samples lie and how (`Locate`, a chunk a step, in
//! `io::wav::locate` and `io::aiff::locate`); from there a packet is the
//! next run of whole frames, and a seek is arithmetic.

use super::{Bytes, Coding, DecodeError, Described, Packet, PacketDecoder, Packets, PcmLayout};

/// The bytes of samples one packet holds, about.
const PACKET_BYTES: usize = 1 << 16;

/// The most chunks a file is walked through to find its samples and
/// their description: past any real file's.
pub const MAX_CHUNKS: u32 = 1 << 16;

/// Where an uncompressed file's samples lie, and how.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Located {
    pub container: &'static str,
    pub layout: PcmLayout,
    pub channels: u16,
    pub sample_rate: u32,
    /// Bits of a sample that are the sample.
    pub bits: u16,
    /// The first sample's offset in the file, and the bytes of samples
    /// there are from it.
    pub offset: u64,
    pub bytes: u64,
}

/// A format's walk to its samples: one chunk a step, so that a step
/// that waits for bytes is taken again alone.
pub trait Locate {
    /// Reads the next chunk. `None` until the samples and their
    /// description are both found.
    fn step(&mut self, bytes: &mut Bytes) -> Result<Option<Located>, DecodeError>;
}

/// The packets of a WAV or AIFF file.
pub struct PcmFile<L: Locate> {
    bytes: Bytes,
    locate: L,
    steps: u32,
    located: Option<Located>,
    /// Bytes of samples passed.
    passed: u64,
    packet: Vec<u8>,
    /// Whether `packet` is the packet at `passed`.
    ready: bool,
}

impl<L: Locate> PcmFile<L> {
    pub fn new(bytes: Bytes, locate: L) -> PcmFile<L> {
        PcmFile {
            bytes,
            locate,
            steps: 0,
            located: None,
            passed: 0,
            packet: Vec::new(),
            ready: false,
        }
    }

    fn frame_bytes(located: &Located) -> u64 {
        (located.layout.bytes * usize::from(located.channels)) as u64
    }
}

impl<L: Locate> Packets for PcmFile<L> {
    fn open(&mut self) -> Result<Described, DecodeError> {
        let located = loop {
            if let Some(located) = self.located {
                break located;
            }
            if self.steps >= MAX_CHUNKS {
                return Err(DecodeError::damaged(
                    "the file has more chunks than any real file",
                ));
            }
            self.located = self.locate.step(&mut self.bytes)?;
            self.steps += 1;
            self.bytes.progress();
        };
        let frame_bytes = Self::frame_bytes(&located);
        if frame_bytes == 0 || located.sample_rate == 0 {
            return Err(DecodeError::damaged(
                "the file declares no channels or no sample rate",
            ));
        }
        Ok(Described {
            container: located.container,
            coding: Coding::Pcm(located.layout),
            private: Vec::new(),
            sample_rate: located.sample_rate,
            channels: located.channels,
            bits: Some(located.bits),
            lead: 0,
            frames: Some(located.bytes / frame_bytes),
            duration: None,
            estimated: false,
            start_us: Some(0),
        })
    }

    fn seek(&mut self, frame: u64, _decoder: &dyn PacketDecoder) -> Result<u64, DecodeError> {
        let Some(located) = self.located else {
            return Ok(0);
        };
        let frame_bytes = Self::frame_bytes(&located);
        let frames = located.bytes / frame_bytes;
        let frame = frame.min(frames);
        self.passed = frame * frame_bytes;
        self.ready = false;
        Ok(frame)
    }

    fn next(&mut self) -> Result<Option<Packet<'_>>, DecodeError> {
        let Some(located) = self.located else {
            return Ok(None);
        };
        if !self.ready {
            let frame_bytes = Self::frame_bytes(&located);
            let whole = located.bytes - located.bytes % frame_bytes;
            let left = whole.saturating_sub(self.passed);
            let most = (PACKET_BYTES as u64 / frame_bytes).max(1) * frame_bytes;
            let want = left.min(most) as usize;
            self.packet.resize(want, 0);
            if want > 0 {
                let at = located.offset + self.passed;
                let read = self.bytes.read_at(at, &mut self.packet)?;
                if read < want {
                    return Err(DecodeError::damaged("the file ends before its audio does"));
                }
            }
            self.ready = true;
        }
        if self.packet.is_empty() {
            return Ok(None);
        }
        Ok(Some(Packet {
            data: &self.packet,
            open: false,
            trim_end: 0,
            restart: None,
            trim_start: 0,
        }))
    }

    fn advance(&mut self, taken: usize) -> Result<(), DecodeError> {
        self.passed += taken as u64;
        self.ready = false;
        Ok(())
    }
}
