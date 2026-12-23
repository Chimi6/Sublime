//! What a stream's WAVEFORMATEX says of it, and what follows: the frame
//! and block lengths, the bands, whether noise stands in for the high
//! ones, and which codes its coefficients are written in.

use super::tables;
use crate::audio::AudioError;

/// The shortest block, in bits of its length: 128 samples.
const SHORTEST_BLOCK_BITS: u32 = 7;

/// The highest sample rate versions 1 and 2 have.
const HIGHEST_RATE: u32 = 50_000;

/// The largest packet: well past any real one (24 KB at 192 kb/s).
const LARGEST_PACKET: usize = 1 << 16;

/// The upper edges of the ear's critical bands, in Hz.
const CRITICAL_BANDS: [u32; 25] = [
    100, 200, 300, 400, 510, 630, 770, 920, 1080, 1270, 1480, 1720, 2000, 2320, 2700, 3150, 3700,
    4400, 5300, 6400, 7700, 9500, 12000, 15500, 24500,
];

/// The codec a WAVEFORMATEX format tag names, when it is one of the
/// Windows Media Audio family.
pub fn codec_name(tag: u16) -> Option<&'static str> {
    Some(match tag {
        0x0160 => "Windows Media Audio 1",
        0x0161 => "Windows Media Audio 2",
        0x0162 => "Windows Media Audio 9 Professional",
        0x0163 => "Windows Media Audio 9 Lossless",
        0x000A => "Windows Media Audio 9 Voice",
        _ => return None,
    })
}

/// The fields of a WAVEFORMATEX, as a WAV file and an ASF stream carry it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaveFormat<'a> {
    pub tag: u16,
    pub channels: u16,
    pub sample_rate: u32,
    pub bytes_per_second: u32,
    pub block_align: u16,
    pub bits: u16,
    /// What the codec adds of its own.
    pub extra: &'a [u8],
}

impl<'a> WaveFormat<'a> {
    /// The structure at the start of `bytes`; `None` when they end inside
    /// its fixed part.
    pub fn parse(bytes: &'a [u8]) -> Option<WaveFormat<'a>> {
        let word = |at: usize| {
            let field = bytes.get(at..at + 2)?;
            Some(u16::from_le_bytes([field[0], field[1]]))
        };
        let double = |at: usize| Some(u32::from(word(at)?) | u32::from(word(at + 2)?) << 16);
        let stated = word(16).map_or(0, usize::from);
        let extra = bytes.get(18..).unwrap_or(&[]);
        Some(WaveFormat {
            tag: word(0)?,
            channels: word(2)?,
            sample_rate: double(4)?,
            bytes_per_second: double(8)?,
            block_align: word(12)?,
            bits: word(14)?,
            extra: &extra[..stated.min(extra.len())],
        })
    }
}

/// How noise is used in a stream that has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Noise {
    /// The root mean square of the noise added to coded coefficients.
    pub level: f32,
}

/// The bands of one block length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bands {
    /// The envelope's band widths, from the lowest coefficient up; they
    /// fill the block.
    pub widths: Vec<usize>,
    /// The coefficient after the last one coded.
    pub end: usize,
    /// Where the bands that noise may stand in for start.
    pub high_start: usize,
    /// Their widths, from `high_start` to `end`.
    pub high: Vec<usize>,
}

/// A stream's parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct Setup {
    pub version: u8,
    pub sample_rate: u32,
    pub channels: usize,
    /// The bytes of a packet, each decoded as a whole.
    pub packet_bytes: usize,
    /// The envelope is scale factors, not line spectral pairs.
    pub scale_factors: bool,
    /// Packets hold several frames, the last of them cut.
    pub reservoir: bool,
    /// log2 of a frame's length.
    pub frame_bits: u32,
    /// How many block lengths there are: the frame's, its half, ...
    pub block_sizes: usize,
    /// The bits of a block length in the stream; none when all are one.
    pub size_bits: u32,
    /// The bits of the field that says where a packet's first whole frame
    /// starts.
    pub offset_bits: u32,
    pub noise: Option<Noise>,
    /// The first coefficient coded.
    pub first: usize,
    /// The bands of each block length, the frame's first.
    pub bands: Vec<Bands>,
    /// Which pair of coefficient codes: 0 to 2.
    pub books: usize,
}

