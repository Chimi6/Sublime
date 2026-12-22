//! ID3v2 tags: the tagging scheme of MP3, which WAV (`id3 ` chunk) and
//! AIFF (`ID3 ` chunk) borrow for what their own text chunks cannot hold
//! (any field at all, and pictures). Read in versions 2.2, 2.3 and 2.4
//! with every text encoding and unsynchronisation; written as 2.3, the
//! version every reader takes, in Latin-1 where the text fits and UTF-16
//! elsewhere. The reader never fails: a tag is an extra, so damage ends
//! the tag where it lies, with a warning, and keeps what came before.

use crate::audio::metadata::sniff_mime;
use crate::audio::{Metadata, Notes, Picture, TagKey};

/// Text frames and the fields they are, by the 2.3/2.4 identifier and
/// the 2.2 one. A frame not listed is kept under its own identifier.
const TEXT_FRAMES: [(&str, &str, &str); 22] = [
    ("TIT2", "TT2", "TITLE"),
    ("TPE1", "TP1", "ARTIST"),
    ("TALB", "TAL", "ALBUM"),
    ("TRCK", "TRK", "TRACKNUMBER"),
    ("TCON", "TCO", "GENRE"),
    ("TCOP", "TCR", "COPYRIGHT"),
    ("TPE2", "TP2", "ALBUMARTIST"),
    ("TCOM", "TCM", "COMPOSER"),
    ("TPOS", "TPA", "DISCNUMBER"),
    ("TSSE", "TSS", "ENCODER"),
    ("TENC", "TEN", "ENCODED_BY"),
    ("TBPM", "TBP", "BPM"),
    ("TKEY", "TKE", "KEY"),
    ("TIT1", "TT1", "GROUPING"),
    ("TIT3", "TT3", "SUBTITLE"),
    ("TPE3", "TP3", "CONDUCTOR"),
    ("TPUB", "TPB", "PUBLISHER"),
    ("TSRC", "TRC", "ISRC"),
    ("TLAN", "TLA", "LANGUAGE"),
    ("TEXT", "TXT", "LYRICIST"),
    ("TCMP", "TCP", "COMPILATION"),
    ("TPE4", "TP4", "REMIXER"),
];

/// ID3v1's numbered genres, which a genre frame may name by number.
const GENRES: [&str; 126] = [
    "Blues",
    "Classic Rock",
    "Country",
    "Dance",
    "Disco",
    "Funk",
    "Grunge",
    "Hip-Hop",
    "Jazz",
    "Metal",
    "New Age",
    "Oldies",
    "Other",
    "Pop",
    "R&B",
    "Rap",
    "Reggae",
    "Rock",
    "Techno",
    "Industrial",
    "Alternative",
    "Ska",
    "Death Metal",
    "Pranks",
    "Soundtrack",
    "Euro-Techno",
    "Ambient",
    "Trip-Hop",
    "Vocal",
    "Jazz+Funk",
    "Fusion",
    "Trance",
    "Classical",
    "Instrumental",
    "Acid",
    "House",
    "Game",
    "Sound Clip",
    "Gospel",
    "Noise",
    "AlternRock",
    "Bass",
    "Soul",
    "Punk",
    "Space",
    "Meditative",
    "Instrumental Pop",
    "Instrumental Rock",
    "Ethnic",
    "Gothic",
    "Darkwave",
    "Techno-Industrial",
    "Electronic",
    "Pop-Folk",
    "Eurodance",
    "Dream",
    "Southern Rock",
    "Comedy",
    "Cult",
    "Gangsta",
    "Top 40",
    "Christian Rap",
    "Pop/Funk",
    "Jungle",
    "Native American",
    "Cabaret",
    "New Wave",
    "Psychedelic",
    "Rave",
    "Showtunes",
    "Trailer",
    "Lo-Fi",
    "Tribal",
    "Acid Punk",
    "Acid Jazz",
    "Polka",
    "Retro",
    "Musical",
    "Rock & Roll",
    "Hard Rock",
    "Folk",
    "Folk-Rock",
    "National Folk",
    "Swing",
    "Fast Fusion",
    "Bebob",
    "Latin",
    "Revival",
    "Celtic",
    "Bluegrass",
    "Avantgarde",
    "Gothic Rock",
    "Progressive Rock",
    "Psychedelic Rock",
    "Symphonic Rock",
    "Slow Rock",
    "Big Band",
    "Chorus",
    "Easy Listening",
    "Acoustic",
    "Humour",
    "Speech",
    "Chanson",
    "Opera",
    "Chamber Music",
    "Sonata",
    "Symphony",
    "Booty Bass",
    "Primus",
    "Porn Groove",
    "Satire",
    "Slow Jam",
    "Club",
    "Tango",
    "Samba",
    "Folklore",
    "Ballad",
    "Power Ballad",
    "Rhythmic Soul",
    "Freestyle",
    "Duet",
    "Punk Rock",
    "Drum Solo",
    "A capella",
    "Euro-House",
    "Dance Hall",
];

