//! What an audio file carries beside its samples: tags and pictures. One
//! model every format's reader fills and every writer draws from, so a
//! tag crosses any pair of formats that both hold it, and a writer that
//! cannot hold something says so.
//!
//! A tag's key is one of the fields every tagging scheme has, or any
//! other name, kept in the upper-case form Vorbis comments use
//! (`ALBUMARTIST`, `COMPOSER`, `REPLAYGAIN_TRACK_GAIN`): each format's
//! module maps its own identifiers (`IART`, `TPE1`, `AUTH`) to these.

/// The most bytes of tags and pictures a reader keeps for one file: far
/// past any real file's cover art, and the hub's guard against a header
/// that asks for memory instead.
pub const MAX_BYTES: u64 = 256 << 20;

/// Which field a tag is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TagKey {
    Title,
    Artist,
    Album,
    /// The track's number, as the file writes it (`7`, `7/12`).
    Track,
    /// When the recording was released, as the file writes it (`1997`,
    /// `1997-08-02`).
    Date,
    Genre,
    Comment,
    Copyright,
    /// Any other field, by its upper-case name.
    Other(String),
}

impl TagKey {
    /// The key's name in Vorbis comments: the neutral spelling.
    pub fn name(&self) -> &str {
        match self {
            TagKey::Title => "TITLE",
            TagKey::Artist => "ARTIST",
            TagKey::Album => "ALBUM",
            TagKey::Track => "TRACKNUMBER",
            TagKey::Date => "DATE",
            TagKey::Genre => "GENRE",
            TagKey::Comment => "COMMENT",
            TagKey::Copyright => "COPYRIGHT",
            TagKey::Other(name) => name,
        }
    }

    /// The key a name spells, whatever its case.
    pub fn from_name(name: &str) -> TagKey {
        let upper = name.to_ascii_uppercase();
        match upper.as_str() {
            "TITLE" => TagKey::Title,
            "ARTIST" => TagKey::Artist,
            "ALBUM" => TagKey::Album,
            "TRACKNUMBER" => TagKey::Track,
            "DATE" => TagKey::Date,
            "GENRE" => TagKey::Genre,
            "COMMENT" => TagKey::Comment,
            "COPYRIGHT" => TagKey::Copyright,
            _ => TagKey::Other(upper),
        }
    }
}

/// One tag. A key may repeat (two artists).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub key: TagKey,
    pub value: String,
}

/// A picture attached to the audio: cover art, mostly.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Picture {
    /// What the picture shows, as ID3's APIC frame and FLAC's PICTURE
    /// block number it (3 is the front cover, 0 anything else).
    pub kind: u8,
    /// The image's media type (`image/jpeg`); empty when unknown.
    pub mime: String,
    pub description: String,
    /// Width and height in pixels, bits per pixel, and palette size, as
    /// the file states them; zero where it does not.
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    pub colors: u32,
    /// The image file's bytes, as they are.
    pub data: Vec<u8>,
}

impl Picture {
    pub const FRONT_COVER: u8 = 3;

    /// Fills in the width, height and depth a tag left unstated (ID3
    /// states none) from the image's own header, when it is a PNG or a
    /// JPEG: what a FLAC picture block states, so a picture that crosses
    /// from one to the other arrives whole.
    pub fn measure(&mut self) {
        if self.width != 0 || self.height != 0 {
            return;
        }
        if let Some((width, height, depth)) = image_size(&self.data) {
            self.width = width;
            self.height = height;
            self.depth = depth;
        }
    }
}

/// The width, height and bits a pixel of a PNG or JPEG, read from its
/// header.
pub fn image_size(data: &[u8]) -> Option<(u32, u32, u32)> {
    let be32 = |at: usize| {
        let field = data.get(at..at + 4)?;
        Some(u32::from_be_bytes([field[0], field[1], field[2], field[3]]))
    };
    if data.starts_with(b"\x89PNG\r\n\x1a\n") && data.get(12..16) == Some(b"IHDR") {
        let bit_depth = u32::from(*data.get(24)?);
        let channels = match data.get(25)? {
            0 | 3 => 1,
            4 => 2,
            2 => 3,
            _ => 4,
        };
        return Some((be32(16)?, be32(20)?, bit_depth * channels));
    }
    if !data.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    // A JPEG's size is in its frame header, after the segments before it.
    let mut at = 2;
    loop {
        let marker = *data.get(at + 1)?;
        if *data.get(at)? != 0xFF {
            return None;
        }
        let length = usize::from(u16::from_be_bytes([*data.get(at + 2)?, *data.get(at + 3)?]));
        let is_frame = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
        if is_frame {
            let precision = u32::from(*data.get(at + 4)?);
            let height = u32::from(u16::from_be_bytes([*data.get(at + 5)?, *data.get(at + 6)?]));
            let width = u32::from(u16::from_be_bytes([*data.get(at + 7)?, *data.get(at + 8)?]));
            let components = u32::from(*data.get(at + 9)?);
            return Some((width, height, precision * components));
        }
        if length < 2 {
            return None;
        }
        at += 2 + length;
    }
}

/// Everything a file carries beside its samples.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Metadata {
    pub tags: Vec<Tag>,
    pub pictures: Vec<Picture>,
}