fn unsupported(message: String) -> AudioError {
    AudioError::Unsupported(message)
}

impl Setup {
    /// The parameters a stream's WAVEFORMATEX comes to.
    pub fn new(format: &WaveFormat<'_>) -> Result<Setup, AudioError> {
        let version = match format.tag {
            0x0160 => 1u8,
            0x0161 => 2,
            tag => {
                let name = codec_name(tag).unwrap_or("this codec");
                return Err(unsupported(format!("{name} (WMA) is not decoded here")));
            }
        };
        let sample_rate = format.sample_rate;
        if sample_rate == 0 || sample_rate > HIGHEST_RATE || !(1..=2).contains(&format.channels) {
            return Err(unsupported(format!(
                "Windows Media Audio {version} of {} channels at {sample_rate} Hz is not decoded: it has one or two channels at up to 48000 Hz",
                format.channels
            )));
        }
        let packet_bytes = usize::from(format.block_align);
        if packet_bytes == 0 || packet_bytes > LARGEST_PACKET || format.bytes_per_second == 0 {
            return Err(AudioError::malformed(
                "the WMA stream states no packet size or no bitrate",
            ));
        }
        let channels = usize::from(format.channels);
        let flags_at = if version == 1 { 2 } else { 4 };
        let flags = format
            .extra
            .get(flags_at..flags_at + 2)
            .map_or(0, |field| u16::from_le_bytes([field[0], field[1]]));
        // Files whose flags are exactly 13 state short blocks and have
        // none.
        let mistaken = version == 2 && format.extra.len() >= 8 && flags == 0x000D;
        let variable = flags & 4 != 0 && !mistaken;

        let middling = if version == 1 { 32_000 } else { 22_050 };
        let frame_bits = if sample_rate <= 16_000 {
            9
        } else if sample_rate <= middling {
            10
        } else {
            11
        };
        let bit_rate = u64::from(format.bytes_per_second) * 8;
        let block_sizes = if variable {
            let stated = u32::from(flags >> 3 & 3) + 1;
            let more = if bit_rate / channels as u64 >= 32_000 {
                2
            } else {
                0
            };
            (stated + more).min(frame_bits - SHORTEST_BLOCK_BITS) as usize + 1
        } else {
            1
        };
        let size_bits = if variable {
            (block_sizes - 1).max(1).ilog2() + 1
        } else {
            0
        };

        // Bits a sample: what the rest is chosen by. Worked out in single
        // precision as the encoder's were, so that a stream on a boundary
        // falls on the side it was made on.
        let frame_length = 1usize << frame_bits;
        let samples = channels as f32 * sample_rate as f32;
        let density = bit_rate as f32 / samples;
        let frame_bytes = f64::from(density * frame_length as f32) / 8.0 + 0.5;
        let offset_bits = (frame_bytes as u32).max(1).ilog2() + 2 + 3;
        if offset_bits > 25 {
            return Err(AudioError::malformed(
                "the WMA stream states a bitrate past any real one",
            ));
        }
        let shared = if channels == 2 {
            (f64::from(density) * 1.6) as f32
        } else {
            density
        };
        let density = f64::from(density);
        let shared = f64::from(shared);
        let kept = noise_edge(version, sample_rate, density, shared);
        let noise = kept.map(|_| Noise {
            level: if flags & 1 != 0 { 0.02 } else { 0.04 },
        });
        let nyquist = f64::from(sample_rate as f32 * 0.5);
        let highest = kept.map_or(nyquist, |kept| f64::from((nyquist * kept) as f32));

        let bands = (0..block_sizes)
            .map(|shift| {
                let length = frame_length >> shift;
                let widths = band_widths(version, sample_rate, length);
                let end = (frame_length - frame_length * 9 / 100) >> shift;
                let edge = (2 * length) as f64 * highest / f64::from(sample_rate);
                let high_start = (f64::from(edge as f32) + 0.5) as usize;
                let mut high = Vec::new();
                let mut position = 0;
                for width in &widths {
                    let from = position.max(high_start);
                    position += width;
                    let to = position.min(end);
                    if to > from {
                        high.push(to - from);
                    }
                }
                Bands {
                    widths,
                    end,
                    high_start,
                    high,
                }
            })
            .collect();
        let books = match shared {
            _ if sample_rate < 32_000 => 2,
            shared if shared < 0.72 => 0,
            shared if shared < 1.16 => 1,
            _ => 2,
        };
        Ok(Setup {
            version,
            sample_rate,
            channels,
            packet_bytes,
            scale_factors: flags & 1 != 0,
            reservoir: flags & 2 != 0,
            frame_bits,
            block_sizes,
            size_bits,
            offset_bits,
            noise,
            first: if version == 1 { 3 } else { 0 },
            bands,
            books,
        })
    }

