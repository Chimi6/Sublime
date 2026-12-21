//! Access units put into ADTS frames as they are (ISO/IEC 14496-3,
//! 1.A.2), and taken out of them: a stream copy between an MP4,
//! Matroska or MPEG-TS track and a `.aac` file, nothing decoded.
//!
//! An ADTS header restates the setup in fewer bits: the object type less
//! one in two bits (Main, LC, SSR, LTP), one of the thirteen listed
//! sampling frequencies, a channel configuration of 0 to 7, frames of
//! 1024 samples. A setup it cannot say (another object type, a rate of
//! its own, 960-sample frames, a configuration past 7) is not framed.
//! HE-AAC is framed by its core, as FFmpeg frames it: the core's object
//! type (LC) and rate, the band replication and parametric stereo left
//! for the decoder to find in the stream (implicit signalling), which is
//! how an ADTS stream carries them.
//!
//! A setup of channel configuration 0 arranges the channels by a
//! program configuration element, which an ADTS header cannot hold: as
//! FFmpeg does, the element is put at the start of the first frame's
//! raw data block, ahead of the access unit's own bytes, unless the
//! access unit already starts with one. A decoder reads the arrangement
//! from there; every other frame is the access unit as it was.

use super::config::{AdtsHeader, SAMPLE_RATES};
use crate::io::mp3::bits::{BitReader, BitWriter};

/// The most bytes an ADTS frame can be: its length has 13 bits.
pub const MAX_FRAME_BYTES: usize = 0x1FFF;

/// The identifier of a program configuration element.
const PROGRAM_ELEMENT: u32 = 5;

/// The header of one ADTS frame of `length` bytes (the header's seven
/// included), without a checksum, of one raw data block. `profile` is
/// the object type less one.
pub fn header(profile: u8, rate_index: usize, channels: u8, length: usize) -> [u8; 7] {
    let length = length.min(MAX_FRAME_BYTES) as u64;
    let mut bits = 0u64;
    let mut put = |value: u64, count: u32| {
        bits = (bits << count) | (value & ((1 << count) - 1));
    };
    put(0xFFF, 12);
    // MPEG-4, layer 0, no CRC.
    put(0, 1);
    put(0, 2);
    put(1, 1);
    put(u64::from(profile), 2);
    put(rate_index as u64, 4);
    put(0, 1);
    put(u64::from(channels), 3);
    // Original, home, and the two copyright bits.
    put(0, 4);
    put(length, 13);
    // A variable rate's buffer fullness, and one block in the frame.
    put(0x7FF, 11);
    put(0, 2);
    let bytes = bits.to_be_bytes();
    let mut header = [0u8; 7];
    header.copy_from_slice(&bytes[1..8]);
    header
}

/// Puts the access units of one stream into ADTS frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Framer {
    profile: u8,
    rate_index: usize,
    channels: u8,
    /// A program configuration element, byte-aligned, to put ahead of
    /// the first access unit: until the first frame is written.
    program: Option<Vec<u8>>,
}

fn read_object_type(reader: &mut BitReader<'_>) -> u32 {
    let short = reader.read(5);
    if short == 31 {
        return 32 + reader.read(6);
    }
    short
}

/// A rate index an ADTS header can state.
fn read_index(reader: &mut BitReader<'_>) -> Result<usize, String> {
    let index = reader.read(4) as usize;
    if index >= SAMPLE_RATES.len() {
        return Err("its sampling frequency is not one of those an ADTS header lists".to_string());
    }
    Ok(index)
}

