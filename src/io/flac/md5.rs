//! MD5, which FLAC uses as the signature of a stream's decoded samples
//! (not for security: to tell a decoder its output is what the encoder
//! was given).

const SHIFTS: [[u32; 4]; 4] = [
    [7, 12, 17, 22],
    [5, 9, 14, 20],
    [4, 11, 16, 23],
    [6, 10, 15, 21],
];

/// The sine-derived constants, `floor(2^32 * abs(sin(i + 1)))`.
const SINES: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

#[derive(Clone)]
pub struct Md5 {
    state: [u32; 4],
    /// Bytes waiting for a whole 64-byte block.
    pending: [u8; 64],
    pending_length: usize,
    length: u64,
}

impl Default for Md5 {
    fn default() -> Md5 {
        Md5 {
            state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476],
            pending: [0; 64],
            pending_length: 0,
            length: 0,
        }
    }
}

/// One step. The value mixed from the other three words is the last
/// to be ready (it waits on the step before), so it is added last: the
/// rest of the sum is done while it is still being made.
#[inline(always)]
fn step(mixed: u32, a: u32, b: u32, word: u32, sine: u32, shift: u32) -> u32 {
    a.wrapping_add(word)
        .wrapping_add(sine)
        .wrapping_add(mixed)
        .rotate_left(shift)
        .wrapping_add(b)
}

/// Each round is its own loop of sixteen steps with its own mixing
/// function and word order, so the compiler unrolls it with every
/// index, constant and rotation known.
fn compress(state: &mut [u32; 4], block: &[u8; 64]) {
    let mut words = [0u32; 16];
    for (word, bytes) in words.iter_mut().zip(block.chunks_exact(4)) {
        *word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }
    let [mut a, mut b, mut c, mut d] = *state;
    for index in 0..16 {
        let mixed = d ^ (b & (c ^ d));
        let next = step(
            mixed,
            a,
            b,
            words[index],
            SINES[index],
            SHIFTS[0][index % 4],
        );
        (a, d, c, b) = (d, c, b, next);
    }
    for index in 0..16 {
        let mixed = c ^ (d & (b ^ c));
        let word = words[(5 * index + 1) % 16];
        let next = step(mixed, a, b, word, SINES[16 + index], SHIFTS[1][index % 4]);
        (a, d, c, b) = (d, c, b, next);
    }
    for index in 0..16 {
        let mixed = b ^ c ^ d;
        let word = words[(3 * index + 5) % 16];
        let next = step(mixed, a, b, word, SINES[32 + index], SHIFTS[2][index % 4]);
        (a, d, c, b) = (d, c, b, next);
    }
    for index in 0..16 {
        let mixed = c ^ (b | !d);
        let word = words[(7 * index) % 16];
        let next = step(mixed, a, b, word, SINES[48 + index], SHIFTS[3][index % 4]);
        (a, d, c, b) = (d, c, b, next);
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
}

impl Md5 {
    pub fn update(&mut self, mut bytes: &[u8]) {
        self.length = self.length.wrapping_add(bytes.len() as u64);
        if self.pending_length > 0 {
            let room = 64 - self.pending_length;
            let taken = room.min(bytes.len());
            self.pending[self.pending_length..self.pending_length + taken]
                .copy_from_slice(&bytes[..taken]);
            self.pending_length += taken;
            bytes = &bytes[taken..];
            if self.pending_length < 64 {
                return;
            }
            let block = self.pending;
            compress(&mut self.state, &block);
            self.pending_length = 0;
        }
        let mut blocks = bytes.chunks_exact(64);
        for block in &mut blocks {
            let mut whole = [0u8; 64];
            whole.copy_from_slice(block);
            compress(&mut self.state, &whole);
        }
        let rest = blocks.remainder();
        self.pending[..rest.len()].copy_from_slice(rest);
        self.pending_length = rest.len();
    }

    pub fn finish(mut self) -> [u8; 16] {
        let bits = self.length.wrapping_mul(8);
        self.update(&[0x80]);
        while self.pending_length != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_le_bytes());
        let mut digest = [0u8; 16];
        for (bytes, word) in digest.chunks_exact_mut(4).zip(self.state) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        digest
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        let mut md5 = Md5::default();
        md5.update(bytes);
        md5.finish()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// RFC 1321's test suite.
    #[test]
    fn the_digests_are_rfc_1321s() {
        assert_eq!(hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(
            hex(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            ),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn pieces_of_any_size_give_the_same_digest() {
        let bytes: Vec<u8> = (0..1000u32).map(|index| (index * 31) as u8).collect();
        let mut whole = Md5::default();
        whole.update(&bytes);
        let expected = whole.finish();
        for piece in [1, 3, 63, 64, 65, 200] {
            let mut md5 = Md5::default();
            for part in bytes.chunks(piece) {
                md5.update(part);
            }
            assert_eq!(md5.finish(), expected);
        }
    }
}