/// A number of four 7-bit bytes, as the tag writes its sizes.
fn syncsafe(bytes: &[u8]) -> usize {
    bytes.iter().fold(0usize, |value, byte| {
        (value << 7) | usize::from(byte & 0x7F)
    })
}

fn big_endian(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .fold(0usize, |value, byte| (value << 8) | usize::from(*byte))
}

/// Undoes unsynchronisation: a zero byte written after every 0xFF.
fn resynchronise(bytes: &[u8]) -> Vec<u8> {
    let mut plain = Vec::with_capacity(bytes.len());
    let mut after_ff = false;
    for byte in bytes {
        if after_ff && *byte == 0 {
            after_ff = false;
            continue;
        }
        plain.push(*byte);
        after_ff = *byte == 0xFF;
    }
    plain
}

/// The bytes of a whole tag at the start of `bytes` (header included),
/// when one is there: what a reader of a file that begins with a tag
/// passes over.
pub fn tag_length(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        return None;
    }
    let footer = if bytes[5] & 0x10 != 0 { 10 } else { 0 };
    Some(10 + syncsafe(&bytes[6..10]) + footer)
}

/// Text in the encoding the frame's first byte names, split at its
/// terminators: the values a frame holds.
fn decode_text(encoding: u8, bytes: &[u8]) -> Vec<String> {
    let text = match encoding {
        1 | 2 => {
            let (big, body) = match bytes {
                [0xFE, 0xFF, rest @ ..] => (true, rest),
                [0xFF, 0xFE, rest @ ..] => (false, rest),
                _ => (encoding == 2, bytes),
            };
            let units: Vec<u16> = body
                .chunks_exact(2)
                .map(|pair| {
                    if big {
                        u16::from_be_bytes([pair[0], pair[1]])
                    } else {
                        u16::from_le_bytes([pair[0], pair[1]])
                    }
                })
                .collect();
            String::from_utf16_lossy(&units)
        }
        3 => String::from_utf8_lossy(bytes).into_owned(),
        _ => bytes.iter().map(|byte| char::from(*byte)).collect(),
    };
    text.split('\0')
        .map(|value| value.trim_end().to_string())
        .filter(|value| !value.is_empty())
        .collect()
}

/// Splits `bytes` at the first terminator of `encoding`: the text
/// before it and what follows.
fn split_terminated(encoding: u8, bytes: &[u8]) -> (&[u8], &[u8]) {
    if matches!(encoding, 1 | 2) {
        let mut index = 0;
        while index + 1 < bytes.len() {
            if bytes[index] == 0 && bytes[index + 1] == 0 {
                return (&bytes[..index], &bytes[index + 2..]);
            }
            index += 2;
        }
        return (bytes, &[]);
    }
    match bytes.iter().position(|byte| *byte == 0) {
        Some(end) => (&bytes[..end], &bytes[end + 1..]),
        None => (bytes, &[]),
    }
}

/// The genre ID3v1 numbers `number`.
pub fn genre_name(number: usize) -> Option<&'static str> {
    GENRES.get(number).copied()
}

/// A genre as text: `(17)` and `17` name ID3v1's list, `(17)Rock` and
/// plain text are the text.
fn genre_text(value: &str) -> String {
    let numbered = |digits: &str| {
        digits
            .parse::<usize>()
            .ok()
            .and_then(|number| GENRES.get(number))
            .map(|name| name.to_string())
    };
    if let Some(rest) = value.strip_prefix('(')
        && let Some((digits, text)) = rest.split_once(')')
    {
        if !text.is_empty() {
            return text.to_string();
        }
        if let Some(name) = numbered(digits) {
            return name;
        }
    }
    numbered(value).unwrap_or_else(|| value.to_string())
}

