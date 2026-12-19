//! An Opus packet's framing (RFC 6716, section 3): the table-of-contents
//! byte, then one to 48 frames, their sizes coded in one of four ways;
//! and the self-delimiting framing of every stream but the last in a
//! multistream packet (appendix B).

/// The coding mode of a packet's frames.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Silk,
    Hybrid,
    Celt,
}

/// The audio bandwidth a packet codes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Bandwidth {
    /// 4 kHz.
    Narrow,
    /// 6 kHz.
    Medium,
    /// 8 kHz.
    Wide,
    /// 12 kHz.
    SuperWide,
    /// 20 kHz.
    Full,
}

/// What a packet's first byte says.
#[derive(Clone, Copy, Debug)]
pub struct Toc {
    pub mode: Mode,
    pub bandwidth: Bandwidth,
    /// Samples of one frame at 48 kHz.
    pub frame_samples: usize,
    pub stereo: bool,
}

impl Toc {
    pub fn read(byte: u8) -> Toc {
        let config = byte >> 3;
        let stereo = byte & 0x04 != 0;
        let (mode, bandwidth, frame_samples) = if config < 12 {
            let bandwidth = match config >> 2 {
                0 => Bandwidth::Narrow,
                1 => Bandwidth::Medium,
                _ => Bandwidth::Wide,
            };
            let samples = [480, 960, 1920, 2880][usize::from(config & 3)];
            (Mode::Silk, bandwidth, samples)
        } else if config < 16 {
            let bandwidth = if config < 14 {
                Bandwidth::SuperWide
            } else {
                Bandwidth::Full
            };
            let samples = [480, 960][usize::from(config & 1)];
            (Mode::Hybrid, bandwidth, samples)
        } else {
            let bandwidth = match (config - 16) >> 2 {
                0 => Bandwidth::Narrow,
                1 => Bandwidth::Wide,
                2 => Bandwidth::SuperWide,
                _ => Bandwidth::Full,
            };
            let samples = [120, 240, 480, 960][usize::from(config & 3)];
            (Mode::Celt, bandwidth, samples)
        };
        Toc {
            mode,
            bandwidth,
            frame_samples,
            stereo,
        }
    }
}

/// The most frames of a packet: 120 ms of 2.5 ms frames.
pub const MAX_FRAMES: usize = 48;
/// The most bytes of one frame.
const MAX_FRAME_BYTES: usize = 1275;

/// A parsed packet: its first byte, and where each frame lies in it.
pub struct Packet {
    pub toc: Toc,
    pub count: usize,
    /// Each frame's start and length in the packet.
    pub frames: [(usize, usize); MAX_FRAMES],
    /// The bytes the packet took, padding included: for a
    /// self-delimited packet, where the next stream's starts.
    pub length: usize,
}

/// Why a packet was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

/// A frame size: one byte below 252, else two.
fn read_size(data: &[u8], at: usize) -> Result<(usize, usize), Invalid> {
    let first = *data.get(at).ok_or(Invalid)?;
    if first < 252 {
        return Ok((usize::from(first), 1));
    }
    let second = *data.get(at + 1).ok_or(Invalid)?;
    Ok((4 * usize::from(second) + usize::from(first), 2))
}

