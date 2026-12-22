//! What a decoder is set up with: the AudioSpecificConfig an MP4 file
//! carries in its `esds` box (ISO/IEC 14496-3, 1.6.2.1), and the header
//! of an ADTS frame (1.A.2), which says the same in fewer bits.

use crate::audio::AudioError;
use crate::io::mp3::bits::{BitReader, BitWriter};

/// The sampling frequencies an index names.
pub const SAMPLE_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

/// The object types this module names.
pub const OBJECT_MAIN: u8 = 1;
pub const OBJECT_LC: u8 = 2;
pub const OBJECT_SBR: u8 = 5;
pub const OBJECT_PS: u8 = 29;

/// Whether the setup says a tool is used, says it is not, or leaves it
/// to the stream to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Absent,
    Present,
    Unstated,
}

/// One element a program configuration lists: a pair or a single
/// channel, and the tag its element carries in the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listed {
    pub pair: bool,
    pub tag: u8,
}

/// A program configuration element: the channel elements of a stream
/// whose arrangement is none of the numbered ones.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Program {
    pub front: Vec<Listed>,
    pub side: Vec<Listed>,
    pub back: Vec<Listed>,
    pub lfe: Vec<u8>,
}

impl Program {
    /// Reads one from `reader`, which stands after the element's
    /// identifier. `origin` is the bit the alignment before the comment
    /// counts from.
    pub fn read(reader: &mut BitReader<'_>, origin: usize) -> Program {
        // Tag, object type, sampling frequency index.
        reader.skip(4 + 2 + 4);
        let front = reader.read(4);
        let side = reader.read(4);
        let back = reader.read(4);
        let lfe = reader.read(2);
        let associated = reader.read(3);
        let coupling = reader.read(4);
        if reader.read_bool() {
            reader.skip(4);
        }
        if reader.read_bool() {
            reader.skip(4);
        }
        if reader.read_bool() {
            reader.skip(3);
        }
        let list = |count: u32, reader: &mut BitReader<'_>| -> Vec<Listed> {
            (0..count)
                .map(|_| {
                    let pair = reader.read_bool();
                    let tag = reader.read(4) as u8;
                    Listed { pair, tag }
                })
                .collect()
        };
        let front = list(front, reader);
        let side = list(side, reader);
        let back = list(back, reader);
        let lfe = (0..lfe).map(|_| reader.read(4) as u8).collect();
        reader.skip(4 * associated as usize);
        reader.skip(5 * coupling as usize);
        let past = (reader.position() - origin) % 8;
        if past != 0 {
            reader.skip(8 - past);
        }
        let comment = reader.read(8);
        reader.skip(8 * comment as usize);
        Program {
            front,
            side,
            back,
            lfe,
        }
    }

    /// The channels the program's elements hold.
    pub fn channels(&self) -> usize {
        let of = |list: &[Listed]| -> usize {
            list.iter()
                .map(|listed| if listed.pair { 2 } else { 1 })
                .sum()
        };
        of(&self.front) + of(&self.side) + of(&self.back) + self.lfe.len()
    }

    /// The numbered arrangement the program restates, if it is one.
    pub fn numbered(&self) -> Option<u8> {
        let shape =
            |list: &[Listed]| -> Vec<bool> { list.iter().map(|listed| listed.pair).collect() };
        let front = shape(&self.front);
        // Surround channels are listed at the side or at the back.
        let mut around = shape(&self.side);
        around.extend(shape(&self.back));
        let lfe = self.lfe.len();
        let found = match (front.as_slice(), around.as_slice(), lfe) {
            ([false], [], 0) => 1,
            ([true], [], 0) => 2,
            ([false, true], [], 0) => 3,
            ([false, true], [false], 0) => 4,
            ([false, true], [true], 0) => 5,
            ([false, true], [true], 1) => 6,
            ([false, true, true], [true], 1) => 7,
            _ => return None,
        };
        Some(found)
    }
}

/// A stream's setup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The object type of the core: `OBJECT_LC` for everything decoded.
    pub object_type: u8,
    /// The core's sampling frequency and the index its tables go by.
    pub sample_rate: u32,
    pub frequency_index: usize,
    /// The numbered channel arrangement; zero when `program` gives it.
    pub channel_config: u8,
    pub program: Option<Program>,
    /// Spectral band replication and parametric stereo.
    pub sbr: Signal,
    pub ps: Signal,
    /// The output's sampling frequency when the setup states one for
    /// band replication.
    pub extension_rate: Option<u32>,
}

