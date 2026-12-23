//! The Header Object: a list of objects, each a GUID, its size and its
//! fields, all little-endian. Text is UTF-16.

use crate::audio::metadata::{Metadata, Picture, TagKey};
use crate::limits::Depth;

/// The bytes of an object's GUID and size.
pub const OBJECT_HEAD: usize = 24;

/// The bytes of a Data Object before its packets.
pub const DATA_HEAD: u64 = 50;

type Guid = [u8; 16];

/// A GUID as it is written in the specification, in the order its bytes
/// are stored.
const fn guid(first: u32, second: u16, third: u16, rest: [u8; 8]) -> Guid {
    let first = first.to_le_bytes();
    let second = second.to_le_bytes();
    let third = third.to_le_bytes();
    [
        first[0], first[1], first[2], first[3], second[0], second[1], third[0], third[1], rest[0],
        rest[1], rest[2], rest[3], rest[4], rest[5], rest[6], rest[7],
    ]
}

const HEADER: Guid = guid(
    0x75B2_2630,
    0x668E,
    0x11CF,
    [0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C],
);
pub const DATA: Guid = guid(
    0x75B2_2636,
    0x668E,
    0x11CF,
    [0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C],
);
const CONTENT_DESCRIPTION: Guid = guid(
    0x75B2_2633,
    0x668E,
    0x11CF,
    [0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C],
);
const FILE_PROPERTIES: Guid = guid(
    0x8CAB_DCA1,
    0xA947,
    0x11CF,
    [0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65],
);
const STREAM_PROPERTIES: Guid = guid(
    0xB7DC_0791,
    0xA9B7,
    0x11CF,
    [0x8E, 0xE6, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65],
);
const HEADER_EXTENSION: Guid = guid(
    0x5FBF_03B5,
    0xA92E,
    0x11CF,
    [0x8E, 0xE3, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65],
);
const MARKERS: Guid = guid(
    0xF487_CD01,
    0xA951,
    0x11CF,
    [0x8E, 0xE6, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65],
);
const SCRIPT_COMMANDS: Guid = guid(
    0x1EFB_1A30,
    0x0B62,
    0x11D0,
    [0xA3, 0x9B, 0x00, 0xA0, 0xC9, 0x03, 0x48, 0xF6],
);
const EXTENDED_CONTENT: Guid = guid(
    0xD2D0_A440,
    0xE307,
    0x11D2,
    [0x97, 0xF0, 0x00, 0xA0, 0xC9, 0x5E, 0xA8, 0x50],
);
const EXTENDED_STREAM: Guid = guid(
    0x14E6_A5CB,
    0xC672,
    0x4332,
    [0x83, 0x99, 0xA9, 0x69, 0x52, 0x06, 0x5B, 0x5A],
);
const METADATA: Guid = guid(
    0xC5F8_CBEA,
    0x5BAF,
    0x4877,
    [0x84, 0x67, 0xAA, 0x8C, 0x44, 0xFA, 0x4C, 0xCA],
);
const METADATA_LIBRARY: Guid = guid(
    0x4423_1C94,
    0x9498,
    0x49D1,
    [0xA1, 0x41, 0x1D, 0x13, 0x4E, 0x45, 0x70, 0x54],
);
pub const SIMPLE_INDEX: Guid = guid(
    0x3300_0890,
    0xE5B1,
    0x11CF,
    [0x89, 0xF4, 0x00, 0xA0, 0xC9, 0x03, 0x49, 0xCB],
);
/// The three forms of the object that says how a file is encrypted.
const ENCRYPTION: [Guid; 3] = [
    guid(
        0x2211_B3FB,
        0xBD23,
        0x11D2,
        [0xB4, 0xB7, 0x00, 0xA0, 0xC9, 0x55, 0xFC, 0x6E],
    ),
    guid(
        0x298A_E614,
        0x2622,
        0x4C17,
        [0xB9, 0x35, 0xDA, 0xE0, 0x7E, 0xE9, 0x28, 0x9C],
    ),
    guid(
        0x4305_8533,
        0x6981,
        0x49E6,
        [0x9B, 0x74, 0xAD, 0x12, 0xCB, 0x86, 0xD5, 0x8C],
    ),
];
const AUDIO_MEDIA: Guid = guid(
    0xF869_9E40,
    0x5B4D,
    0x11CF,
    [0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B],
);
const VIDEO_MEDIA: Guid = guid(
    0xBC19_EFC0,
    0x5B4D,
    0x11CF,
    [0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B],
);
const AUDIO_SPREAD: Guid = guid(
    0xBFC3_CD50,
    0x618F,
    0x11CF,
    [0x8B, 0xB2, 0x00, 0xAA, 0x00, 0xB4, 0xE2, 0x20],
);

