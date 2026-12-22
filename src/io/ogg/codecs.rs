//! What Ogg needs to know of the codecs it carries without decoding
//! them: which codec a stream's first packet announces, and how many
//! samples each packet decodes to (Ogg times pages by the samples that
//! end on them, so packets are timed by counting).

use crate::io::flac::header::parse_header as flac_frame_header;

/// The samples an Opus packet decodes to at 48 kHz, from its first byte
/// (RFC 6716, section 3.1); zero for a packet that is not one.
pub fn opus_samples(packet: &[u8]) -> u32 {
    let Some(toc) = packet.first() else {
        return 0;
    };
    let configuration = toc >> 3;
    let frame = match configuration {
        // SILK: 10, 20, 40, 60 ms.
        0..=11 => [480, 960, 1920, 2880][usize::from(configuration & 3)],
        // Hybrid: 10, 20 ms.
        12..=15 => [480, 960][usize::from(configuration & 1)],
        // CELT: 2.5, 5, 10, 20 ms.
        _ => [120, 240, 480, 960][usize::from(configuration & 3)],
    };
    let frames = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => match packet.get(1) {
            Some(count) => u32::from(count & 0x3F),
            None => 0,
        },
    };
    let samples = frame * frames;
    // A packet holds at most 120 ms.
    if samples > 5760 { 0 } else { samples }
}

/// What a Vorbis stream's headers say about the sizes of its blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VorbisModes {
    /// The short and the long block size, in samples.
    block_sizes: [u32; 2],
    /// For each mode, whether it uses the long block.
    long: Vec<bool>,
    /// The bits of a packet's mode number.
    mode_bits: u32,
    /// The block size of the packet before, zero before the first.
    previous: u32,
}

impl VorbisModes {
    /// Reads the block sizes from the identification header and the
    /// modes from the end of the setup header. The setup header can
    /// only be parsed from its start by decoding every codebook; its
    /// modes are its last element and have a fixed shape, so they are
    /// read backwards from the framing bit, as other demuxers do.
    pub fn parse(identification: &[u8], setup: &[u8]) -> Option<VorbisModes> {
        if identification.len() < 30 || !identification.starts_with(b"\x01vorbis") {
            return None;
        }
        if !setup.starts_with(b"\x05vorbis") {
            return None;
        }
        let sizes = identification[28];
        let short = u32::from(sizes & 0x0F);
        let long = u32::from(sizes >> 4);
        if !(6..=13).contains(&short) || !(6..=13).contains(&long) || short > long {
            return None;
        }
        let bit = |index: usize| -> u32 {
            let byte = setup.get(index / 8).copied().unwrap_or(0);
            u32::from((byte >> (index % 8)) & 1)
        };
        let field = |start: usize, bits: usize| -> u32 {
            (0..bits).fold(0, |value, offset| value | (bit(start + offset) << offset))
        };
        // The framing bit is the last set bit of the packet.
        let mut end = setup.len() * 8;
        while end > 0 && bit(end - 1) == 0 {
            end -= 1;
        }
        if end == 0 {
            return None;
        }
        end -= 1;
        // A mode is a block flag, a window type and a transform type of
        // 16 zero bits each, and a mapping number: 41 bits. Before the
        // first is their count less one in 6 bits.
        let floor = 7 * 8;
        let mut flags = Vec::new();
        let mut best = None;
        let mut at = end;
        while at >= floor + 41 + 6 && flags.len() < 64 {
            let start = at - 41;
            let mapping = field(start + 33, 8);
            let zeros = field(start + 1, 16) | field(start + 17, 16);
            if zeros != 0 || mapping > 63 {
                break;
            }
            flags.push(bit(start) == 1);
            at = start;
            if field(at - 6, 6) as usize + 1 == flags.len() {
                best = Some(flags.len());
            }
        }
        let count = best?;
        let mut long_flags: Vec<bool> = flags[..count].to_vec();
        long_flags.reverse();
        let mode_bits = usize::BITS - (count - 1).leading_zeros();
        Some(VorbisModes {
            block_sizes: [1 << short, 1 << long],
            long: long_flags,
            mode_bits,
            previous: 0,
        })
    }

    /// The next packet does not follow the last: it is a first one.
    pub fn restart(&mut self) {
        self.previous = 0;
    }

    /// The samples an audio packet adds to the stream; zero for the
    /// first packet (it only primes the overlap) and for a packet that
    /// is not audio.
    pub fn samples(&mut self, packet: &[u8]) -> u32 {
        let Some(first) = packet.first() else {
            return 0;
        };
        if first & 1 != 0 {
            return 0;
        }
        let mode = (u32::from(*first) >> 1) & ((1 << self.mode_bits) - 1);
        let Some(is_long) = self.long.get(mode as usize) else {
            return 0;
        };
        let size = self.block_sizes[usize::from(*is_long)];
        let samples = if self.previous == 0 {
            0
        } else {
            (self.previous + size) / 4
        };
        self.previous = size;
        samples
    }
}

