//! The tags an MP3 file keeps after its audio: ID3v1's fixed 128 bytes
//! and APEv2. (ID3v2, at the front, is `io::id3`.)

use crate::audio::metadata::{loose_text, sniff_mime};
use crate::audio::{Metadata, Picture, TagKey};
use crate::io::id3;

pub const ID3V1_BYTES: usize = 128;
pub const APE_FOOTER_BYTES: usize = 32;

/// Reads an ID3v1 tag: 128 bytes starting `TAG`. Fields `metadata`
/// already has are left alone: the tag at the front says them in full.
pub fn read_id3v1(tag: &[u8], metadata: &mut Metadata) {
    if tag.len() < ID3V1_BYTES || !tag.starts_with(b"TAG") {
        return;
    }
    metadata.add_if_absent(TagKey::Title, loose_text(&tag[3..33]));
    metadata.add_if_absent(TagKey::Artist, loose_text(&tag[33..63]));
    metadata.add_if_absent(TagKey::Album, loose_text(&tag[63..93]));
    metadata.add_if_absent(TagKey::Date, loose_text(&tag[93..97]));
    // Version 1.1 keeps the track number in the comment's last byte.
    let numbered = tag[125] == 0 && tag[126] != 0;
    let comment = if numbered {
        &tag[97..125]
    } else {
        &tag[97..127]
    };
    metadata.add_if_absent(TagKey::Comment, loose_text(comment));
    if numbered {
        metadata.add_if_absent(TagKey::Track, tag[126].to_string());
    }
    if let Some(genre) = id3::genre_name(usize::from(tag[127])) {
        metadata.add_if_absent(TagKey::Genre, genre);
    }
}

fn le32(bytes: &[u8], at: usize) -> Option<usize> {
    let field = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([field[0], field[1], field[2], field[3]]) as usize)
}

/// The bytes of an APE tag's items and footer, as its footer (or its
/// header, which has the same shape) states them.
pub fn ape_size(footer: &[u8]) -> Option<usize> {
    if !footer.starts_with(b"APETAGEX") {
        return None;
    }
    le32(footer, 12)
}

fn ape_key(name: &str) -> TagKey {
    let upper = name.to_ascii_uppercase();
    match upper.as_str() {
        "YEAR" => TagKey::Date,
        "TRACK" => TagKey::Track,
        "ALBUM ARTIST" => TagKey::Other("ALBUMARTIST".to_string()),
        "DISC" => TagKey::Other("DISCNUMBER".to_string()),
        _ => TagKey::from_name(&upper.replace(' ', "")),
    }
}

/// Reads an APEv2 tag's items (`body`: everything between the header and
/// the footer). Fields `metadata` already has are left alone.
pub fn read_ape(body: &[u8], metadata: &mut Metadata) {
    let mut at = 0;
    let mut found = Metadata::default();
    while let (Some(size), Some(flags)) = (le32(body, at), le32(body, at + 4)) {
        let rest = &body[at + 8..];
        let Some(key_end) = rest.iter().position(|byte| *byte == 0) else {
            break;
        };
        let Some(value) = rest.get(key_end + 1..key_end + 1 + size) else {
            break;
        };
        let name = String::from_utf8_lossy(&rest[..key_end]).to_string();
        at += 8 + key_end + 1 + size;
        match (flags >> 1) & 3 {
            0 => {
                for part in value.split(|byte| *byte == 0) {
                    found.add(ape_key(&name), String::from_utf8_lossy(part).trim());
                }
            }
            1 if name.to_ascii_lowercase().starts_with("cover art") => {
                // A file name, a NUL, then the image.
                let start = value
                    .iter()
                    .position(|byte| *byte == 0)
                    .map_or(0, |end| end + 1);
                let data = value[start..].to_vec();
                let front = name.to_ascii_lowercase().contains("front");
                found.pictures.push(Picture {
                    kind: if front { Picture::FRONT_COVER } else { 0 },
                    mime: sniff_mime(&data).to_string(),
                    data,
                    ..Picture::default()
                });
            }
            _ => {}
        }
    }
    // Every value of a key the front tag lacks, none of one it has.
    let had: Vec<TagKey> = metadata.tags.iter().map(|tag| tag.key.clone()).collect();
    for tag in found.tags {
        if !had.contains(&tag.key) {
            metadata.tags.push(tag);
        }
    }
    if metadata.pictures.is_empty() {
        metadata.pictures = found.pictures;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id3v1_fills_what_is_missing() {
        let mut tag = vec![0u8; 128];
        tag[..3].copy_from_slice(b"TAG");
        tag[3..8].copy_from_slice(b"Title");
        tag[33..39].copy_from_slice(b"Artist");
        tag[93..97].copy_from_slice(b"1999");
        tag[97..101].copy_from_slice(b"Note");
        tag[126] = 7;
        tag[127] = 17;
        let mut metadata = Metadata::default();
        metadata.add(TagKey::Title, "The whole title, longer than thirty bytes");
        read_id3v1(&tag, &mut metadata);
        assert_eq!(
            metadata.first(&TagKey::Title),
            Some("The whole title, longer than thirty bytes")
        );
        assert_eq!(metadata.first(&TagKey::Artist), Some("Artist"));
        assert_eq!(metadata.first(&TagKey::Date), Some("1999"));
        assert_eq!(metadata.first(&TagKey::Track), Some("7"));
        assert_eq!(metadata.first(&TagKey::Genre), Some("Rock"));
        assert_eq!(metadata.first(&TagKey::Comment), Some("Note"));
        read_id3v1(&tag[..100], &mut metadata);
    }

    #[test]
    fn ape_items_are_read_and_damage_is_survived() {
        let mut body = Vec::new();
        for (key, value) in [
            ("Title", "Song"),
            ("Year", "2001"),
            ("Album Artist", "Band"),
        ] {
            body.extend_from_slice(&(value.len() as u32).to_le_bytes());
            body.extend_from_slice(&0u32.to_le_bytes());
            body.extend_from_slice(key.as_bytes());
            body.push(0);
            body.extend_from_slice(value.as_bytes());
        }
        let mut metadata = Metadata::default();
        read_ape(&body, &mut metadata);
        assert_eq!(metadata.first(&TagKey::Title), Some("Song"));
        assert_eq!(metadata.first(&TagKey::Date), Some("2001"));
        let band = TagKey::Other("ALBUMARTIST".to_string());
        assert_eq!(metadata.first(&band), Some("Band"));
        for length in 0..body.len() {
            read_ape(&body[..length], &mut Metadata::default());
        }
    }
}