/// Whether `head`, a file's first bytes, starts an ASF file.
pub fn sniff(head: &[u8]) -> bool {
    head.starts_with(&HEADER)
}

/// Fields read off the front of a run of bytes.
#[derive(Clone, Copy)]
pub struct Fields<'a> {
    bytes: &'a [u8],
}

impl<'a> Fields<'a> {
    pub fn new(bytes: &'a [u8]) -> Fields<'a> {
        Fields { bytes }
    }

    pub fn rest(&self) -> &'a [u8] {
        self.bytes
    }

    pub fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.bytes.split_at_checked(count)?;
        self.bytes = rest;
        Some(taken)
    }

    /// A little-endian number of `count` bytes, eight at most.
    pub fn number(&mut self, count: usize) -> Option<u64> {
        let bytes = self.take(count)?;
        Some(
            bytes
                .iter()
                .rev()
                .fold(0, |value, byte| value << 8 | u64::from(*byte)),
        )
    }

    pub fn u8(&mut self) -> Option<u8> {
        Some(self.number(1)? as u8)
    }

    pub fn u16(&mut self) -> Option<u16> {
        Some(self.number(2)? as u16)
    }

    pub fn u32(&mut self) -> Option<u32> {
        Some(self.number(4)? as u32)
    }

    pub fn u64(&mut self) -> Option<u64> {
        self.number(8)
    }

    fn guid(&mut self) -> Option<&'a [u8]> {
        self.take(16)
    }

    /// The next object: its GUID and what it holds. One that says it is
    /// longer than what is left is taken for what is left.
    fn object(&mut self) -> Option<(&'a [u8], &'a [u8])> {
        let guid = self.guid()?;
        let size = usize::try_from(self.u64()?).unwrap_or(usize::MAX);
        let held = size.checked_sub(OBJECT_HEAD)?;
        Some((guid, self.take(held.min(self.bytes.len()))?))
    }
}

/// UTF-16 up to its first NUL.
fn text(bytes: &[u8]) -> String {
    let units = bytes
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .take_while(|unit| *unit != 0);
    char::decode_utf16(units)
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// The UTF-16 at the start of `fields`, to its NUL, which is passed.
fn terminated(fields: &mut Fields<'_>) -> Option<String> {
    let bytes = fields.rest();
    let units = bytes.chunks_exact(2).position(|unit| unit == [0, 0])?;
    let field = fields.take(units * 2 + 2)?;
    Some(text(field))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Audio,
    Video,
    Other,
}

/// How an audio stream's packets are woven through a larger object, so
/// that a lost one leaves small gaps: `span` rows of `packet` bytes, the
/// object written down their columns of `chunk` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spread {
    pub span: usize,
    pub packet: usize,
    pub chunk: usize,
}

impl Spread {
    fn parse(data: &[u8]) -> Option<Spread> {
        let mut fields = Fields::new(data);
        let spread = Spread {
            span: usize::from(fields.u8()?),
            packet: usize::from(fields.u16()?),
            chunk: usize::from(fields.u16()?),
        };
        // One row, or one column, is the object as it is.
        let woven = spread.span > 1
            && spread.chunk > 0
            && spread.packet > spread.chunk
            && spread.packet % spread.chunk == 0;
        woven.then_some(spread)
    }