/// The samples a FLAC frame holds; zero when its header does not parse.
pub fn flac_samples(frame: &[u8]) -> u32 {
    match flac_frame_header(frame) {
        Ok(header) => header.block_size as u32,
        Err(_) => 0,
    }
}

/// The codec a logical stream's first packet announces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Announced {
    Opus,
    Vorbis,
    Flac,
    Theora,
    /// Ogg Skeleton: an index of the other streams, not content.
    Skeleton,
    Unknown,
}

pub fn announced(first_packet: &[u8]) -> Announced {
    if first_packet.starts_with(b"OpusHead") {
        Announced::Opus
    } else if first_packet.starts_with(b"\x01vorbis") {
        Announced::Vorbis
    } else if first_packet.starts_with(b"\x7FFLAC") {
        Announced::Flac
    } else if first_packet.starts_with(b"\x80theora") {
        Announced::Theora
    } else if first_packet.starts_with(b"fishead\0") {
        Announced::Skeleton
    } else {
        Announced::Unknown
    }
}

/// A name for a stream this reader does not carry, from its first
/// packet.
pub fn unknown_name(first_packet: &[u8]) -> &'static str {
    if first_packet.starts_with(b"Speex   ") {
        "Speex"
    } else if first_packet.starts_with(b"fLaC") {
        "FLAC in its first Ogg mapping"
    } else if first_packet.starts_with(b"\x80kate\0\0\0") {
        "Kate subtitles"
    } else if first_packet.starts_with(b"BBCD\0") {
        "Dirac"
    } else if first_packet.starts_with(b"OVP80") {
        "VP8 in Ogg"
    } else {
        "an unknown codec"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_packet_lengths() {
        // CELT full band 20 ms, one frame.
        assert_eq!(opus_samples(&[0xF8]), 960);
        // SILK narrow band 60 ms, two frames.
        assert_eq!(opus_samples(&[0x19]), 5760);
        // Hybrid 10 ms, three frames by count.
        assert_eq!(opus_samples(&[0x63, 3]), 1440);
        // CELT 2.5 ms.
        assert_eq!(opus_samples(&[0x80]), 120);
        // A count that passes 120 ms, and no count at all.
        assert_eq!(opus_samples(&[0x1B, 3]), 0);
        assert_eq!(opus_samples(&[0x03]), 0);
        assert_eq!(opus_samples(&[]), 0);
    }

    /// A setup header's tail: `modes` as (long, mapping), LSB first.
    fn setup_with(modes: &[(bool, u8)]) -> Vec<u8> {
        let mut bits: Vec<u8> = Vec::new();
        let mut push = |value: u32, count: usize| {
            for offset in 0..count {
                bits.push(((value >> offset) & 1) as u8);
            }
        };
        // Something before the modes that is not zeros.
        push(0x2A5A5, 20);
        push(modes.len() as u32 - 1, 6);
        for (long, mapping) in modes {
            push(u32::from(*long), 1);
            push(0, 16);
            push(0, 16);
            push(u32::from(*mapping), 8);
        }
        push(1, 1);
        let mut setup = b"\x05vorbis".to_vec();
        for chunk in bits.chunks(8) {
            let byte = chunk
                .iter()
                .enumerate()
                .fold(0u8, |byte, (offset, bit)| byte | (bit << offset));
            setup.push(byte);
        }
        setup
    }

    #[test]
    fn vorbis_modes_are_found_from_the_end() {
        let mut identification = b"\x01vorbis".to_vec();
        identification.resize(30, 0);
        // Blocks of 256 and 2048 samples.
        identification[28] = 0xB8;
        let setup = setup_with(&[(false, 0), (true, 1)]);
        let mut modes = VorbisModes::parse(&identification, &setup).unwrap();
        assert_eq!(modes.long, [false, true]);
        assert_eq!(modes.mode_bits, 1);
        // Audio packets: mode in the bits after the type bit.
        assert_eq!(modes.samples(&[0b10]), 0);
        assert_eq!(modes.samples(&[0b10]), 1024);
        assert_eq!(modes.samples(&[0b00]), (2048 + 256) / 4);
        assert_eq!(modes.samples(&[0b00]), 128);
        assert_eq!(modes.samples(&[0b01]), 0);
        let one = setup_with(&[(true, 0)]);
        let modes = VorbisModes::parse(&identification, &one).unwrap();
        assert_eq!(modes.mode_bits, 0);
        assert!(VorbisModes::parse(&identification, b"\x05vorbis").is_none());
        assert!(VorbisModes::parse(b"\x01vorbis", &setup).is_none());
    }
}