/// The index whose tables a sampling frequency uses (4.5.1.1, table
/// 4.82): its own when it is a listed frequency, the nearest otherwise.
fn index_of(sample_rate: u32) -> usize {
    const FLOORS: [u32; 11] = [
        92017, 75132, 55426, 46009, 37566, 27713, 23004, 18783, 13856, 11502, 9391,
    ];
    FLOORS
        .iter()
        .position(|floor| sample_rate >= *floor)
        .unwrap_or(11)
}

fn read_object_type(reader: &mut BitReader<'_>) -> u8 {
    let short = reader.read(5);
    if short == 31 {
        return (32 + reader.read(6)) as u8;
    }
    short as u8
}

fn read_rate(reader: &mut BitReader<'_>) -> Result<(u32, usize), AudioError> {
    let index = reader.read(4) as usize;
    if index == 15 {
        let rate = reader.read(24);
        if rate == 0 {
            return Err(AudioError::malformed(
                "the AAC setup states a sampling frequency of zero",
            ));
        }
        return Ok((rate, index_of(rate)));
    }
    match SAMPLE_RATES.get(index) {
        Some(rate) => Ok((*rate, index)),
        None => Err(AudioError::malformed(
            "the AAC setup names a sampling frequency that does not exist",
        )),
    }
}

impl Config {
    /// Reads an AudioSpecificConfig.
    pub fn parse(setup: &[u8]) -> Result<Config, AudioError> {
        if setup.len() < 2 {
            return Err(AudioError::malformed(
                "the AAC setup is shorter than two bytes",
            ));
        }
        let total = setup.len() * 8;
        let mut reader = BitReader::new(setup);
        let mut object_type = read_object_type(&mut reader);
        let (sample_rate, frequency_index) = read_rate(&mut reader)?;
        let channel_config = reader.read(4) as u8;
        let mut sbr = Signal::Unstated;
        let mut ps = Signal::Unstated;
        let mut extension_rate = None;
        if object_type == OBJECT_SBR || object_type == OBJECT_PS {
            // The rate read first is the core's; the one that follows
            // is the output's, and then the core's own object type.
            sbr = Signal::Present;
            if object_type == OBJECT_PS {
                ps = Signal::Present;
            }
            let (rate, _) = read_rate(&mut reader)?;
            extension_rate = Some(rate);
            object_type = read_object_type(&mut reader);
        }
        if object_type != OBJECT_LC {
            let what = match object_type {
                OBJECT_MAIN => "AAC Main profile".to_string(),
                3 => "AAC SSR (scalable sampling rate)".to_string(),
                4 => "AAC LTP (long term prediction)".to_string(),
                17 | 19 | 20 => "error resilient AAC".to_string(),
                23 => "AAC-LD (low delay)".to_string(),
                39 => "AAC-ELD (enhanced low delay)".to_string(),
                42 => "xHE-AAC (USAC)".to_string(),
                other => format!("MPEG-4 audio object type {other}"),
            };
            return Err(AudioError::unsupported(format!(
                "{what} is not decoded: only AAC-LC, alone or with spectral band replication and parametric stereo (HE-AAC), is"
            )));
        }
        // GASpecificConfig.
        if reader.read_bool() {
            return Err(AudioError::unsupported(
                "AAC with frames of 960 samples is not decoded",
            ));
        }
        if reader.read_bool() {
            reader.skip(14);
        }
        let extension = reader.read_bool();
        let mut program = None;
        if channel_config == 0 {
            let read = Program::read(&mut reader, 0);
            if reader.position() > total {
                return Err(AudioError::malformed(
                    "the AAC setup ends inside its program configuration",
                ));
            }
            program = Some(read);
        }
        if extension {
            reader.skip(1);
        }
        if reader.position() > total {
            return Err(AudioError::malformed("the AAC setup is cut short"));
        }
        // What follows may say, for decoders that know to look, that
        // the stream has band replication (1.6.5.2: backward compatible
        // explicit signalling).
        if sbr == Signal::Unstated {
            while total.saturating_sub(reader.position()) > 15 {
                if reader.window() >> 53 != 0x2B7 {
                    reader.skip(1);
                    continue;
                }
                reader.skip(11);
                let extension_type = read_object_type(&mut reader);
                if extension_type == OBJECT_SBR {
                    if reader.read_bool() {
                        let (rate, _) = read_rate(&mut reader)?;
                        if rate == sample_rate {
                            // Band replication that does not double the
                            // rate: left to the stream.
                        } else {
                            sbr = Signal::Present;
                            extension_rate = Some(rate);
                        }
                    } else {
                        sbr = Signal::Absent;
                    }
                }
                if total.saturating_sub(reader.position()) > 11 && reader.read(11) == 0x548 {
                    ps = if reader.read_bool() {
                        Signal::Present
                    } else {
                        Signal::Absent
                    };
                }
                break;
            }
        }
        if sbr == Signal::Absent {
            ps = Signal::Absent;
        }
        let config = Config {
            object_type,
            sample_rate,
            frequency_index,
            channel_config,
            program,
            sbr,
            ps,
            extension_rate,
        };
        config.channels()?;
        Ok(config)
    }

