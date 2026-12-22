//! WAV: RIFF/WAVE, the audio hub's file form. Integer PCM of 1 to 32
//! bits, IEEE float of 32 and 64, the extensible header (valid bits and
//! the speaker mask), RF64/BW64 for files past 4 GiB, tags in a
//! `LIST`/`INFO` chunk and an `id3 ` chunk. Knows nothing of conversion:
//! `read_wav` fills an `AudioSink`, `WavWriter` is one.

pub mod locate;
mod reader;
mod writer;

pub use reader::read_wav;
pub use writer::WavWriter;

use crate::audio::TagKey;

/// Integer PCM.
const FORMAT_PCM: u16 = 1;
/// IEEE float.
const FORMAT_FLOAT: u16 = 3;
/// The format is in the extension's sub-format GUID.
const FORMAT_EXTENSIBLE: u16 = 0xFFFE;

/// What follows the format tag in a sub-format GUID that stands for a
/// plain format tag.
const GUID_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71,
];

/// `INFO` identifiers and the fields they are. An identifier not listed
/// is kept under its own name.
const INFO_FIELDS: [(&[u8; 4], &str); 16] = [
    (b"INAM", "TITLE"),
    (b"IART", "ARTIST"),
    (b"IPRD", "ALBUM"),
    (b"ITRK", "TRACKNUMBER"),
    (b"ICRD", "DATE"),
    (b"IGNR", "GENRE"),
    (b"ICMT", "COMMENT"),
    (b"ICOP", "COPYRIGHT"),
    (b"ISFT", "ENCODER"),
    (b"IENG", "ENGINEER"),
    (b"ITCH", "ENCODED_BY"),
    (b"ISBJ", "SUBJECT"),
    (b"IKEY", "KEYWORDS"),
    (b"ILNG", "LANGUAGE"),
    (b"IMED", "MEDIUM"),
    (b"ISRC", "SOURCE"),
];

fn info_key(identifier: [u8; 4]) -> TagKey {
    // Some writers use IPRT or the ID3 spelling for the track number.
    if &identifier == b"IPRT" || &identifier == b"TRCK" {
        return TagKey::Track;
    }
    match INFO_FIELDS.iter().find(|(known, _)| **known == identifier) {
        Some((_, name)) => TagKey::from_name(name),
        None => TagKey::from_name(&String::from_utf8_lossy(&identifier)),
    }
}

fn info_identifier(key: &TagKey) -> Option<[u8; 4]> {
    let name = key.name();
    INFO_FIELDS
        .iter()
        .find(|(_, field)| *field == name)
        .map(|(identifier, _)| **identifier)
}