    /// The object as it was before it was spread; one of another size
    /// than the spread's is left as it is.
    pub fn gather(&self, object: Vec<u8>) -> Vec<u8> {
        if object.len() != self.span * self.packet {
            return object;
        }
        let columns = self.packet / self.chunk;
        let mut gathered = Vec::with_capacity(object.len());
        for column in 0..columns {
            for row in 0..self.span {
                let at = (row * columns + column) * self.chunk;
                gathered.extend_from_slice(&object[at..at + self.chunk]);
            }
        }
        gathered
    }
}

/// One stream of the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub number: u8,
    pub kind: Kind,
    /// Its type's own description: for audio a WAVEFORMATEX.
    pub format: Vec<u8>,
    pub spread: Option<Spread>,
    pub encrypted: bool,
}

/// What the header says of the file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Header {
    /// The number of data packets, and the bytes of each.
    pub packets: u64,
    pub packet_bytes: usize,
    /// When the last packet ends, in units of 100 ns, and how many
    /// milliseconds every time in the file is ahead by.
    pub play: u64,
    pub preroll: u64,
    /// The file was written as it was sent: its counts and its length were
    /// not known, and mean nothing.
    pub broadcast: bool,
    /// The file's bits a second, all streams and framing.
    pub bit_rate: u32,
    pub streams: Vec<Stream>,
    pub encrypted: bool,
    pub metadata: Metadata,
    pub chapters: bool,
    /// Commands for a player at times in the file (a page to open, a
    /// caption).
    pub commands: bool,
}

/// The tags and pictures kept of one file: past any real one's.
const MOST_TAGS: usize = 1 << 10;
const MOST_PICTURES: usize = 1 << 6;

/// The attributes that say how the file was made or is to be played: not
/// what a tag is for.
const TECHNICAL: [&str; 18] = [
    "WMFSDKVERSION",
    "WMFSDKNEEDED",
    "MEDIAFOUNDATIONVERSION",
    "DEVICECONFORMANCETEMPLATE",
    "ISVBR",
    "ASFLEAKYBUCKETPAIRS",
    "VBR PEAK",
    "BUFFER AVERAGE",
    "ASPECTRATIOX",
    "ASPECTRATIOY",
    "WM/WMADRCPEAKREFERENCE",
    "WM/WMADRCAVERAGEREFERENCE",
    "WM/WMADRCPEAKTARGET",
    "WM/WMADRCAVERAGETARGET",
    "WM/WMCPDISTRIBUTOR",
    "WM/WMCPDISTRIBUTORID",
    "WM/ENCODINGTIME",
    "WM/MCDI",
];

/// Attributes that have a name of their own among the tags.
const NAMED: [(&str, &str); 24] = [
    ("AUTHOR", "ARTIST"),
    ("DESCRIPTION", "COMMENT"),
    ("WM/ALBUMTITLE", "ALBUM"),
    ("WM/TRACKNUMBER", "TRACKNUMBER"),
    ("WM/YEAR", "DATE"),
    ("WM/GENRE", "GENRE"),
    ("WM/ALBUMARTIST", "ALBUMARTIST"),
    ("WM/PARTOFSET", "DISCNUMBER"),
    ("WM/BEATSPERMINUTE", "BPM"),
    ("WM/ENCODINGSETTINGS", "ENCODER"),
    ("WM/TOOLNAME", "ENCODER"),
    ("WM/ENCODEDBY", "ENCODED_BY"),
    ("WM/WRITER", "LYRICIST"),
    ("WM/MODIFIEDBY", "REMIXER"),
    ("WM/CONTENTGROUPDESCRIPTION", "GROUPING"),
    ("WM/SUBTITLE", "SUBTITLE"),
    ("WM/INITIALKEY", "KEY"),
    ("WM/ALBUMSORTORDER", "ALBUMSORT"),
    ("WM/ARTISTSORTORDER", "ARTISTSORT"),
    ("WM/TITLESORTORDER", "TITLESORT"),
    ("WM/ALBUMARTISTSORTORDER", "ALBUMARTISTSORT"),
    ("WM/ISCOMPILATION", "COMPILATION"),
    ("WM/ORIGINALRELEASEYEAR", "ORIGINALDATE"),
    ("WM/AUTHORURL", "WWWARTIST"),
];