impl Framer {
    /// The framer for the stream an AudioSpecificConfig describes; why
    /// not, in words that follow "the AAC stream is not copied into
    /// ADTS frames: ", when an ADTS header cannot say it.
    pub fn new(setup: &[u8]) -> Result<Framer, String> {
        let total = setup.len() * 8;
        if total < 16 {
            return Err("its setup is shorter than two bytes".to_string());
        }
        let mut reader = BitReader::new(setup);
        let mut object_type = read_object_type(&mut reader);
        let rate_index = read_index(&mut reader)?;
        let channels = reader.read(4);
        if object_type == 5 || object_type == 29 {
            // Band replication stated outright: the core's rate came
            // first; the output's and the core's object type follow.
            if reader.read(4) == 15 {
                reader.skip(24);
            }
            object_type = read_object_type(&mut reader);
        }
        if !(1..=4).contains(&object_type) {
            return Err(format!(
                "its object type, {object_type}, is not one an ADTS header can state (Main, LC, SSR or LTP)"
            ));
        }
        if channels > 7 {
            return Err(format!(
                "its channel configuration, {channels}, is past what an ADTS header can state"
            ));
        }
        // GASpecificConfig.
        if reader.read_bool() {
            return Err("its frames are 960 samples, which ADTS cannot say".to_string());
        }
        if reader.read_bool() {
            reader.skip(14);
        }
        reader.skip(1);
        let program = if channels == 0 {
            let copied = copy_program(&mut reader);
            if reader.position() > total {
                return Err("its program configuration is cut short".to_string());
            }
            Some(copied)
        } else {
            None
        };
        if reader.position() > total {
            return Err("its setup is cut short".to_string());
        }
        Ok(Framer {
            profile: (object_type - 1) as u8,
            rate_index,
            channels: channels as u8,
            program,
        })
    }

    /// Appends `unit`, one access unit, to `out` as an ADTS frame.
    pub fn frame(&mut self, unit: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
        let program = self.program.take();
        // An access unit that starts with its own program configuration
        // needs none put ahead of it.
        let own = BitReader::new(unit).read(3) == PROGRAM_ELEMENT && !unit.is_empty();
        let ahead = match &program {
            Some(program) if !own => program.as_slice(),
            _ => &[],
        };
        let length = AdtsHeader::BYTES + ahead.len() + unit.len();
        if length > MAX_FRAME_BYTES {
            return Err(format!(
                "an access unit of {} bytes does not fit in an ADTS frame",
                unit.len()
            ));
        }
        out.extend_from_slice(&header(
            self.profile,
            self.rate_index,
            self.channels,
            length,
        ));
        out.extend_from_slice(ahead);
        out.extend_from_slice(unit);
        Ok(())
    }
}

/// Copies the program configuration element `reader` stands at (in a
/// setup, after the GASpecificConfig's flags) as the element a raw data
/// block starts with: its identifier, then its fields, aligned to a
/// byte of the block (not of the setup) before its comment.
fn copy_program(reader: &mut BitReader<'_>) -> Vec<u8> {
    let mut writer = BitWriter::new();
    writer.write(PROGRAM_ELEMENT, 3);
    let copy = |reader: &mut BitReader<'_>, writer: &mut BitWriter, count: u32| -> u32 {
        let value = reader.read(count);
        writer.write(value, count);
        value
    };
    // Tag, object type, frequency index.
    copy(reader, &mut writer, 4 + 2 + 4);
    let front = copy(reader, &mut writer, 4);
    let side = copy(reader, &mut writer, 4);
    let back = copy(reader, &mut writer, 4);
    let lfe = copy(reader, &mut writer, 2);
    let associated = copy(reader, &mut writer, 3);
    let coupling = copy(reader, &mut writer, 4);
    // The mono and stereo mixdowns and the matrix mixdown.
    for width in [4, 4, 3] {
        if copy(reader, &mut writer, 1) == 1 {
            copy(reader, &mut writer, width);
        }
    }
    for _ in 0..front + side + back {
        copy(reader, &mut writer, 5);
    }
    for _ in 0..lfe + associated {
        copy(reader, &mut writer, 4);
    }
    for _ in 0..coupling {
        copy(reader, &mut writer, 5);
    }
    // The setup's alignment is passed over, the block's written.
    let past = reader.position() % 8;
    if past != 0 {
        reader.skip(8 - past);
    }
    let past = writer.position() % 8;
    if past != 0 {
        writer.write(0, 8 - past as u32);
    }
    let comment = copy(reader, &mut writer, 8);
    for _ in 0..comment {
        copy(reader, &mut writer, 8);
    }
    writer.finish()
}