fn text_frame_key(identifier: &str) -> TagKey {
    let known = TEXT_FRAMES
        .iter()
        .find(|(modern, old, _)| *modern == identifier || *old == identifier);
    match (known, identifier) {
        (Some((_, _, name)), _) => TagKey::from_name(name),
        (None, "TDRC" | "TYER" | "TYE") => TagKey::Date,
        (None, _) => TagKey::Other(identifier.to_string()),
    }
}

fn read_picture(body: &[u8], old: bool) -> Option<Picture> {
    let (encoding, rest) = body.split_first()?;
    let (mime, rest) = if old {
        let format = rest.get(..3)?;
        let mime = match format.to_ascii_uppercase().as_slice() {
            b"JPG" => "image/jpeg",
            b"PNG" => "image/png",
            _ => "",
        };
        (mime.to_string(), &rest[3..])
    } else {
        let (mime, rest) = split_terminated(0, rest);
        (String::from_utf8_lossy(mime).into_owned(), rest)
    };
    let (kind, rest) = rest.split_first()?;
    let (description, data) = split_terminated(*encoding, rest);
    let description = decode_text(*encoding, description)
        .into_iter()
        .next()
        .unwrap_or_default();
    if data.is_empty() {
        return None;
    }
    let mime = if mime.contains('/') {
        mime
    } else {
        sniff_mime(data).to_string()
    };
    let mut picture = Picture {
        kind: *kind,
        mime,
        description,
        data: data.to_vec(),
        ..Picture::default()
    };
    picture.measure();
    Some(picture)
}

/// Reads the tag at the start of `bytes` into tags and pictures. What is
/// damaged, compressed or encrypted is left out with a warning.
pub fn read_id3(bytes: &[u8], notes: &mut Notes) -> Metadata {
    let mut metadata = Metadata::default();
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        notes.warn("an ID3 chunk without an ID3 tag in it is dropped");
        return metadata;
    }
    let version = bytes[3];
    if !(2..=4).contains(&version) {
        notes.warn(format!("an ID3v2.{version} tag is not read"));
        return metadata;
    }
    let flags = bytes[5];
    let size = syncsafe(&bytes[6..10]);
    let end = (10 + size).min(bytes.len());
    let whole_unsynchronised = flags & 0x80 != 0;
    let plain;
    let mut body: &[u8] = &bytes[10..end];
    if whole_unsynchronised && version < 4 {
        plain = resynchronise(body);
        body = &plain;
    }
    if flags & 0x40 != 0 && version >= 3 {
        let skip = match (version, body.get(..4)) {
            (3, Some(size)) => 4 + big_endian(size),
            (_, Some(size)) => syncsafe(size),
            (_, None) => body.len(),
        };
        body = body.get(skip..).unwrap_or(&[]);
    }
    let (id_length, header_length) = if version == 2 { (3, 6) } else { (4, 10) };
    let mut year = None;
    let mut day_month = None;
    let mut full_date = false;
    while body.len() >= header_length && body[0] != 0 {
        let identifier = String::from_utf8_lossy(&body[..id_length]).into_owned();
        let valid = identifier
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
        if !valid {
            notes.warn("the ID3 tag is damaged: what follows the damage is dropped");
            break;
        }
        let size = match version {
            2 => big_endian(&body[3..6]),
            3 => big_endian(&body[4..8]),
            _ => syncsafe(&body[4..8]),
        };
        let frame_flags = if version == 2 { 0 } else { body[9] };
        let Some(frame) = body.get(header_length..header_length + size) else {
            notes.warn("the ID3 tag is damaged: what follows the damage is dropped");
            break;
        };
        body = &body[header_length + size..];
        let (packed, grouped, unsynchronised, length_given) = match version {
            3 => (
                frame_flags & 0xC0 != 0,
                frame_flags & 0x20 != 0,
                false,
                false,
            ),
            4 => (
                frame_flags & 0x0C != 0,
                frame_flags & 0x40 != 0,
                frame_flags & 0x02 != 0 || whole_unsynchronised,
                frame_flags & 0x01 != 0,
            ),
            _ => (false, false, false, false),
        };
        if packed {
            notes.warn(format!(
                "a compressed or encrypted ID3 frame ({identifier}) is dropped"
            ));
            continue;
        }
        let skip = usize::from(grouped) + if length_given { 4 } else { 0 };
        let Some(frame) = frame.get(skip..) else {
            continue;
        };
        let resynchronised;
        let frame = if unsynchronised {
            resynchronised = resynchronise(frame);
            &resynchronised[..]
        } else {
            frame
        };
        let Some((encoding, text)) = frame.split_first() else {
            continue;
        };
        match identifier.as_str() {
            "APIC" | "PIC" => match read_picture(frame, version == 2) {
                Some(picture) => metadata.pictures.push(picture),
                None => notes.warn("an ID3 picture frame with no picture in it is dropped"),
            },
            "TXXX" | "TXX" => {
                let (description, value) = split_terminated(*encoding, text);
                let name = decode_text(*encoding, description)
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                if name.is_empty() {
                    continue;
                }
                full_date |= name.eq_ignore_ascii_case("DATE");
                for value in decode_text(*encoding, value) {
                    metadata.add(TagKey::from_name(&name), value);
                }
            }
            "COMM" | "COM" | "USLT" | "ULT" => {
                let Some(after_language) = text.get(3..) else {
                    continue;
                };
                let (description, value) = split_terminated(*encoding, after_language);
                let description = decode_text(*encoding, description)
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let key = if identifier.starts_with('U') {
                    TagKey::Other("LYRICS".to_string())
                } else if description.is_empty() {
                    TagKey::Comment
                } else {
                    // Players keep their own data here (iTunNORM).
                    continue;
                };
                let value = decode_text(*encoding, value).join("\n");
                metadata.add(key, value);
            }
            "TYER" | "TYE" => year = decode_text(*encoding, text).into_iter().next(),
            "TDAT" | "TDA" => day_month = decode_text(*encoding, text).into_iter().next(),
            "TDRC" => {
                full_date = true;
                for value in decode_text(*encoding, text) {
                    metadata.add(TagKey::Date, value);
                }
            }
            _ if identifier.starts_with('T') => {
                let key = text_frame_key(&identifier);
                for value in decode_text(*encoding, text) {
                    let value = if key == TagKey::Genre {
                        genre_text(&value)
                    } else {
                        value
                    };
                    metadata.add(key.clone(), value);
                }
            }
            _ => notes.warn(format!(
                "an ID3 frame that is not text or a picture ({identifier}) is dropped"
            )),
        }
    }
    if let Some(year) = year.filter(|_| !full_date) {
        let date = match day_month.filter(|value| value.len() == 4 && value.is_ascii()) {
            Some(day_month) => format!("{year}-{}-{}", &day_month[2..], &day_month[..2]),
            None => year,
        };
        metadata.add(TagKey::Date, date);
    }
    metadata
}