/// An attribute's value as text: a string or a number, by the type it is
/// stored as.
fn value_text(kind: u16, value: &[u8]) -> Option<String> {
    match kind {
        0 => Some(text(value)),
        2..=5 if (1..=8).contains(&value.len()) => {
            let number = Fields::new(value).number(value.len())?;
            Some(number.to_string())
        }
        _ => None,
    }
}

/// A picture as `WM/Picture` stores it.
fn picture(value: &[u8]) -> Option<Picture> {
    let mut fields = Fields::new(value);
    let kind = fields.u8()?;
    let size = usize::try_from(fields.u32()?).ok()?;
    let mime = terminated(&mut fields)?;
    let description = terminated(&mut fields)?;
    let data = fields.take(size)?.to_vec();
    let mut picture = Picture {
        kind,
        mime,
        description,
        data,
        ..Picture::default()
    };
    picture.measure();
    Some(picture)
}

impl Header {
    /// Reads the objects in `bytes`, the Header Object after its first
    /// thirty bytes. What an object says that makes no sense is passed
    /// over.
    pub fn parse(bytes: &[u8]) -> Header {
        let mut header = Header::default();
        // The number of the first track counted from zero, which
        // `WM/TrackNumber` says better.
        let mut from_zero = None;
        header.objects(bytes, &mut from_zero, &mut Depth::default());
        if let Some(number) = from_zero {
            header.metadata.add_if_absent(TagKey::Track, number);
        }
        header
    }

    fn objects(&mut self, bytes: &[u8], from_zero: &mut Option<String>, depth: &mut Depth) {
        let mut fields = Fields::new(bytes);
        while let Some((guid, held)) = fields.object() {
            // The extension holds objects in turn, a stream's extended
            // description the stream's own: neither goes deeper.
            let _ = self.object(guid, held, from_zero, depth);
        }
    }