impl Metadata {
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.pictures.is_empty()
    }

    /// Adds a tag, unless its value is empty or the same tag is there.
    pub fn add(&mut self, key: TagKey, value: impl Into<String>) {
        let value = value.into();
        if value.is_empty() {
            return;
        }
        let present = self
            .tags
            .iter()
            .any(|tag| tag.key == key && tag.value == value);
        if !present {
            self.tags.push(Tag { key, value });
        }
    }

    /// Adds a tag only when no tag of its key is there: for a second
    /// scheme in one file (a WAV's INFO list beside its ID3 tag) that
    /// repeats, often cut short, what the first said in full.
    pub fn add_if_absent(&mut self, key: TagKey, value: impl Into<String>) {
        if !self.has(&key) {
            self.add(key, value);
        }
    }

    pub fn has(&self, key: &TagKey) -> bool {
        self.tags.iter().any(|tag| tag.key == *key)
    }

    /// The first value of `key`.
    pub fn first(&self, key: &TagKey) -> Option<&str> {
        self.tags
            .iter()
            .find(|tag| tag.key == *key)
            .map(|tag| tag.value.as_str())
    }

    /// Takes everything from `other` that is not here already.
    pub fn merge(&mut self, other: Metadata) {
        for tag in other.tags {
            self.add(tag.key, tag.value);
        }
        for picture in other.pictures {
            if !self.pictures.contains(&picture) {
                self.pictures.push(picture);
            }
        }
    }

    /// The bytes the tags and pictures take, roughly: what a reader
    /// counts against `MAX_BYTES`.
    pub fn bytes(&self) -> u64 {
        let tags: usize = self
            .tags
            .iter()
            .map(|tag| tag.key.name().len() + tag.value.len())
            .sum();
        let pictures: usize = self
            .pictures
            .iter()
            .map(|picture| picture.data.len() + picture.mime.len() + picture.description.len())
            .sum();
        (tags + pictures) as u64
    }
}

/// Text from a field with no declared encoding (a WAV's INFO list, an
/// AIFF's NAME chunk): UTF-8 when it is valid UTF-8, as modern writers
/// write, and Latin-1 otherwise. Cut at the first NUL, trailing space
/// trimmed.
pub fn loose_text(bytes: &[u8]) -> String {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    let bytes = &bytes[..end];
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text.to_string(),
        Err(_) => bytes.iter().map(|byte| char::from(*byte)).collect(),
    };
    text.trim_end().to_string()
}

/// The media type of an image file, told by its first bytes; empty when
/// they are none of the kinds a tag carries.
pub fn sniff_mime(data: &[u8]) -> &'static str {
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if data.starts_with(b"\x89PNG") {
        "image/png"
    } else if data.starts_with(b"GIF8") {
        "image/gif"
    } else if data.starts_with(b"BM") {
        "image/bmp"
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip_through_their_names() {
        for key in [
            TagKey::Title,
            TagKey::Artist,
            TagKey::Album,
            TagKey::Track,
            TagKey::Date,
            TagKey::Genre,
            TagKey::Comment,
            TagKey::Copyright,
            TagKey::Other("ALBUMARTIST".to_string()),
        ] {
            assert_eq!(TagKey::from_name(key.name()), key);
        }
        assert_eq!(TagKey::from_name("title"), TagKey::Title);
        assert_eq!(
            TagKey::from_name("Composer"),
            TagKey::Other("COMPOSER".to_string())
        );
    }

    #[test]
    fn tags_do_not_repeat_and_empty_values_are_dropped() {
        let mut metadata = Metadata::default();
        metadata.add(TagKey::Artist, "One");
        metadata.add(TagKey::Artist, "One");
        metadata.add(TagKey::Artist, "Two");
        metadata.add(TagKey::Title, "");
        metadata.add_if_absent(TagKey::Artist, "Three");
        metadata.add_if_absent(TagKey::Album, "Record");
        assert_eq!(metadata.tags.len(), 3);
        assert_eq!(metadata.first(&TagKey::Artist), Some("One"));
        assert_eq!(metadata.first(&TagKey::Album), Some("Record"));
        assert!(!metadata.has(&TagKey::Title));
    }

    #[test]
    fn loose_text_is_utf8_or_latin1_cut_at_a_nul() {
        assert_eq!(loose_text(b"caf\xC3\xA9\0junk"), "café");
        assert_eq!(loose_text(b"caf\xE9  "), "café");
        assert_eq!(loose_text(b""), "");
    }

    #[test]
    fn pictures_are_measured_from_their_headers() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&[0, 0, 2, 88, 0, 0, 1, 244, 8, 6, 0, 0, 0]);
        let mut picture = Picture {
            data: png,
            ..Picture::default()
        };
        picture.measure();
        assert_eq!(
            (picture.width, picture.height, picture.depth),
            (600, 500, 32)
        );
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xC2, 0, 17, 8, 0, 100, 0, 200, 3, 0, 0,
        ];
        assert_eq!(image_size(&jpeg), Some((200, 100, 24)));
        for length in 0..jpeg.len() - 1 {
            assert_eq!(image_size(&jpeg[..length.min(10)]), None);
        }
        assert_eq!(image_size(b"GIF89a"), None);
        // What a tag states is left alone.
        let mut stated = Picture {
            width: 1,
            height: 1,
            data: jpeg.to_vec(),
            ..Picture::default()
        };
        stated.measure();
        assert_eq!(stated.width, 1);
    }

    #[test]
    fn pictures_are_told_by_their_first_bytes() {
        assert_eq!(sniff_mime(&[0xFF, 0xD8, 0xFF, 0xE0]), "image/jpeg");
        assert_eq!(sniff_mime(b"\x89PNG\r\n"), "image/png");
        assert_eq!(sniff_mime(b"plain"), "");
    }
}
