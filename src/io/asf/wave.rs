//! The WAVEFORMATEX an audio stream is described by, and the names of the
//! codecs its format tag may say.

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