    pub fn frame_length(&self) -> usize {
        1 << self.frame_bits
    }

    /// The samples `packet` (one of the codec's packets, or several end to
    /// end) decodes to, a channel: read from their headers. An empty one,
    /// after the last, gives a frame.
    pub fn samples_in(&self, packet: &[u8]) -> u64 {
        let length = self.frame_length() as u64;
        if packet.is_empty() {
            return length;
        }
        let packets = packet.chunks_exact(self.packet_bytes);
        let frames: u64 = packets
            .map(|packet| match packet.first() {
                Some(head) if self.reservoir => u64::from(head & 15),
                _ => 1,
            })
            .sum();
        frames * length
    }

    /// The samples decoded before the first that is the stream's own: the
    /// first whole frame's rising window, and with the reservoir the frame
    /// that no packet before the first began.
    pub fn lead(&self) -> u64 {
        let frames = if self.reservoir { 2 } else { 1 };
        frames * self.frame_length() as u64
    }
}

/// The share of the band below which coefficients are always coded, for a
/// stream that may put noise above it; `None` for one that never does.
/// `density` is bits a sample, `shared` the same with stereo's counted
/// for more.
fn noise_edge(version: u8, sample_rate: u32, density: f64, shared: f64) -> Option<f64> {
    // Version 2 goes by the nearest of the usual rates below.
    let usual = [44_100, 22_050, 16_000, 11_025, 8_000];
    let below = usual.into_iter().find(|usual| *usual <= sample_rate);
    let rate = match below {
        Some(usual) if version == 2 => usual,
        _ => sample_rate,
    };
    Some(match rate {
        44_100 if shared >= 0.61 => return None,
        44_100 => 0.4,
        22_050 if shared >= 1.16 => return None,
        22_050 if shared >= 0.72 => 0.7,
        22_050 => 0.6,
        16_000 if density > 0.5 => 0.5,
        16_000 => 0.3,
        11_025 => 0.7,
        8_000 if density <= 0.625 => 0.5,
        8_000 if density > 0.75 => return None,
        8_000 => 0.65,
        _ if density >= 0.8 => 0.75,
        _ if density >= 0.6 => 0.6,
        _ => 0.5,
    })
}

