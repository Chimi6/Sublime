//! Samples to and from the bytes of an uncompressed container (WAV,
//! AIFF): one to four bytes an integer in either byte order, signed or
//! (WAV's 8-bit) offset by half the range, left-justified when the
//! sample has fewer bits than its bytes; floats in either byte order.
//! Each layout has its own loop over fixed-size pieces, which the
//! compiler turns into vector code.

/// The byte order of a container's samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    Little,
    Big,
}

/// How a container stores one integer sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packing {
    /// Bytes a sample: 1 to 4.
    pub bytes: usize,
    pub endian: Endian,
    /// One-byte samples run 0 to 255 around 128 (WAV) rather than -128
    /// to 127 (AIFF).
    pub offset_binary: bool,
    /// The bits the sample leaves unused at the low end of its bytes
    /// (a 20-bit sample in three bytes: 4).
    pub padding: u32,
}

impl Packing {
    /// The layout for samples of `bits` bits in whole bytes.
    pub fn new(bits: u8, endian: Endian, offset_binary: bool) -> Packing {
        let bytes = usize::from(bits).div_ceil(8).clamp(1, 4);
        Packing {
            bytes,
            endian,
            offset_binary: offset_binary && bytes == 1,
            padding: (bytes as u32 * 8).saturating_sub(u32::from(bits)),
        }
    }
}

/// Reads every whole sample in `bytes` onto the end of `samples`, as
/// right-justified signed integers. True when a sample had a bit set in
/// its padding, which the shift dropped.
pub fn unpack(bytes: &[u8], packing: Packing, samples: &mut Vec<i32>) -> bool {
    let start = samples.len();
    match (packing.bytes, packing.endian) {
        (1, _) if packing.offset_binary => {
            samples.extend(bytes.iter().map(|byte| i32::from(*byte) - 128));
        }
        (1, _) => {
            samples.extend(bytes.iter().map(|byte| i32::from(*byte as i8)));
        }
        (2, Endian::Little) => {
            let pairs = bytes.chunks_exact(2);
            samples.extend(pairs.map(|pair| i32::from(i16::from_le_bytes([pair[0], pair[1]]))));
        }
        (2, Endian::Big) => {
            let pairs = bytes.chunks_exact(2);
            samples.extend(pairs.map(|pair| i32::from(i16::from_be_bytes([pair[0], pair[1]]))));
        }
        (3, Endian::Little) => {
            let triples = bytes.chunks_exact(3);
            samples.extend(
                triples.map(|triple| i32::from_le_bytes([0, triple[0], triple[1], triple[2]]) >> 8),
            );
        }
        (3, Endian::Big) => {
            let triples = bytes.chunks_exact(3);
            samples.extend(
                triples.map(|triple| i32::from_be_bytes([triple[0], triple[1], triple[2], 0]) >> 8),
            );
        }
        (_, Endian::Little) => {
            let quads = bytes.chunks_exact(4);
            samples
                .extend(quads.map(|quad| i32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]])));
        }
        (_, Endian::Big) => {
            let quads = bytes.chunks_exact(4);
            samples
                .extend(quads.map(|quad| i32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]])));
        }
    }
    if packing.padding == 0 {
        return false;
    }
    let mask = (1i32 << packing.padding) - 1;
    let mut dropped = 0i32;
    for sample in &mut samples[start..] {
        dropped |= *sample & mask;
        *sample >>= packing.padding;
    }
    dropped != 0
}

/// Grows `bytes` by `count` pieces of `SIZE` bytes and returns them to
/// be filled: one allocation, and a loop the compiler can turn into
/// vector code, where pushing a byte at a time is neither.
fn pieces<const SIZE: usize>(
    bytes: &mut Vec<u8>,
    count: usize,
) -> std::slice::ChunksExactMut<'_, u8> {
    let start = bytes.len();
    bytes.resize(start + count * SIZE, 0);
    bytes[start..].chunks_exact_mut(SIZE)
}

/// Writes `samples` onto the end of `bytes` in the container's layout.
pub fn pack(samples: &[i32], packing: Packing, bytes: &mut Vec<u8>) {
    let shift = packing.padding;
    let count = samples.len();
    match (packing.bytes, packing.endian) {
        (1, _) if packing.offset_binary => {
            bytes.extend(samples.iter().map(|sample| ((sample << shift) + 128) as u8));
        }
        (1, _) => {
            bytes.extend(samples.iter().map(|sample| (sample << shift) as u8));
        }
        (2, Endian::Little) => {
            for (piece, sample) in pieces::<2>(bytes, count).zip(samples) {
                piece.copy_from_slice(&((sample << shift) as i16).to_le_bytes());
            }
        }
        (2, Endian::Big) => {
            for (piece, sample) in pieces::<2>(bytes, count).zip(samples) {
                piece.copy_from_slice(&((sample << shift) as i16).to_be_bytes());
            }
        }
        (3, Endian::Little) => {
            for (piece, sample) in pieces::<3>(bytes, count).zip(samples) {
                let [low, middle, high, _] = (sample << shift).to_le_bytes();
                piece.copy_from_slice(&[low, middle, high]);
            }
        }
        (3, Endian::Big) => {
            for (piece, sample) in pieces::<3>(bytes, count).zip(samples) {
                let [low, middle, high, _] = (sample << shift).to_le_bytes();
                piece.copy_from_slice(&[high, middle, low]);
            }
        }
        (_, Endian::Little) => {
            for (piece, sample) in pieces::<4>(bytes, count).zip(samples) {
                piece.copy_from_slice(&(sample << shift).to_le_bytes());
            }
        }
        (_, Endian::Big) => {
            for (piece, sample) in pieces::<4>(bytes, count).zip(samples) {
                piece.copy_from_slice(&(sample << shift).to_be_bytes());
            }
        }
    }
}

