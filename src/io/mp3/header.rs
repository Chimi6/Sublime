//! The four bytes every MPEG audio frame starts with, and the frame an
//! encoder puts first to describe the stream (`Xing`/`Info` with LAME's
//! extension, or Fraunhofer's `VBRI`).

/// Which of the three standards a frame follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    /// ISO/IEC 11172-3: 32, 44.1 and 48 kHz.
    Mpeg1,
    /// ISO/IEC 13818-3: half those rates.
    Mpeg2,
    /// The unofficial extension: a quarter of them.
    Mpeg25,
}

pub const MODE_JOINT: u8 = 1;
pub const MODE_MONO: u8 = 3;

/// Kilobits a second by bitrate index, Layer III of MPEG-1.
pub const BITRATES_MPEG1: [u32; 15] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];
/// The same for MPEG-2 and 2.5.
pub const BITRATES_MPEG2: [u32; 15] =
    [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

const SAMPLE_RATES: [u32; 3] = [44100, 48000, 32000];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub version: Version,
    /// 1, 2 or 3.
    pub layer: u8,
    /// A 16-bit check follows the header.
    pub checked: bool,
    /// 1 to 14, or 0 for a rate the header does not name ("free format").
    pub bitrate_index: u8,
    /// 0 to 2.
    pub rate_index: u8,
    pub padding: bool,
    /// 0 stereo, 1 joint stereo, 2 two separate channels, 3 mono.
    pub mode: u8,
    /// In joint stereo: bit 1 mid/side, bit 0 intensity.
    pub mode_extension: u8,
    pub copyright: bool,
    pub original: bool,
    pub emphasis: u8,
}

impl Header {
    /// The header in `bytes`, when they are one.
    pub fn parse(bytes: [u8; 4]) -> Option<Header> {
        if bytes[0] != 0xFF || bytes[1] & 0xE0 != 0xE0 {
            return None;
        }
        let version = match (bytes[1] >> 3) & 3 {
            0 => Version::Mpeg25,
            2 => Version::Mpeg2,
            3 => Version::Mpeg1,
            _ => return None,
        };
        let layer = 4 - ((bytes[1] >> 1) & 3);
        let bitrate_index = bytes[2] >> 4;
        let rate_index = (bytes[2] >> 2) & 3;
        if layer == 4 || bitrate_index == 15 || rate_index == 3 {
            return None;
        }
        Some(Header {
            version,
            layer,
            checked: bytes[1] & 1 == 0,
            bitrate_index,
            rate_index,
            padding: bytes[2] & 2 != 0,
            mode: bytes[3] >> 6,
            mode_extension: (bytes[3] >> 4) & 3,
            copyright: bytes[3] & 8 != 0,
            original: bytes[3] & 4 != 0,
            emphasis: bytes[3] & 3,
        })
    }

    pub fn to_bytes(&self) -> [u8; 4] {
        let version = match self.version {
            Version::Mpeg25 => 0,
            Version::Mpeg2 => 2,
            Version::Mpeg1 => 3,
        };
        let second = 0xE0 | (version << 3) | ((4 - self.layer) << 1) | u8::from(!self.checked);
        let third =
            (self.bitrate_index << 4) | (self.rate_index << 2) | (u8::from(self.padding) << 1);
        let fourth = (self.mode << 6)
            | (self.mode_extension << 4)
            | (u8::from(self.copyright) << 3)
            | (u8::from(self.original) << 2)
            | self.emphasis;
        [0xFF, second, third, fourth]
    }

    pub fn sample_rate(&self) -> u32 {
        let base = SAMPLE_RATES[usize::from(self.rate_index)];
        match self.version {
            Version::Mpeg1 => base,
            Version::Mpeg2 => base / 2,
            Version::Mpeg25 => base / 4,
        }
    }

    pub fn channels(&self) -> usize {
        if self.mode == MODE_MONO { 1 } else { 2 }
    }

    pub fn is_mpeg1(&self) -> bool {
        self.version == Version::Mpeg1
    }

    /// Bits a second; zero in free format.
    pub fn bitrate(&self) -> u32 {
        let table = if self.is_mpeg1() {
            &BITRATES_MPEG1
        } else {
            &BITRATES_MPEG2
        };
        table[usize::from(self.bitrate_index)] * 1000
    }

    /// Samples a channel in a Layer III frame.
    pub fn samples(&self) -> usize {
        if self.is_mpeg1() { 1152 } else { 576 }
    }

    pub fn granules(&self) -> usize {
        if self.is_mpeg1() { 2 } else { 1 }
    }

    /// The whole frame's bytes (Layer III), when the header names its
    /// bitrate.
    pub fn frame_bytes(&self) -> Option<usize> {
        if self.bitrate_index == 0 {
            return None;
        }
        Some(self.frame_bytes_at(self.bitrate()))
    }

    /// The whole frame's bytes at `bitrate` bits a second.
    pub fn frame_bytes_at(&self, bitrate: u32) -> usize {
        let slot = if self.is_mpeg1() { 144 } else { 72 };
        (slot * bitrate / self.sample_rate()) as usize + usize::from(self.padding)
    }

    /// Bytes of side information after the header (and its check).
    pub fn side_bytes(&self) -> usize {
        match (self.is_mpeg1(), self.mode == MODE_MONO) {
            (true, false) => 32,
            (true, true) => 17,
            (false, false) => 17,
            (false, true) => 9,
        }
    }