/// The widths of the envelope's bands in a block of `length` samples: the
/// ear's critical bands, in version 2 in steps of four coefficients, and
/// with widths of their own for its shorter blocks.
fn band_widths(version: u8, sample_rate: u32, length: usize) -> Vec<usize> {
    if version == 2 && length <= 512 {
        let own = [
            (44_100, &tables::BANDS_44100),
            (32_000, &tables::BANDS_32000),
            (22_050, &tables::BANDS_22050),
        ];
        let table = own
            .into_iter()
            .find(|(from, _)| *from <= sample_rate)
            .map(|(_, table)| table);
        let row = (length.ilog2() - SHORTEST_BLOCK_BITS) as usize;
        if let Some(widths) = table.and_then(|table| table.get(row)) {
            return widths.iter().map(|width| usize::from(*width)).collect();
        }
    }
    let rate = sample_rate as usize;
    let mut widths = Vec::with_capacity(CRITICAL_BANDS.len());
    let mut reached = 0;
    for edge in CRITICAL_BANDS {
        let doubled = 2 * length * edge as usize;
        let position = if version == 1 {
            (doubled + rate / 2) / rate
        } else {
            (doubled + 2 * rate) / (4 * rate) * 4
        };
        let position = position.min(length);
        // Version 1 keeps a band of no width: its scale factor is there.
        if position > reached || version == 1 {
            widths.push(position - reached);
        }
        reached = position;
        if reached == length {
            break;
        }
    }
    if reached < length {
        // Only past the highest band's edge, at a rate no stream has.
        widths.push(length - reached);
    }
    widths
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(tag: u16, rate: u32, channels: u16, bit_rate: u32, flags: u16) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&tag.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(bit_rate / 8).to_le_bytes());
        bytes.extend_from_slice(&1000u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        let extra = if tag == 0x0160 { 4u16 } else { 10 };
        bytes.extend_from_slice(&extra.to_le_bytes());
        bytes.extend_from_slice(&vec![
            0;
            usize::from(extra) - if tag == 0x0160 { 2 } else { 6 }
        ]);
        bytes.extend_from_slice(&flags.to_le_bytes());
        if tag != 0x0160 {
            bytes.extend_from_slice(&[0; 4]);
        }
        bytes
    }

    fn setup(tag: u16, rate: u32, channels: u16, bit_rate: u32, flags: u16) -> Setup {
        let bytes = format(tag, rate, channels, bit_rate, flags);
        Setup::new(&WaveFormat::parse(&bytes).unwrap()).unwrap()
    }

    #[test]
    fn a_usual_stream_has_its_usual_shape() {
        // 64 kb/s, 44.1 kHz stereo, as Windows Media Player ripped.
        let usual = setup(0x0161, 44_100, 2, 64_024, 0x0F);
        assert_eq!(usual.frame_length(), 2048);
        assert!(usual.scale_factors && usual.reservoir);
        assert_eq!((usual.block_sizes, usual.size_bits), (5, 3));
        assert_eq!(usual.offset_bits, 12);
        assert_eq!(usual.noise, None);
        // 1.161 bits a sample: just past the second pair of codes.
        assert_eq!(usual.books, 2);
        // Half of that has noise from 40% of the band up.
        let low = setup(0x0161, 44_100, 2, 32_000, 0x0F);
        assert_eq!(low.noise, Some(Noise { level: 0.02 }));
        assert_eq!(low.bands[0].high_start, 819);
        assert_eq!(low.books, 0);
    }

    #[test]
    fn the_bands_fill_every_block_at_every_rate() {
        for tag in [0x0160, 0x0161] {
            for rate in [
                1000, 8000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000,
            ] {
                for channels in [1, 2] {
                    for bit_rate in [5000, 20_000, 64_000, 192_000] {
                        let setup = setup(tag, rate, channels, bit_rate, 0x1F);
                        for (shift, bands) in setup.bands.iter().enumerate() {
                            let length = setup.frame_length() >> shift;
                            assert_eq!(bands.widths.iter().sum::<usize>(), length);
                            assert!(bands.end <= length);
                            assert!(setup.first < bands.end);
                            if setup.noise.is_some() {
                                let high: usize = bands.high.iter().sum();
                                assert_eq!(bands.high_start + high, bands.end);
                                assert!(bands.high_start >= setup.first);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn what_is_no_such_stream_is_refused() {
        let refused = |bytes: &[u8]| Setup::new(&WaveFormat::parse(bytes).unwrap()).unwrap_err();
        let professional = format(0x0162, 44_100, 2, 128_000, 0);
        assert!(refused(&professional).to_string().contains("Professional"));
        refused(&format(0x0161, 96_000, 2, 128_000, 0));
        refused(&format(0x0161, 0, 2, 128_000, 0));
        refused(&format(0x0161, 44_100, 6, 128_000, 0));
        refused(&format(0x0161, 44_100, 2, 0, 0));
        refused(&format(0x0161, 1, 1, u32::MAX, 0));
        assert_eq!(WaveFormat::parse(&professional[..15]), None);
    }
}