/// Reads every whole 32-bit float in `bytes` onto the end of `samples`,
/// bit for bit.
pub fn unpack_f32(bytes: &[u8], endian: Endian, samples: &mut Vec<f32>) {
    let quads = bytes.chunks_exact(4);
    match endian {
        Endian::Little => samples
            .extend(quads.map(|quad| f32::from_le_bytes([quad[0], quad[1], quad[2], quad[3]]))),
        Endian::Big => samples
            .extend(quads.map(|quad| f32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]]))),
    }
}

/// Reads every whole 64-bit float in `bytes` onto the end of `samples`.
pub fn unpack_f64(bytes: &[u8], endian: Endian, samples: &mut Vec<f64>) {
    let octets = bytes.chunks_exact(8);
    let array = |octet: &[u8]| {
        [
            octet[0], octet[1], octet[2], octet[3], octet[4], octet[5], octet[6], octet[7],
        ]
    };
    match endian {
        Endian::Little => samples.extend(octets.map(|octet| f64::from_le_bytes(array(octet)))),
        Endian::Big => samples.extend(octets.map(|octet| f64::from_be_bytes(array(octet)))),
    }
}

pub fn pack_f32(samples: &[f32], endian: Endian, bytes: &mut Vec<u8>) {
    let target = pieces::<4>(bytes, samples.len());
    match endian {
        Endian::Little => {
            for (piece, sample) in target.zip(samples) {
                piece.copy_from_slice(&sample.to_le_bytes());
            }
        }
        Endian::Big => {
            for (piece, sample) in target.zip(samples) {
                piece.copy_from_slice(&sample.to_be_bytes());
            }
        }
    }
}

pub fn pack_f64(samples: &[f64], endian: Endian, bytes: &mut Vec<u8>) {
    let target = pieces::<8>(bytes, samples.len());
    match endian {
        Endian::Little => {
            for (piece, sample) in target.zip(samples) {
                piece.copy_from_slice(&sample.to_le_bytes());
            }
        }
        Endian::Big => {
            for (piece, sample) in target.zip(samples) {
                piece.copy_from_slice(&sample.to_be_bytes());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_integer_layout_round_trips_its_extremes() {
        for bits in 1..=32u8 {
            let low = if bits == 32 {
                i32::MIN
            } else {
                -(1i32 << (bits - 1))
            };
            let high = if bits == 32 {
                i32::MAX
            } else {
                (1i32 << (bits - 1)) - 1
            };
            let samples = [low, -1, 0, 1.min(high), high];
            for endian in [Endian::Little, Endian::Big] {
                for offset_binary in [false, true] {
                    let packing = Packing::new(bits, endian, offset_binary);
                    let mut bytes = Vec::new();
                    pack(&samples, packing, &mut bytes);
                    assert_eq!(bytes.len(), samples.len() * packing.bytes);
                    let mut back = Vec::new();
                    let dropped = unpack(&bytes, packing, &mut back);
                    assert_eq!(back, samples, "{bits} bits {endian:?}");
                    assert!(!dropped);
                }
            }
        }
    }

    #[test]
    fn the_layouts_are_the_containers() {
        let mut bytes = Vec::new();
        pack(&[-2, 1], Packing::new(8, Endian::Little, true), &mut bytes);
        assert_eq!(bytes, [126, 129]);
        bytes.clear();
        pack(
            &[0x1234, -2],
            Packing::new(16, Endian::Big, false),
            &mut bytes,
        );
        assert_eq!(bytes, [0x12, 0x34, 0xFF, 0xFE]);
        bytes.clear();
        pack(
            &[0x12345],
            Packing::new(20, Endian::Little, false),
            &mut bytes,
        );
        assert_eq!(bytes, [0x50, 0x34, 0x12]);
        bytes.clear();
        pack(&[0x12345], Packing::new(20, Endian::Big, false), &mut bytes);
        assert_eq!(bytes, [0x12, 0x34, 0x50]);
    }

    #[test]
    fn bits_set_in_the_padding_are_reported() {
        let mut samples = Vec::new();
        let packing = Packing::new(20, Endian::Little, false);
        assert!(unpack(&[0x51, 0x34, 0x12], packing, &mut samples));
        assert_eq!(samples, [0x12345]);
    }

    #[test]
    fn floats_keep_their_bits() {
        let quiet = f32::from_bits(0x7FC0_0001);
        let signalling = f32::from_bits(0x7F80_0001);
        let samples = [0.5f32, -0.0, f32::INFINITY, quiet, signalling];
        for endian in [Endian::Little, Endian::Big] {
            let mut bytes = Vec::new();
            pack_f32(&samples, endian, &mut bytes);
            let mut back = Vec::new();
            unpack_f32(&bytes, endian, &mut back);
            let bits = |values: &[f32]| {
                values
                    .iter()
                    .map(|value| value.to_bits())
                    .collect::<Vec<_>>()
            };
            assert_eq!(bits(&back), bits(&samples));
        }
        let doubles = [0.1f64, -1.0, f64::from_bits(0x7FF0_0000_0000_0001)];
        for endian in [Endian::Little, Endian::Big] {
            let mut bytes = Vec::new();
            pack_f64(&doubles, endian, &mut bytes);
            let mut back = Vec::new();
            unpack_f64(&bytes, endian, &mut back);
            let bits = |values: &[f64]| {
                values
                    .iter()
                    .map(|value| value.to_bits())
                    .collect::<Vec<_>>()
            };
            assert_eq!(bits(&back), bits(&doubles));
        }
    }
}