    /// The channels the core decodes.
    pub fn channels(&self) -> Result<usize, AudioError> {
        let channels = match (self.channel_config, &self.program) {
            (0, Some(program)) => program.channels(),
            (1..=6, _) => usize::from(self.channel_config),
            (7, _) => 8,
            (11, _) => 7,
            (12, _) => 8,
            (other, _) => {
                return Err(AudioError::unsupported(format!(
                    "AAC channel configuration {other} is not decoded"
                )));
            }
        };
        if channels == 0 || channels > 8 {
            return Err(AudioError::unsupported(format!(
                "an AAC stream of {channels} channels is not decoded"
            )));
        }
        Ok(channels)
    }

    /// Whether band replication is decoded: the setup says the stream
    /// has it, at twice the core's rate (band replication that keeps the
    /// core's rate is not decoded).
    pub fn replicated(&self) -> bool {
        self.sbr == Signal::Present
            && self
                .extension_rate
                .is_none_or(|rate| rate > self.sample_rate)
    }

    /// The rate the decoder gives: the core's, or twice it with band
    /// replication.
    pub fn output_rate(&self) -> u32 {
        if self.replicated() {
            self.sample_rate.saturating_mul(2)
        } else {
            self.sample_rate
        }
    }

    /// The frames a raw data block decodes to.
    pub fn frames_per_block(&self) -> usize {
        if self.replicated() { 2048 } else { 1024 }
    }

    /// Whether parametric stereo makes a single channel two.
    pub fn parametric(&self) -> bool {
        self.replicated() && self.ps == Signal::Present && self.channels().ok() == Some(1)
    }

    /// Whether what the stream decodes to waits on its first frame:
    /// band replication is neither stated nor ruled out, or a single
    /// channel's parametric stereo is not.
    pub fn unsettled(&self) -> bool {
        let mono = self.channels().ok() == Some(1);
        self.sbr == Signal::Unstated || (self.replicated() && self.ps == Signal::Unstated && mono)
    }

    /// The setup restated with band replication and parametric stereo
    /// said outright (backward compatible signalling, 1.6.5.2): what a
    /// stream settled by its first frame is described by from then on.
    /// None for a stream whose channels a program configuration
    /// arranges, which is not restated.
    pub fn explicit(&self) -> Option<Vec<u8>> {
        if self.channel_config == 0 || self.program.is_some() {
            return None;
        }
        let mut writer = BitWriter::new();
        let write_rate = |writer: &mut BitWriter, rate: u32| match SAMPLE_RATES
            .iter()
            .position(|listed| *listed == rate)
        {
            Some(index) => writer.write(index as u32, 4),
            None => {
                writer.write(15, 4);
                writer.write(rate & 0xFF_FFFF, 24);
            }
        };
        writer.write(u32::from(OBJECT_LC), 5);
        write_rate(&mut writer, self.sample_rate);
        writer.write(u32::from(self.channel_config), 4);
        // GASpecificConfig: 1024 samples a frame, no core coder, no
        // extension.
        writer.write(0, 3);
        writer.write(0x2B7, 11);
        writer.write(u32::from(OBJECT_SBR), 5);
        let present = self.sbr == Signal::Present;
        writer.write(u32::from(present), 1);
        if present {
            let rate = self
                .extension_rate
                .unwrap_or(self.sample_rate.saturating_mul(2));
            write_rate(&mut writer, rate);
            writer.write(0x548, 11);
            writer.write(u32::from(self.ps == Signal::Present), 1);
        }
        Some(writer.finish())
    }

    /// The setup an ADTS header amounts to: two bytes of
    /// AudioSpecificConfig.
    pub fn from_adts(header: &AdtsHeader) -> [u8; 2] {
        let object_type = u16::from(header.profile) + 1;
        let index = header.frequency_index as u16;
        let channels = u16::from(header.channel_config);
        let word = (object_type << 11) | (index << 7) | (channels << 3);
        word.to_be_bytes()
    }
}

