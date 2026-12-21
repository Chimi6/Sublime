//! AAC's `AudioSpecificConfig`, as far as a codec string and a
//! decoder's configuration go (ISO/IEC 14496-3, 1.6.2.1).

use super::bits::{Bits, Short};

/// What a setup states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setup {
    /// The audio object type first stated: 2 for AAC-LC, 5 for HE-AAC
    /// stated outright, 29 for HE-AAC v2.
    pub object: u8,
    /// The rate of what a decoder gives: the extension's where band
    /// replication is stated, else the core's.
    pub sample_rate: u32,
    /// Channels by the channel configuration; 0 where the setup leaves
    /// them to a program configuration.
    pub channels: u8,
}

const RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

fn object(bits: &mut Bits<'_>) -> Result<u8, Short> {
    let short = bits.bits(5)?;
    if short == 31 {
        return Ok(32 + bits.bits(6)? as u8);
    }
    Ok(short as u8)
}

fn rate(bits: &mut Bits<'_>) -> Result<u32, Short> {
    let index = bits.bits(4)?;
    if index == 15 {
        return bits.bits(24);
    }
    RATES.get(index as usize).copied().ok_or(Short)
}

fn read(config: &[u8]) -> Result<Setup, Short> {
    let mut bits = Bits::new(config);
    let object = object(&mut bits)?;
    let mut sample_rate = rate(&mut bits)?;
    let configuration = bits.bits(4)?;
    if matches!(object, 5 | 29) {
        sample_rate = rate(&mut bits)?;
    }
    let channels = match configuration {
        7 => 8,
        1..=6 => configuration as u8,
        _ => 0,
    };
    // Parametric stereo makes two channels of one.
    let channels = if object == 29 && channels == 1 {
        2
    } else {
        channels
    };
    Ok(Setup {
        object,
        sample_rate,
        channels,
    })
}

/// What an `AudioSpecificConfig` states; `None` when it is cut short.
pub fn setup(config: &[u8]) -> Option<Setup> {
    read(config).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setups_are_read() {
        let plain = setup(&[0x11, 0x90]).unwrap();
        assert_eq!(
            (plain.object, plain.sample_rate, plain.channels),
            (2, 48000, 2)
        );
        // HE-AAC stated outright: a 22,050 Hz core given at 44,100.
        let high = setup(&[0x2B, 0x92, 0x08, 0x00]).unwrap();
        assert_eq!(
            (high.object, high.sample_rate, high.channels),
            (5, 44100, 2)
        );
        assert_eq!(setup(&[0x11]), None);
    }
}