    /// Where the main data starts in the frame.
    pub fn main_offset(&self) -> usize {
        4 + if self.checked { 2 } else { 0 } + self.side_bytes()
    }

    /// Which scalefactor band table the frame uses: 0 to 8.
    pub fn band_table(&self) -> usize {
        let version = match self.version {
            Version::Mpeg1 => 0,
            Version::Mpeg2 => 3,
            Version::Mpeg25 => 6,
        };
        version + usize::from(self.rate_index)
    }

    /// Whether `other` could be the next frame of the same stream.
    pub fn same_stream(&self, other: &Header) -> bool {
        self.version == other.version
            && self.layer == other.layer
            && self.rate_index == other.rate_index
            && (self.bitrate_index == 0) == (other.bitrate_index == 0)
    }

    pub fn mid_side(&self) -> bool {
        self.mode == MODE_JOINT && self.mode_extension & 2 != 0
    }

    pub fn intensity(&self) -> bool {
        self.mode == MODE_JOINT && self.mode_extension & 1 != 0
    }
}

/// The frame check: CRC-16 with the polynomial 0x8005, begun at 0xFFFF,
/// over the header's last two bytes and the side information.
pub fn crc16(parts: &[&[u8]]) -> u16 {
    let mut crc = 0xFFFFu16;
    for part in parts {
        for byte in *part {
            crc ^= u16::from(*byte) << 8;
            for _ in 0..8 {
                let carry = crc & 0x8000 != 0;
                crc <<= 1;
                if carry {
                    crc ^= 0x8005;
                }
            }
        }
    }
    crc
}

/// What a stream's first frame says about the rest, when it is a
/// description rather than audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Info {
    /// The audio frames that follow.
    pub frames: Option<u32>,
    /// Samples the encoder put before the audio, and after it to fill
    /// the last frame (LAME's extension).
    pub delay: Option<(u32, u32)>,
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    let field = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes([field[0], field[1], field[2], field[3]]))
}

/// Reads `frame` as a description frame: `Xing` or `Info` where the main
/// data would start, or `VBRI` 32 bytes past the header.
pub fn read_info(header: &Header, frame: &[u8]) -> Option<Info> {
    let plain = 4 + header.side_bytes();
    for offset in [plain, plain + 2] {
        let tag = frame.get(offset..offset + 4);
        if tag == Some(b"Xing") || tag == Some(b"Info") {
            return Some(read_xing(&frame[offset..]));
        }
    }
    if frame.get(36..40) == Some(b"VBRI") {
        return Some(Info {
            frames: be32(frame, 50),
            delay: None,
        });
    }
    None
}

fn read_xing(tag: &[u8]) -> Info {
    let mut info = Info::default();
    let Some(flags) = be32(tag, 4) else {
        return info;
    };
    let mut at = 8;
    if flags & 1 != 0 {
        info.frames = be32(tag, at);
        at += 4;
    }
    if flags & 2 != 0 {
        at += 4;
    }
    if flags & 4 != 0 {
        at += 100;
    }
    if flags & 8 != 0 {
        at += 4;
    }
    // LAME's extension: nine bytes naming the encoder, then twelve of
    // settings and gains, then the two delays in three bytes.
    let Some(extension) = tag.get(at..at + 24) else {
        return info;
    };
    let named = [&b"LAME"[..], b"Lavc", b"Lavf", b"Subl"]
        .iter()
        .any(|name| extension.starts_with(name));
    if named {
        let delay = (u32::from(extension[21]) << 4) | (u32::from(extension[22]) >> 4);
        let padding = ((u32::from(extension[22]) & 15) << 8) | u32::from(extension[23]);
        info.delay = Some((delay, padding));
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_round_trips_and_knows_its_frame() {
        let bytes = [0xFF, 0xFB, 0x90, 0x64];
        let header = Header::parse(bytes).unwrap();
        assert_eq!(header.version, Version::Mpeg1);
        assert_eq!(header.layer, 3);
        assert_eq!(header.bitrate(), 128_000);
        assert_eq!(header.sample_rate(), 44100);
        assert_eq!(header.frame_bytes(), Some(417));
        assert_eq!(header.channels(), 2);
        assert!(header.mid_side());
        assert_eq!(header.to_bytes(), bytes);
        let low = Header::parse([0xFF, 0xE3, 0x18, 0xC4]).unwrap();
        assert_eq!(low.version, Version::Mpeg25);
        assert_eq!(low.sample_rate(), 8000);
        assert_eq!(low.samples(), 576);
        assert_eq!(low.side_bytes(), 9);
        assert_eq!(low.to_bytes(), [0xFF, 0xE3, 0x18, 0xC4]);
    }

    #[test]
    fn what_is_no_header_is_refused() {
        assert!(Header::parse([0xFF, 0xFB, 0xF0, 0]).is_none());
        assert!(Header::parse([0xFF, 0xFB, 0x9C, 0]).is_none());
        assert!(Header::parse([0xFF, 0xE9, 0x90, 0]).is_none());
        assert!(Header::parse([0xFF, 0xF9, 0x90, 0]).is_none());
        assert!(Header::parse([0xFE, 0xFB, 0x90, 0]).is_none());
    }

    #[test]
    fn the_check_is_crc16() {
        // The check value of CRC-16/CMS's relatives: this variant (no
        // reflection, start 0xFFFF) gives 0xAEE7 for "123456789".
        assert_eq!(crc16(&[b"1234", b"56789"]), 0xAEE7);
    }
}