    fn object(
        &mut self,
        guid: &[u8],
        held: &[u8],
        from_zero: &mut Option<String>,
        depth: &mut Depth,
    ) -> Option<()> {
        let mut fields = Fields::new(held);
        if guid == FILE_PROPERTIES {
            // The file's GUID, its size and when it was made.
            fields.take(32)?;
            self.packets = fields.u64()?;
            self.play = fields.u64()?;
            fields.u64()?;
            self.preroll = fields.u64()?;
            self.broadcast = fields.u32()? & 1 != 0;
            let least = fields.u32()?;
            let most = fields.u32()?;
            self.packet_bytes = usize::try_from(least.max(most)).ok()?;
            self.bit_rate = fields.u32()?;
        } else if guid == STREAM_PROPERTIES {
            self.stream(fields)?;
        } else if guid == HEADER_EXTENSION {
            fields.take(22)?;
            depth.enter().ok()?;
            self.objects(fields.rest(), from_zero, depth);
            depth.leave();
        } else if guid == EXTENDED_STREAM {
            fields.take(60)?;
            let names = fields.u16()?;
            let systems = fields.u16()?;
            for _ in 0..names {
                fields.u16()?;
                let length = usize::from(fields.u16()?);
                fields.take(length)?;
            }
            for _ in 0..systems {
                fields.take(18)?;
                let length = usize::try_from(fields.u32()?).ok()?;
                fields.take(length)?;
            }
            let (guid, held) = fields.object()?;
            if guid == STREAM_PROPERTIES {
                self.stream(Fields::new(held))?;
            }
        } else if guid == CONTENT_DESCRIPTION {
            let mut lengths = [0usize; 5];
            for length in &mut lengths {
                *length = usize::from(fields.u16()?);
            }
            let keys = [
                Some(TagKey::Title),
                Some(TagKey::Artist),
                Some(TagKey::Copyright),
                Some(TagKey::Comment),
                Some(TagKey::Other("RATING".to_string())),
            ];
            for (key, length) in keys.into_iter().zip(lengths) {
                let value = text(fields.take(length)?);
                if let Some(key) = key {
                    self.metadata.add(key, value);
                }
            }
        } else if guid == EXTENDED_CONTENT {
            for _ in 0..fields.u16()? {
                let length = usize::from(fields.u16()?);
                let name = text(fields.take(length)?);
                let kind = fields.u16()?;
                let length = usize::from(fields.u16()?);
                let value = fields.take(length)?;
                self.attribute(&name, kind, value, from_zero);
            }
        } else if guid == METADATA || guid == METADATA_LIBRARY {
            for _ in 0..fields.u16()? {
                // Its language and the stream it is about.
                fields.take(4)?;
                let name_length = usize::from(fields.u16()?);
                let kind = fields.u16()?;
                let length = usize::try_from(fields.u32()?).ok()?;
                let name = text(fields.take(name_length)?);
                let value = fields.take(length)?;
                self.attribute(&name, kind, value, from_zero);
            }
        } else if guid == MARKERS {
            fields.take(16)?;
            self.chapters = fields.u32()? > 0;
        } else if guid == SCRIPT_COMMANDS {
            fields.take(16)?;
            self.commands = fields.u16()? > 0;
        } else if ENCRYPTION.iter().any(|encryption| guid == encryption) {
            self.encrypted = true;
        }
        Some(())
    }

    fn stream(&mut self, mut fields: Fields<'_>) -> Option<()> {
        let kind = match fields.guid()? {
            guid if guid == AUDIO_MEDIA => Kind::Audio,
            guid if guid == VIDEO_MEDIA => Kind::Video,
            _ => Kind::Other,
        };
        let correction = fields.guid()?;
        fields.u64()?;
        let format_length = usize::try_from(fields.u32()?).ok()?;
        let correction_length = usize::try_from(fields.u32()?).ok()?;
        let flags = fields.u16()?;
        fields.u32()?;
        let format = fields.take(format_length)?.to_vec();
        let correction_data = fields.take(correction_length).unwrap_or(&[]);
        let spread = if correction == AUDIO_SPREAD {
            Spread::parse(correction_data)
        } else {
            None
        };
        let number = (flags & 0x7F) as u8;
        // A stream is described once; a second time is the same again.
        if self.streams.iter().all(|stream| stream.number != number) {
            self.streams.push(Stream {
                number,
                kind,
                format,
                spread,
                encrypted: flags & 0x8000 != 0,
            });
        }
        Some(())
    }