fn push_frame(tag: &mut Vec<u8>, identifier: &str, body: &[u8]) {
    tag.extend_from_slice(identifier.as_bytes());
    tag.extend_from_slice(&(body.len() as u32).to_be_bytes());
    tag.extend_from_slice(&[0, 0]);
    tag.extend_from_slice(body);
}

/// The encoding byte for `texts` (Latin-1 when every one fits, UTF-16
/// otherwise) and each text's bytes in it, unterminated.
fn encode_texts(texts: &[&str]) -> (u8, Vec<Vec<u8>>) {
    let latin = texts
        .iter()
        .all(|text| text.chars().all(|character| (character as u32) < 0x100));
    if latin {
        let encoded = texts
            .iter()
            .map(|text| text.chars().map(|character| character as u8).collect())
            .collect();
        return (0, encoded);
    }
    let encoded = texts
        .iter()
        .map(|text| {
            let mut bytes = vec![0xFF, 0xFE];
            for unit in text.encode_utf16() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes
        })
        .collect();
    (1, encoded)
}

fn terminator(encoding: u8) -> &'static [u8] {
    if encoding == 0 { &[0] } else { &[0, 0] }
}

fn push_text_frame(tag: &mut Vec<u8>, identifier: &str, value: &str) {
    let (encoding, texts) = encode_texts(&[value]);
    let mut body = vec![encoding];
    body.extend_from_slice(&texts[0]);
    push_frame(tag, identifier, &body);
}