/// The access unit an ADTS frame holds: what follows its header (and
/// checksum). None for a frame of several raw data blocks, which an MP4
/// sample cannot hold as one, and for one whose bytes are cut short.
pub fn unframe(frame: &[u8]) -> Option<&[u8]> {
    let header = AdtsHeader::parse(frame)?;
    if header.blocks != 1 {
        return None;
    }
    frame.get(header.payload_start()..header.frame_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::aac::Config;

    #[test]
    fn a_header_reads_back() {
        let made = header(1, 4, 2, 300);
        let read = AdtsHeader::parse(&made).unwrap();
        assert_eq!(read.frame_bytes, 300);
        assert_eq!(read.channel_config, 2);
        assert_eq!(read.frequency_index, 4);
        assert_eq!(read.profile, 1);
        assert_eq!(read.blocks, 1);
        assert!(!read.protected);
    }

    #[test]
    fn lc_is_framed_as_its_setup_says() {
        // AAC-LC, 44.1 kHz, stereo.
        let mut framer = Framer::new(&[0x12, 0x10]).unwrap();
        let mut out = Vec::new();
        framer.frame(&[0x21, 0x00, 0x49], &mut out).unwrap();
        let read = AdtsHeader::parse(&out).unwrap();
        assert_eq!((read.profile, read.frequency_index), (1, 4));
        assert_eq!(read.channel_config, 2);
        assert_eq!(unframe(&out), Some(&[0x21, 0x00, 0x49][..]));
    }

    #[test]
    fn he_aac_is_framed_by_its_core() {
        // Object type 5, core 24 kHz (index 6), stereo, output 48 kHz
        // (index 3), core LC.
        let mut writer = BitWriter::new();
        for (value, count) in [(5, 5), (6, 4), (2, 4), (3, 4), (2, 5), (0, 3)] {
            writer.write(value, count);
        }
        let setup = writer.finish();
        let mut framer = Framer::new(&setup).unwrap();
        let mut out = Vec::new();
        framer.frame(&[1, 2, 3, 4], &mut out).unwrap();
        let read = AdtsHeader::parse(&out).unwrap();
        assert_eq!((read.profile, read.frequency_index), (1, 6));
        assert_eq!(read.channel_config, 2);
    }

    #[test]
    fn what_adts_cannot_say_is_refused() {
        // A rate of its own.
        assert!(Framer::new(&[0x17, 0x80, 0xAC, 0x44, 0x10]).is_err());
        // xHE-AAC (object type 42 by its escape).
        assert!(Framer::new(&[0xF9, 0x46, 0x10, 0x00]).is_err());
        // 960-sample frames.
        assert!(Framer::new(&[0x12, 0x14]).is_err());
        assert!(Framer::new(&[0x12]).is_err());
    }

    #[test]
    fn a_program_configuration_goes_ahead_of_the_first_unit_only() {
        // LC, 44.1 kHz, channel configuration 0, then a program of one
        // front pair, tag 0, and one back pair, tag 1.
        let mut writer = BitWriter::new();
        writer.write(2, 5);
        writer.write(4, 4);
        writer.write(0, 4);
        writer.write(0, 3);
        writer.write(0, 4);
        writer.write(1, 2);
        writer.write(4, 4);
        for count in [1, 0, 1] {
            writer.write(count, 4);
        }
        writer.write(0, 2 + 3 + 4 + 3);
        writer.write(0b10000, 5);
        writer.write(0b10001, 5);
        let past = writer.position() % 8;
        if past != 0 {
            writer.write(0, 8 - past as u32);
        }
        writer.write(0, 8);
        let setup = writer.finish();
        let config = Config::parse(&setup).unwrap();
        assert_eq!(config.channels().unwrap(), 4);
        let mut framer = Framer::new(&setup).unwrap();
        let unit = [0x20u8, 0x11, 0x22];
        let mut first = Vec::new();
        framer.frame(&unit, &mut first).unwrap();
        let mut second = Vec::new();
        framer.frame(&unit, &mut second).unwrap();
        assert_eq!(unframe(&second), Some(&unit[..]));
        let payload = unframe(&first).unwrap();
        assert!(payload.ends_with(&unit));
        // The element, read back from the block, is the setup's.
        let mut reader = BitReader::new(payload);
        assert_eq!(reader.read(3), PROGRAM_ELEMENT);
        let program = crate::io::aac::config::Program::read(&mut reader, 0);
        assert_eq!(Some(program), config.program);
        assert_eq!(reader.position(), (payload.len() - unit.len()) * 8);
        // A first unit with its own element is framed as it is.
        let mut framer = Framer::new(&setup).unwrap();
        let mut own = Vec::new();
        framer
            .frame(&payload[..payload.len() - unit.len()], &mut own)
            .unwrap();
        assert_eq!(unframe(&own).unwrap().len(), payload.len() - unit.len());
    }
}
