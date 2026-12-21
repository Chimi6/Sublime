//! Bits of a video bitstream's headers, read most significant first,
//! with the Exp-Golomb codes of H.264 and HEVC parameter sets and the
//! removal of their emulation prevention bytes.

/// Why a header could not be read: it ended early, or a value in it is
/// outside what the standard allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Short;

/// A NAL unit's payload without its emulation prevention bytes (the
/// `03` of `00 00 03`): the RBSP.
pub fn rbsp(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for &byte in payload {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// A reader of bits.
pub struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, at: 0 }
    }

    /// The bits read so far.
    pub fn position(&self) -> usize {
        self.at
    }

    /// The bits left.
    pub fn left(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.at)
    }

    pub fn bit(&mut self) -> Result<bool, Short> {
        let byte = self.data.get(self.at / 8).ok_or(Short)?;
        let bit = (byte >> (7 - self.at % 8)) & 1;
        self.at += 1;
        Ok(bit == 1)
    }

    /// `count` bits (32 at most) as a number.
    pub fn bits(&mut self, count: u32) -> Result<u32, Short> {
        if count > 32 {
            return Err(Short);
        }
        let mut value = 0u64;
        for _ in 0..count {
            value = value << 1 | u64::from(self.bit()?);
        }
        Ok(value as u32)
    }

    pub fn skip(&mut self, count: usize) -> Result<(), Short> {
        if count > self.left() {
            return Err(Short);
        }
        self.at += count;
        Ok(())
    }

    /// Moves on to the next whole byte.
    pub fn align(&mut self) {
        self.at = self.at.div_ceil(8) * 8;
    }

    /// An unsigned Exp-Golomb code.
    pub fn ue(&mut self) -> Result<u32, Short> {
        let mut zeros = 0;
        while !self.bit()? {
            zeros += 1;
            if zeros >= 32 {
                return Err(Short);
            }
        }
        let rest = self.bits(zeros)?;
        Ok((1u32 << zeros) - 1 + rest)
    }

    /// A signed Exp-Golomb code.
    pub fn se(&mut self) -> Result<i32, Short> {
        let code = self.ue()?;
        let magnitude = code.div_ceil(2) as i32;
        Ok(if code % 2 == 1 { magnitude } else { -magnitude })
    }

    /// An unsigned code that must be at most `most`.
    pub fn ue_within(&mut self, most: u32) -> Result<u32, Short> {
        let value = self.ue()?;
        if value > most {
            return Err(Short);
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_golomb_codes_read() {
        // 1, 010, 011, 00100, 00101: 0, 1, 2, 3, 4
        let data = [0b1010_0110, 0b0100_0010, 0b1000_0000];
        let mut bits = Bits::new(&data);
        let values: Vec<u32> = (0..5).map(|_| bits.ue().unwrap()).collect();
        assert_eq!(values, [0, 1, 2, 3, 4]);
        let mut bits = Bits::new(&data);
        let values: Vec<i32> = (0..5).map(|_| bits.se().unwrap()).collect();
        assert_eq!(values, [0, 1, -1, 2, -2]);
    }

    #[test]
    fn emulation_prevention_is_removed() {
        assert_eq!(rbsp(&[0, 0, 3, 1, 0, 0, 3]), [0, 0, 1, 0, 0]);
        assert_eq!(rbsp(&[0, 3, 0, 0, 0, 3]), [0, 3, 0, 0, 0]);
    }

    #[test]
    fn a_header_cut_short_is_an_error() {
        let mut bits = Bits::new(&[0]);
        assert_eq!(bits.ue(), Err(Short));
        assert_eq!(Bits::new(&[]).bit(), Err(Short));
    }
}