impl Packet {
    /// Parses `data`; `self_delimited` for a stream of a multistream
    /// packet other than the last.
    pub fn parse(data: &[u8], self_delimited: bool) -> Result<Packet, Invalid> {
        let toc_byte = *data.first().ok_or(Invalid)?;
        let toc = Toc::read(toc_byte);
        let mut at = 1usize;
        let mut end = data.len();
        let mut sizes = [0usize; MAX_FRAMES];
        let count;
        let mut constant = false;
        let mut padding = 0usize;
        match toc_byte & 3 {
            0 => count = 1,
            1 => {
                count = 2;
                constant = true;
                if !self_delimited {
                    let left = end - at;
                    if left % 2 != 0 {
                        return Err(Invalid);
                    }
                    sizes[0] = left / 2;
                }
            }
            2 => {
                count = 2;
                let (size, bytes) = read_size(data, at)?;
                at += bytes;
                if size > end - at {
                    return Err(Invalid);
                }
                sizes[0] = size;
            }
            _ => {
                let header = *data.get(at).ok_or(Invalid)?;
                at += 1;
                count = usize::from(header & 0x3F);
                if count == 0 || count * toc.frame_samples > 5760 {
                    return Err(Invalid);
                }
                if header & 0x40 != 0 {
                    loop {
                        let byte = *data.get(at).ok_or(Invalid)?;
                        at += 1;
                        let added = if byte == 255 { 254 } else { usize::from(byte) };
                        padding += added;
                        if padding > end.saturating_sub(at) {
                            return Err(Invalid);
                        }
                        if byte != 255 {
                            break;
                        }
                    }
                    end -= padding;
                }
                constant = header & 0x80 == 0;
                if !constant {
                    for size in sizes.iter_mut().take(count - 1) {
                        let (value, bytes) = read_size(data, at)?;
                        at += bytes;
                        if at > end || value > end - at {
                            return Err(Invalid);
                        }
                        *size = value;
                    }
                } else if !self_delimited {
                    let left = end - at;
                    let each = left / count;
                    if each * count != left {
                        return Err(Invalid);
                    }
                    for size in sizes.iter_mut().take(count - 1) {
                        *size = each;
                    }
                }
            }
        }
        let fixed: usize = sizes.iter().take(count - 1).sum();
        if self_delimited {
            let (last, bytes) = read_size(data, at)?;
            at += bytes;
            if at > end {
                return Err(Invalid);
            }
            let left = end - at;
            if constant {
                if last * count > left {
                    return Err(Invalid);
                }
                for size in sizes.iter_mut().take(count) {
                    *size = last;
                }
            } else {
                if fixed + last > left {
                    return Err(Invalid);
                }
                sizes[count - 1] = last;
            }
        } else {
            if at > end || fixed > end - at {
                return Err(Invalid);
            }
            sizes[count - 1] = end - at - fixed;
        }
        let mut frames = [(0usize, 0usize); MAX_FRAMES];
        for (frame, size) in frames.iter_mut().zip(sizes.iter()).take(count) {
            if *size > MAX_FRAME_BYTES {
                return Err(Invalid);
            }
            *frame = (at, *size);
            at += size;
        }
        Ok(Packet {
            toc,
            count,
            frames,
            length: at + padding,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_four_framings_are_read() {
        // One CELT fullband 20 ms frame.
        let packet = Packet::parse(&[0xFC, 1, 2, 3], false).unwrap();
        assert_eq!(packet.count, 1);
        assert_eq!(packet.frames[0], (1, 3));
        assert_eq!(packet.toc.mode, Mode::Celt);
        assert_eq!(packet.toc.frame_samples, 960);
        // Two frames of equal size.
        let packet = Packet::parse(&[0x01, 1, 2, 3, 4], false).unwrap();
        assert_eq!(packet.frames[..2], [(1, 2), (3, 2)]);
        assert!(Packet::parse(&[0x01, 1, 2, 3], false).is_err());
        // Two frames, the first's size given.
        let packet = Packet::parse(&[0x02, 1, 9, 8, 7], false).unwrap();
        assert_eq!(packet.frames[..2], [(2, 1), (3, 2)]);
        // Three frames of varying size, with a byte of padding.
        let packet = Packet::parse(&[0x03, 0xC3, 1, 1, 2, 5, 6, 7, 8, 0], false).unwrap();
        assert_eq!(packet.count, 3);
        assert_eq!(packet.frames[..3], [(5, 1), (6, 2), (8, 1)]);
        assert_eq!(packet.length, 10);
    }

    #[test]
    fn a_self_delimited_packet_says_where_it_ends() {
        let packet = Packet::parse(&[0xFC, 2, 7, 8, 0xFC, 1], true).unwrap();
        assert_eq!(packet.frames[0], (2, 2));
        assert_eq!(packet.length, 4);
    }

    #[test]
    fn broken_packets_are_refused() {
        for broken in [
            &[][..],
            &[0x03],
            &[0x03, 0x00],
            &[0x03, 0x41, 0xFF],
            &[0x02, 0xFF],
            &[0x02, 9, 1],
            &[0x03, 0x83, 4, 4, 1],
        ] {
            assert!(Packet::parse(broken, false).is_err(), "{broken:?}");
        }
    }
}
