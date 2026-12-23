//! The frame an MP3 file starts with to describe the rest: a silent
//! frame holding `Xing` (or `Info` at a constant rate) with the frame
//! and byte counts and a seek table, and LAME's extension with the
//! samples a decoder is to cut from the start and the end. Built for the
//! frames the encoder makes and for those copied out of a container.

use super::header::Header;
use super::reader::DECODER_DELAY;

/// The bytes after the side information a description takes: the marker,
/// the counts and the table, and LAME's extension.
pub const BYTES: usize = 156;

/// The most samples the extension states for either end.
pub const MOST: u64 = 4095;

/// Where the seek table's entries are thinned out.
const MOST_PLACES: usize = 1024;

/// The check LAME's description carries: CRC-16 with the polynomial
/// 0xA001 (reflected), begun at zero.
fn crc_update(crc: u16, bytes: &[u8]) -> u16 {
    let mut crc = crc;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// What is counted of a stream's frames as they are written.
pub struct Tally {
    pub frames: u64,
    pub bytes: u64,
    /// The byte each `stride`th frame starts at.
    seek: Vec<u64>,
    stride: u64,
    crc: u16,
}

impl Default for Tally {
    fn default() -> Tally {
        Tally {
            frames: 0,
            bytes: 0,
            seek: Vec::new(),
            stride: 1,
            crc: 0,
        }
    }
}

impl Tally {
    /// Counts the stream's next frame.
    pub fn add(&mut self, frame: &[u8]) {
        if self.frames % self.stride == 0 {
            self.seek.push(self.bytes);
            if self.seek.len() > MOST_PLACES {
                // Keep every other entry: the table stays small however
                // long the stream is.
                let mut index = 0;
                self.seek.retain(|_| {
                    index += 1;
                    index % 2 == 1
                });
                self.stride *= 2;
            }
        }
        self.frames += 1;
        self.bytes += frame.len() as u64;
        self.crc = crc_update(self.crc, frame);
    }

    /// The byte (from the first frame) the stream's `percent`th
    /// hundredth starts at.
    fn place(&self, percent: u64) -> u64 {
        let place = percent * self.frames / 100 / self.stride;
        self.seek.get(place as usize).copied().unwrap_or(0)
    }
}

/// What LAME's extension says of the stream.
pub struct Extension {
    /// Samples the encoder put before the audio, and after it.
    pub delay: u64,
    pub padding: u64,
    /// The cutoff in hundreds of hertz; zero when it is not known.
    pub lowpass: u8,
}

/// What a description is made of.
pub struct Description<'t> {
    /// The frame's own header, of the stream's version, rate and
    /// channels.
    pub header: Header,
    /// The whole frame's bytes.
    pub length: usize,
    /// The stream's rate is constant.
    pub constant: bool,
    /// The kilobits a second of a constant stream, else its lowest.
    pub kilobits: u32,
    /// The frames that follow; absent while they are not known.
    pub tally: Option<&'t Tally>,
    pub quality: Option<u32>,
    pub extension: Option<Extension>,
}

