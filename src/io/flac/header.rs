//! A FLAC frame's header: where a frame starts, how many samples it
//! holds, which frame it is. The decoder reads it first, and so does
//! whoever carries frames without decoding them (`stream`, Ogg FLAC, a
//! Matroska or MP4 track), which is why it stands apart from the decoder:
//! a build with the containers and no audio codec has this and not that.

use super::crc::crc8;

/// The most bytes a frame header takes.
pub const MAX_HEADER_BYTES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameError {
    /// The bytes end inside the frame: more are needed.
    Incomplete,
    /// The bytes are not a frame of this stream.
    Malformed(&'static str),
}

#[cold]
#[inline(never)]
pub(super) fn malformed<T>(message: &'static str) -> Result<T, FrameError> {
    Err(FrameError::Malformed(message))
}

/// A frame's header, as far as the frame itself says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// The number is the frame's first sample rather than its index.
    pub variable: bool,
    pub block_size: usize,
    /// `None` where the header defers to the stream description.
    pub sample_rate: Option<u32>,
    pub bits: Option<u8>,
    /// 0 to 7: that many channels less one, independent; 8 left and
    /// side, 9 side and right, 10 mid and side.
    pub assignment: u8,
    pub number: u64,
    /// The header's bytes, checksum included.
    pub length: usize,
}

impl Header {
    pub fn channels(&self) -> usize {
        if self.assignment < 8 {
            usize::from(self.assignment) + 1
        } else {
            2
        }
    }
}

/// Parses the frame header at the start of `bytes`.
pub fn parse_header(bytes: &[u8]) -> Result<Header, FrameError> {
    if bytes.len() < 5 {
        return Err(FrameError::Incomplete);
    }
    if bytes[0] != 0xFF || bytes[1] & 0xFE != 0xF8 {
        return malformed("a FLAC frame does not start where the last one ended");
    }
    let variable = bytes[1] & 1 == 1;
    let size_code = bytes[2] >> 4;
    let rate_code = bytes[2] & 0x0F;
    let assignment = bytes[3] >> 4;
    let bits_code = (bytes[3] >> 1) & 0x07;
    if bytes[3] & 1 != 0 || assignment > 10 || size_code == 0 || rate_code == 15 || bits_code == 3 {
        return malformed("a FLAC frame header uses a reserved value");
    }
    // The frame or sample number, coded as UTF-8 codes characters.
    let lead = bytes[4];
    let extra = lead.leading_ones() as usize;
    let (mut number, continuation) = match extra {
        0 => (u64::from(lead), 0),
        2..=7 => (u64::from(lead) & (0x7F >> extra), extra - 1),
        _ => return malformed("a FLAC frame number is not coded as it must be"),
    };
    let mut at = 5;
    for _ in 0..continuation {
        let Some(byte) = bytes.get(at) else {
            return Err(FrameError::Incomplete);
        };
        if byte & 0xC0 != 0x80 {
            return malformed("a FLAC frame number is not coded as it must be");
        }
        number = (number << 6) | u64::from(byte & 0x3F);
        at += 1;
    }
    let tail = match size_code {
        6 => 1,
        7 => 2,
        _ => 0,
    } + match rate_code {
        12 => 1,
        13 | 14 => 2,
        _ => 0,
    };
    if bytes.len() < at + tail + 1 {
        return Err(FrameError::Incomplete);
    }
    let block_size = match size_code {
        1 => 192,
        2..=5 => 576 << (size_code - 2),
        6 => {
            at += 1;
            usize::from(bytes[at - 1]) + 1
        }
        7 => {
            at += 2;
            usize::from(u16::from_be_bytes([bytes[at - 2], bytes[at - 1]])) + 1
        }
        _ => 256 << (size_code - 8),
    };
    let sample_rate = match rate_code {
        0 => None,
        1 => Some(88_200),
        2 => Some(176_400),
        3 => Some(192_000),
        4 => Some(8_000),
        5 => Some(16_000),
        6 => Some(22_050),
        7 => Some(24_000),
        8 => Some(32_000),
        9 => Some(44_100),
        10 => Some(48_000),
        11 => Some(96_000),
        12 => {
            at += 1;
            Some(u32::from(bytes[at - 1]) * 1000)
        }
        _ => {
            at += 2;
            let value = u32::from(u16::from_be_bytes([bytes[at - 2], bytes[at - 1]]));
            Some(if rate_code == 13 { value } else { value * 10 })
        }
    };
    let bits = match bits_code {
        0 => None,
        1 => Some(8),
        2 => Some(12),
        4 => Some(16),
        5 => Some(20),
        6 => Some(24),
        _ => Some(32),
    };
    if crc8(&bytes[..at]) != bytes[at] {
        return malformed("a FLAC frame header's checksum does not match");
    }
    Ok(Header {
        variable,
        block_size,
        sample_rate,
        bits,
        assignment,
        number,
        length: at + 1,
    })
}