/// The header of an ADTS frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdtsHeader {
    /// The object type less one.
    pub profile: u8,
    pub frequency_index: usize,
    pub channel_config: u8,
    /// Whether a checksum follows the header.
    pub protected: bool,
    /// The whole frame, header included.
    pub frame_bytes: usize,
    /// The raw data blocks in the frame, one to four.
    pub blocks: usize,
}

impl AdtsHeader {
    /// The bytes of a header without a checksum.
    pub const BYTES: usize = 7;

    /// Reads the header at the start of `bytes`: None when they are not
    /// one.
    pub fn parse(bytes: &[u8]) -> Option<AdtsHeader> {
        let head = bytes.get(..AdtsHeader::BYTES)?;
        // Twelve bits of sync, and a layer field that is always zero.
        if head[0] != 0xFF || head[1] & 0xF6 != 0xF0 {
            return None;
        }
        let protected = head[1] & 1 == 0;
        let profile = head[2] >> 6;
        let frequency_index = usize::from((head[2] >> 2) & 0xF);
        if frequency_index >= SAMPLE_RATES.len() {
            return None;
        }
        let channel_config = ((head[2] & 1) << 2) | (head[3] >> 6);
        let frame_bytes = (usize::from(head[3] & 3) << 11)
            | (usize::from(head[4]) << 3)
            | usize::from(head[5] >> 5);
        let blocks = usize::from(head[6] & 3) + 1;
        let header_bytes = AdtsHeader::BYTES + if protected { 2 } else { 0 };
        if frame_bytes < header_bytes {
            return None;
        }
        Some(AdtsHeader {
            profile,
            frequency_index,
            channel_config,
            protected,
            frame_bytes,
            blocks,
        })
    }

    /// Where the frame's first raw data block starts.
    pub fn payload_start(&self) -> usize {
        let checksum = if self.protected { 2 } else { 0 };
        // With several blocks and a checksum, each block but the first
        // has its position listed before the header's checksum.
        let positions = if self.protected {
            2 * (self.blocks - 1)
        } else {
            0
        };
        AdtsHeader::BYTES + positions + checksum
    }

    /// Whether `other` is a frame of the same stream.
    pub fn same_stream(&self, other: &AdtsHeader) -> bool {
        self.profile == other.profile
            && self.frequency_index == other.frequency_index
            && self.channel_config == other.channel_config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_setup_reads() {
        // AAC-LC, 44.1 kHz, stereo.
        let config = Config::parse(&[0x12, 0x10]).unwrap();
        assert_eq!(config.object_type, OBJECT_LC);
        assert_eq!(config.sample_rate, 44100);
        assert_eq!(config.channel_config, 2);
        assert_eq!(config.sbr, Signal::Unstated);
    }

    #[test]
    fn band_replication_is_read_from_both_signallings() {
        // Hierarchical: SBR, 24 kHz core, stereo, 48 kHz output, LC.
        let config = Config::parse(&[0x2B, 0x11, 0x88, 0x00]).unwrap();
        assert_eq!(config.sbr, Signal::Present);
        assert_eq!(config.sample_rate, 24000);
        assert_eq!(config.extension_rate, Some(48000));
        // Backward compatible: LC at 24 kHz, then the sync extension.
        let config = Config::parse(&[0x13, 0x10, 0x56, 0xE5, 0x98]).unwrap();
        assert_eq!(config.sbr, Signal::Present);
        assert_eq!(config.extension_rate, Some(48000));
    }

    #[test]
    fn what_is_not_decoded_is_refused_by_name() {
        let error = Config::parse(&[0x0A, 0x10]).unwrap_err();
        assert!(error.to_string().contains("Main profile"));
        assert!(Config::parse(&[0x12]).is_err());
        assert!(Config::parse(&[0x17, 0x90]).is_err());
    }

    #[test]
    fn an_adts_header_says_what_a_setup_does() {
        let header = AdtsHeader::parse(&[0xFF, 0xF1, 0x50, 0x80, 0x2E, 0x7F, 0xFC]).unwrap();
        assert_eq!(header.profile, 1);
        assert_eq!(header.frequency_index, 4);
        assert_eq!(header.channel_config, 2);
        assert_eq!(header.frame_bytes, 371);
        assert_eq!(Config::from_adts(&header), [0x12, 0x10]);
        assert!(AdtsHeader::parse(&[0xFF, 0xFB, 0x50, 0x80, 0x2E, 0x7F, 0xFC]).is_none());
    }
}