    /// One attribute of the file, kept when it is a tag or a picture.
    fn attribute(&mut self, name: &str, kind: u16, value: &[u8], from_zero: &mut Option<String>) {
        let tags = &self.metadata;
        if tags.tags.len() >= MOST_TAGS || tags.pictures.len() >= MOST_PICTURES {
            return;
        }
        let upper = name.to_uppercase();
        if upper == "WM/PICTURE" {
            if let Some(picture) = picture(value)
                && !self.metadata.pictures.contains(&picture)
            {
                self.metadata.pictures.push(picture);
            }
            return;
        }
        if TECHNICAL.contains(&upper.as_str()) {
            return;
        }
        let Some(value) = value_text(kind, value) else {
            return;
        };
        if upper == "WM/TRACK" {
            *from_zero = value
                .parse::<u32>()
                .ok()
                .and_then(|number| number.checked_add(1))
                .map(|number| number.to_string());
            return;
        }
        let named = NAMED.iter().find(|(attribute, _)| *attribute == upper);
        let key = match named {
            Some((_, name)) => name,
            None => upper.strip_prefix("WM/").unwrap_or(&upper),
        };
        // A number of a name we do not know is a switch of some program's.
        if named.is_some() || kind == 0 {
            self.metadata.add(TagKey::from_name(key), value.trim_end());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    fn object(guid: Guid, held: &[u8]) -> Vec<u8> {
        let mut bytes = guid.to_vec();
        bytes.extend_from_slice(&((held.len() + OBJECT_HEAD) as u64).to_le_bytes());
        bytes.extend_from_slice(held);
        bytes
    }

    fn library(records: &[(&str, u16, Vec<u8>)]) -> Vec<u8> {
        let mut held = (records.len() as u16).to_le_bytes().to_vec();
        for (name, kind, value) in records {
            let name = utf16(name);
            held.extend_from_slice(&[0; 4]);
            held.extend_from_slice(&(name.len() as u16).to_le_bytes());
            held.extend_from_slice(&kind.to_le_bytes());
            held.extend_from_slice(&(value.len() as u32).to_le_bytes());
            held.extend_from_slice(&name);
            held.extend_from_slice(value);
        }
        object(METADATA_LIBRARY, &held)
    }

    #[test]
    fn tags_and_pictures_are_read_from_the_library() {
        let mut cover = vec![3u8];
        cover.extend_from_slice(&3u32.to_le_bytes());
        cover.extend(utf16("image/jpeg"));
        cover.extend(utf16("Front"));
        cover.extend_from_slice(&[0xFF, 0xD8, 0xFF]);
        let inner = library(&[
            ("WM/AlbumTitle", 0, utf16("Records")),
            ("WM/Track", 3, 6u32.to_le_bytes().to_vec()),
            ("WM/Composer", 0, utf16("Naïve 𝄞")),
            ("IsVBR", 2, vec![1, 0]),
            ("WM/Picture", 1, cover),
        ]);
        let mut extension = vec![0u8; 22];
        extension.extend(inner);
        let header = Header::parse(&object(HEADER_EXTENSION, &extension));
        let first = |key| header.metadata.first(&key);
        assert_eq!(first(TagKey::Album), Some("Records"));
        assert_eq!(first(TagKey::Track), Some("7"));
        let composer = TagKey::Other("COMPOSER".to_string());
        assert_eq!(first(composer), Some("Naïve 𝄞"));
        assert_eq!(header.metadata.tags.len(), 3);
        assert_eq!(header.metadata.pictures.len(), 1);
        assert_eq!(header.metadata.pictures[0].mime, "image/jpeg");
        assert_eq!(header.metadata.pictures[0].kind, 3);
        assert_eq!(header.metadata.pictures[0].data, [0xFF, 0xD8, 0xFF]);
    }

    #[test]
    fn a_header_cut_anywhere_or_nested_without_end_is_read_as_far_as_it_goes() {
        let mut nested = library(&[("Title", 0, utf16("Deep"))]);
        for _ in 0..2000 {
            let mut held = vec![0u8; 22];
            held.extend(nested);
            nested = object(HEADER_EXTENSION, &held);
        }
        Header::parse(&nested);
        let bytes = library(&[("Title", 0, utf16("Song")), ("Author", 0, utf16("Band"))]);
        assert_eq!(Header::parse(&bytes).metadata.tags.len(), 2);
        for length in 0..bytes.len() {
            Header::parse(&bytes[..length]);
        }
    }

    #[test]
    fn a_spread_object_is_gathered() {
        // Three rows of two chunks of one byte.
        let spread = Spread {
            span: 3,
            packet: 2,
            chunk: 1,
        };
        // Written down the columns: each row holds every third chunk.
        let gathered = spread.gather(b"adbecf".to_vec());
        assert_eq!(gathered, b"abcdef");
        assert_eq!(spread.gather(b"short".to_vec()), b"short");
    }
}