impl Description<'_> {
    /// The frame. Empty when `length` has no room for it.
    pub fn frame(&self) -> Vec<u8> {
        let header = &self.header;
        let mut at = header.main_offset();
        if self.length < at + BYTES {
            return Vec::new();
        }
        let mut frame = vec![0u8; self.length];
        frame[..4].copy_from_slice(&header.to_bytes());
        let marker: &[u8; 4] = if self.constant { b"Info" } else { b"Xing" };
        frame[at..at + 4].copy_from_slice(marker);
        at += 4;
        let short = |count: u64| (count.min(u64::from(u32::MAX)) as u32).to_be_bytes();
        let written = self.tally.map_or(0, |tally| tally.bytes);
        let total = written + self.length as u64;
        if let Some(tally) = self.tally {
            let flags = 7 | (u32::from(self.quality.is_some()) << 3);
            frame[at..at + 4].copy_from_slice(&flags.to_be_bytes());
            frame[at + 4..at + 8].copy_from_slice(&short(tally.frames));
            frame[at + 8..at + 12].copy_from_slice(&short(total));
            for (percent, entry) in frame[at + 12..at + 112].iter_mut().enumerate() {
                let offset = tally.place(percent as u64) + self.length as u64;
                *entry = (offset * 256 / total.max(1)).min(255) as u8;
            }
            at += 112;
            if let Some(quality) = self.quality {
                frame[at..at + 4].copy_from_slice(&quality.to_be_bytes());
                at += 4;
            }
        } else {
            at += 4;
        }
        let Some(stated) = &self.extension else {
            return frame;
        };
        // LAME's extension. The name starts with the four letters
        // decoders look for before they believe the delays.
        let extension = &mut frame[at..at + 36];
        extension[..9].copy_from_slice(b"LAMESubl1");
        extension[9] = if self.constant { 1 } else { 4 };
        extension[10] = stated.lowpass;
        extension[20] = self.kilobits.min(255) as u8;
        let delay = stated.delay.min(MOST);
        let padding = stated.padding.min(MOST);
        extension[21] = (delay >> 4) as u8;
        extension[22] = ((delay & 15) << 4) as u8 | (padding >> 8) as u8;
        extension[23] = padding as u8;
        // Stereo mode (joint) and the source's sample rate.
        let mode = if header.channels() == 1 { 0 } else { 3 };
        let source = match header.sample_rate() {
            0..=32000 => 0,
            44100 => 1,
            48000 => 2,
            _ => 3,
        };
        extension[24] = (source << 6) | (mode << 2);
        extension[28..32].copy_from_slice(&short(total));
        let crc = self.tally.map_or(0, |tally| tally.crc);
        extension[32..34].copy_from_slice(&crc.to_be_bytes());
        let check = crc_update(0, &frame[..at + 34]);
        frame[at + 34..at + 36].copy_from_slice(&check.to_be_bytes());
        frame
    }
}

/// The header of a description ahead of `first`'s stream, and its whole
/// length: the stream's own frame size where it is free format (`free`,
/// its frames' bytes without padding), else a rate every sample rate of
/// the standard has that leaves room, or the stream's own constant rate
/// when that is higher.
pub fn header_for(first: &Header, constant: bool, free: Option<usize>) -> (Header, usize) {
    let wanted = if first.is_mpeg1() { 9 } else { 8 };
    let index = match (free, constant) {
        (Some(_), _) => 0,
        (None, true) => first.bitrate_index.max(wanted),
        (None, false) => wanted,
    };
    let header = Header {
        bitrate_index: index,
        checked: false,
        padding: false,
        mode_extension: 0,
        ..*first
    };
    let length = free.or_else(|| header.frame_bytes()).unwrap_or(0);
    (header, length)
}

/// The delay and padding fields that have a decoder cut `lead` samples
/// from the start of what the frames decode to and `tail` from the end:
/// the decoder's own delay is moved from the one to the other. None when
/// the fields cannot say it.
pub fn cuts(lead: u64, tail: u64) -> Option<(u64, u64)> {
    let delay = lead.checked_sub(DECODER_DELAY)?;
    let padding = tail + DECODER_DELAY;
    (delay <= MOST && padding <= MOST).then_some((delay, padding))
}

#[cfg(test)]
mod tests {
    use super::super::header::{Info, read_info};
    use super::*;

    #[test]
    fn a_description_reads_back() {
        let first = Header::parse([0xFF, 0xFB, 0x90, 0x64]).unwrap();
        let mut tally = Tally::default();
        for _ in 0..5000 {
            tally.add(&[0u8; 417]);
        }
        assert!(tally.seek.len() <= MOST_PLACES);
        let (header, length) = header_for(&first, true, None);
        for cut in [None, cuts(1105, 40), cuts(529, 0), cuts(4624, 3566)] {
            let description = Description {
                header,
                length,
                constant: true,
                kilobits: 128,
                tally: Some(&tally),
                quality: None,
                extension: cut.map(|(delay, padding)| Extension {
                    delay,
                    padding,
                    lowpass: 0,
                }),
            };
            let frame = description.frame();
            assert_eq!(frame.len(), 417);
            let read = read_info(&header, &frame).unwrap();
            let expected = Info {
                frames: Some(5000),
                delay: cut.map(|(delay, padding)| (delay as u32, padding as u32)),
            };
            assert_eq!(read, expected);
            // The table climbs evenly through a constant stream.
            let table = &frame[header.main_offset() + 16..][..100];
            for (percent, entry) in table.iter().enumerate() {
                let even = percent as i32 * 256 / 100;
                assert!((i32::from(*entry) - even).abs() <= 1, "{percent}: {entry}");
            }
        }
        for (lead, tail) in [(0, 0), (528, 0), (4625, 0), (529, 3567)] {
            assert_eq!(cuts(lead, tail), None);
        }
    }
}