fn push_user_frame(tag: &mut Vec<u8>, name: &str, value: &str) {
    let (encoding, texts) = encode_texts(&[name, value]);
    let mut body = vec![encoding];
    body.extend_from_slice(&texts[0]);
    body.extend_from_slice(terminator(encoding));
    body.extend_from_slice(&texts[1]);
    push_frame(tag, "TXXX", &body);
}

/// `YYYY` and `YYYY-MM-DD` as the year and day-month frames of 2.3;
/// `None` for a date those cannot spell.
fn split_date(date: &str) -> Option<(&str, Option<String>)> {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let bytes = date.as_bytes();
    if date.len() == 4 && digits(date) {
        return Some((date, None));
    }
    let dated = date.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && digits(&date[..4])
        && digits(&date[5..7])
        && digits(&date[8..]);
    dated.then(|| (&date[..4], Some(format!("{}{}", &date[8..], &date[5..7]))))
}

/// Writes every tag and picture as an ID3v2.3 tag. A key's first value
/// goes in the frame of its field; a second value of the same key and a
/// field with no frame go in user-text frames under the key's name, which
/// `read_id3` reads back as the same key.
pub fn write_id3(metadata: &Metadata) -> Vec<u8> {
    let mut frames = Vec::new();
    let mut written: Vec<&TagKey> = Vec::new();
    for tag in &metadata.tags {
        let repeated = written.contains(&&tag.key);
        written.push(&tag.key);
        let name = tag.key.name();
        let frame = TEXT_FRAMES
            .iter()
            .find(|(_, _, field)| *field == name)
            .map(|(identifier, _, _)| *identifier);
        match (&tag.key, frame) {
            (_, _) if repeated => push_user_frame(&mut frames, name, &tag.value),
            (TagKey::Date, _) => match split_date(&tag.value) {
                Some((year, day_month)) => {
                    push_text_frame(&mut frames, "TYER", year);
                    if let Some(day_month) = day_month {
                        push_text_frame(&mut frames, "TDAT", &day_month);
                    }
                }
                None => push_user_frame(&mut frames, name, &tag.value),
            },
            (TagKey::Comment, _) => {
                let (encoding, texts) = encode_texts(&[&tag.value]);
                let mut body = vec![encoding];
                body.extend_from_slice(b"XXX");
                body.extend_from_slice(terminator(encoding));
                body.extend_from_slice(&texts[0]);
                push_frame(&mut frames, "COMM", &body);
            }
            (_, Some(identifier)) => push_text_frame(&mut frames, identifier, &tag.value),
            (_, None) => push_user_frame(&mut frames, name, &tag.value),
        }
    }
    for picture in &metadata.pictures {
        let (encoding, texts) = encode_texts(&[&picture.description]);
        let mut body = vec![encoding];
        let mime = if picture.mime.is_empty() {
            sniff_mime(&picture.data)
        } else {
            &picture.mime
        };
        body.extend(mime.bytes().filter(|byte| *byte != 0));
        body.push(0);
        body.push(picture.kind);
        body.extend_from_slice(&texts[0]);
        body.extend_from_slice(terminator(encoding));
        body.extend_from_slice(&picture.data);
        push_frame(&mut frames, "APIC", &body);
    }
    let size = frames.len();
    let mut tag = Vec::with_capacity(size + 10);
    tag.extend_from_slice(b"ID3\x03\x00\x00");
    for shift in [21, 14, 7, 0] {
        tag.push(((size >> shift) & 0x7F) as u8);
    }
    tag.extend_from_slice(&frames);
    tag
}

/// The most bytes `write_id3` can put in one tag: its size field is 28
/// bits.
pub const MAX_TAG_BYTES: usize = (1 << 28) - 1;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Metadata {
        let mut metadata = Metadata::default();
        metadata.add(TagKey::Title, "Sång för två");
        metadata.add(TagKey::Artist, "First");
        metadata.add(TagKey::Artist, "Second");
        metadata.add(TagKey::Album, "東京");
        metadata.add(TagKey::Track, "3/12");
        metadata.add(TagKey::Date, "1997-08-02");
        metadata.add(TagKey::Genre, "Rock");
        metadata.add(TagKey::Comment, "a comment");
        metadata.add(TagKey::Copyright, "1997 Someone");
        metadata.add(TagKey::Other("ALBUMARTIST".to_string()), "Various");
        metadata.add(
            TagKey::Other("REPLAYGAIN_TRACK_GAIN".to_string()),
            "-6.5 dB",
        );
        metadata.pictures.push(Picture {
            kind: Picture::FRONT_COVER,
            mime: "image/png".to_string(),
            description: "front".to_string(),
            data: b"\x89PNG\r\n\x1a\nnot really".to_vec(),
            ..Picture::default()
        });
        metadata
    }

    #[test]
    fn a_written_tag_reads_back_the_same() {
        let metadata = sample();
        let tag = write_id3(&metadata);
        assert_eq!(tag_length(&tag), Some(tag.len()));
        let mut notes = Notes::default();
        let back = read_id3(&tag, &mut notes);
        assert_eq!(notes, Notes::default());
        assert_eq!(back.pictures, metadata.pictures);
        for tag in &metadata.tags {
            assert!(back.tags.contains(tag), "{tag:?} in {:?}", back.tags);
        }
        assert_eq!(back.tags.len(), metadata.tags.len());
    }

    #[test]
    fn dates_take_the_frames_that_spell_them() {
        for date in ["1997", "1997-08-02", "August 1997", "1997-08"] {
            let mut metadata = Metadata::default();
            metadata.add(TagKey::Date, date);
            let mut notes = Notes::default();
            let back = read_id3(&write_id3(&metadata), &mut notes);
            assert_eq!(back, metadata, "{date}");
        }
    }

    /// A 2.4 tag in UTF-8 with two values in a frame, a numbered genre,
    /// an unsynchronised frame, and a 2.2 tag's three-letter frames.
    #[test]
    fn other_versions_and_encodings_are_read() {
        let mut frames = Vec::new();
        frames.extend_from_slice(b"TPE1\0\0\0\x08\0\0\x03One\0Two");
        frames.extend_from_slice(b"TCON\0\0\0\x03\0\0\x0017");
        frames.extend_from_slice(b"TDRC\0\0\0\x08\0\0\x032001-05");
        frames.extend_from_slice(b"TIT2\0\0\0\x05\0\x02\x00\xFF\x00\xE9!");
        let mut tag = b"ID3\x04\x00\x00\0\0\0".to_vec();
        tag.push(frames.len() as u8);
        tag.extend_from_slice(&frames);
        let mut notes = Notes::default();
        let metadata = read_id3(&tag, &mut notes);
        let values: Vec<(&str, &str)> = metadata
            .tags
            .iter()
            .map(|tag| (tag.key.name(), tag.value.as_str()))
            .collect();
        assert_eq!(
            values,
            [
                ("ARTIST", "One"),
                ("ARTIST", "Two"),
                ("GENRE", "Rock"),
                ("DATE", "2001-05"),
                ("TITLE", "ÿé!"),
            ]
        );
        let old = b"ID3\x02\x00\x00\0\0\0\x15TT2\0\0\x04\0abcTYE\0\0\x05\x001999";
        let metadata = read_id3(old, &mut notes);
        assert_eq!(metadata.first(&TagKey::Title), Some("abc"));
        assert_eq!(metadata.first(&TagKey::Date), Some("1999"));
        assert_eq!(notes, Notes::default());
    }

    #[test]
    fn utf16_with_either_mark_is_read() {
        assert_eq!(decode_text(1, b"\xFF\xFEh\0i\0"), ["hi"]);
        assert_eq!(decode_text(1, b"\xFE\xFF\0h\0i"), ["hi"]);
        assert_eq!(decode_text(2, b"\0h\0i\0\0\0x"), ["hi", "x"]);
        assert_eq!(genre_text("(13)"), "Pop");
        assert_eq!(genre_text("(13)Synth"), "Synth");
        assert_eq!(genre_text("(999)"), "(999)");
        assert_eq!(genre_text("Jazz"), "Jazz");
    }

    #[test]
    fn damage_ends_the_tag_and_never_panics() {
        let tag = write_id3(&sample());
        for length in 0..tag.len().min(200) {
            let mut notes = Notes::default();
            read_id3(&tag[..length], &mut notes);
        }
        let mut lying = tag.clone();
        lying[14..18].copy_from_slice(&[0xFF; 4]);
        let mut notes = Notes::default();
        let metadata = read_id3(&lying, &mut notes);
        assert!(metadata.tags.is_empty());
        assert_eq!(notes.warnings.len(), 1);
        let mut notes = Notes::default();
        assert!(read_id3(b"RIFFnot a tag", &mut notes).is_empty());
    }
}
