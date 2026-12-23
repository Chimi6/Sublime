//! Tags in ISO BMFF and QuickTime files, read into and written from the
//! audio hub's `Metadata`: iTunes' list (`moov/udta/meta/ilst`, cover
//! art in `covr`), QuickTime's text atoms directly in `udta` (`©nam`,
//! `©xyz` for where a clip was shot), and QuickTime's keyed metadata
//! (`moov/meta` with `keys`: `com.apple.quicktime.location.ISO6709`,
//! `.make`, `.model`).

use crate::audio::metadata::{MAX_BYTES, sniff_mime};
use crate::audio::{Metadata, Picture, TagKey};

use super::boxes::{BoxWriter, Reader, boxes, find};
use super::demux::{Flavor, Movie};

/// iTunes and QuickTime atoms and the hub's name for each.
const ATOMS: [(&[u8; 4], &str); 21] = [
    (b"\xA9nam", "TITLE"),
    (b"\xA9ART", "ARTIST"),
    (b"\xA9alb", "ALBUM"),
    (b"\xA9day", "DATE"),
    (b"\xA9gen", "GENRE"),
    (b"\xA9cmt", "COMMENT"),
    (b"cprt", "COPYRIGHT"),
    (b"\xA9cpy", "COPYRIGHT"),
    (b"trkn", "TRACKNUMBER"),
    (b"disk", "DISCNUMBER"),
    (b"aART", "ALBUMARTIST"),
    (b"\xA9wrt", "COMPOSER"),
    (b"\xA9too", "ENCODER"),
    (b"\xA9grp", "GROUPING"),
    (b"\xA9lyr", "LYRICS"),
    (b"desc", "DESCRIPTION"),
    (b"\xA9xyz", "LOCATION"),
    (b"\xA9mak", "MAKE"),
    (b"\xA9mod", "MODEL"),
    (b"\xA9swr", "SOFTWARE"),
    (b"tmpo", "BPM"),
];

/// QuickTime metadata keys and the hub's name for each.
const KEYS: [(&str, &str); 9] = [
    ("com.apple.quicktime.location.ISO6709", "LOCATION"),
    ("com.apple.quicktime.make", "MAKE"),
    ("com.apple.quicktime.model", "MODEL"),
    ("com.apple.quicktime.software", "SOFTWARE"),
    ("com.apple.quicktime.creationdate", "DATE"),
    ("com.apple.quicktime.title", "TITLE"),
    ("com.apple.quicktime.artist", "ARTIST"),
    ("com.apple.quicktime.comment", "COMMENT"),
    ("com.apple.quicktime.copyright", "COPYRIGHT"),
];

/// Whether a tag says where or on what a recording was made: what
/// "remove metadata" is asked for.
pub fn is_private(key: &TagKey) -> bool {
    matches!(key.name(), "LOCATION" | "MAKE" | "MODEL" | "SOFTWARE")
}

/// The tags and pictures of a movie. Damaged tags are passed over: a
/// file's tags are never a reason to refuse its media.
pub fn read(movie: &Movie) -> Metadata {
    let mut metadata = Metadata::default();
    if let Some(udta) = &movie.udta {
        let _ = read_udta(udta, &mut metadata);
    }
    if let Some(meta) = &movie.meta {
        let _ = read_meta(meta, &mut metadata);
    }
    metadata
}

fn read_udta(udta: &[u8], metadata: &mut Metadata) -> Option<()> {
    for child in boxes(udta).ok()? {
        if &child.kind == b"meta" {
            read_meta(child.payload, metadata);
            continue;
        }
        if &child.kind == b"loci" {
            if let Some(place) = read_loci(child.payload) {
                add(metadata, "LOCATION", place);
            }
            continue;
        }
        // QuickTime text: a 16-bit length and a language, then the text.
        let Some(name) = atom_name(&child.kind) else {
            continue;
        };
        if child.kind[0] != 0xA9 {
            continue;
        }
        let mut reader = Reader::new(child.payload);
        let Ok(length) = reader.u16() else {
            continue;
        };
        if reader.skip(2).is_err() {
            continue;
        }
        let text = reader.rest();
        let text = text.get(..usize::from(length)).unwrap_or(text);
        add(metadata, name, crate::audio::metadata::loose_text(text));
    }
    Some(())
}

/// 3GPP's location box as the ISO 6709 text QuickTime writes
/// (`+48.8577+002.2950/`): latitude, then longitude.
fn read_loci(payload: &[u8]) -> Option<String> {
    let mut reader = Reader::new(payload);
    reader.full_box().ok()?;
    reader.skip(2).ok()?;
    reader.string().ok()?;
    reader.skip(1).ok()?;
    let longitude = f64::from(reader.i32().ok()?) / 65536.0;
    let latitude = f64::from(reader.i32().ok()?) / 65536.0;
    let in_range = latitude.abs() <= 90.0 && longitude.abs() <= 180.0;
    in_range.then(|| format!("{latitude:+08.4}{longitude:+09.4}/"))
}

fn atom_name(kind: &[u8; 4]) -> Option<&'static str> {
    ATOMS
        .iter()
        .find(|(atom, _)| *atom == kind)
        .map(|(_, name)| *name)
}

fn add(metadata: &mut Metadata, name: &str, value: String) {
    if metadata.bytes() + value.len() as u64 > MAX_BYTES {
        return;
    }
    metadata.add(TagKey::from_name(name), value);
}

/// A `meta` box: iTunes' list, or QuickTime's keys and their values.
/// ISO's `meta` is a full box and QuickTime's is not; both are read.
fn read_meta(meta: &[u8], metadata: &mut Metadata) -> Option<()> {
    let children = match boxes(meta) {
        Ok(children) if children.iter().any(|child| &child.kind == b"hdlr") => children,
        _ => boxes(meta.get(4..)?).ok()?,
    };
    let list = children.iter().find(|child| &child.kind == b"ilst")?;
    let mut keys: Vec<String> = Vec::new();
    if let Some(found) = children.iter().find(|child| &child.kind == b"keys") {
        let mut reader = Reader::new(found.payload);
        reader.full_box().ok()?;
        let count = reader.u32().ok()?;
        for _ in 0..count {
            let Ok(size) = reader.u32() else {
                break;
            };
            reader.skip(4).ok()?;
            let name = reader.bytes((size as usize).checked_sub(8)?).ok()?;
            keys.push(String::from_utf8_lossy(name).into_owned());
        }
    }
    for item in boxes(list.payload).ok()? {
        if &item.kind == b"covr" {
            // One item holds every picture, a `data` box each.
            for part in boxes(item.payload).unwrap_or_default() {
                let value = part.payload.get(8..).filter(|_| &part.kind == b"data");
                if let Some(value) = value {
                    read_cover(value, metadata);
                }
            }
            continue;
        }
        let Some(data) = find(item.payload, b"data").ok().flatten() else {
            continue;
        };
        let (Some(kind), Some(value)) = (data.get(..4), data.get(8..)) else {
            continue;
        };
        let kind = u32::from_be_bytes([kind[0], kind[1], kind[2], kind[3]]) & 0x00FF_FFFF;
        let name: String = if &item.kind == b"----" {
            let Some(name) = find(item.payload, b"name").ok().flatten() else {
                continue;
            };
            String::from_utf8_lossy(name.get(4..).unwrap_or_default()).to_ascii_uppercase()
        } else if !keys.is_empty() {
            // A keyed item's type is its key's number, from one.
            let number = u32::from_be_bytes(item.kind) as usize;
            let Some(key) = number.checked_sub(1).and_then(|at| keys.get(at)) else {
                continue;
            };
            match KEYS.iter().find(|(known, _)| known == key) {
                Some((_, name)) => (*name).to_string(),
                None => key.to_ascii_uppercase(),
            }
        } else {
            match atom_name(&item.kind) {
                Some(name) => name.to_string(),
                None => continue,
            }
        };
        let text = match (&item.kind, kind) {
            // A number and the count it is out of.
            (b"trkn" | b"disk", _) => {
                let field = |at: usize| {
                    value
                        .get(at..at + 2)
                        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                };
                match (field(2), field(4)) {
                    (Some(number), Some(0) | None) => number.to_string(),
                    (Some(number), Some(total)) => format!("{number}/{total}"),
                    _ => continue,
                }
            }
            (_, 1) => String::from_utf8_lossy(value).into_owned(),
            (_, 21 | 22) if value.len() <= 8 => {
                let number = value
                    .iter()
                    .fold(0u64, |number, byte| number << 8 | u64::from(*byte));
                number.to_string()
            }
            _ => continue,
        };
        add(metadata, &name, text);
    }
    Some(())
}

fn read_cover(value: &[u8], metadata: &mut Metadata) {
    if metadata.bytes() + value.len() as u64 > MAX_BYTES {
        return;
    }
    let mut picture = Picture {
        kind: Picture::FRONT_COVER,
        mime: sniff_mime(value).to_string(),
        data: value.to_vec(),
        ..Picture::default()
    };
    picture.measure();
    metadata.pictures.push(picture);
}

/// What `write` could not put in the file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Unwritten {
    pub tags: usize,
    pub pictures: usize,
}

impl Unwritten {
    /// What was not written to a file of `flavor`, a loss each.
    pub fn losses(&self, flavor: Flavor) -> Vec<String> {
        let file = match flavor {
            Flavor::Iso => "an MP4",
            Flavor::QuickTime => "a QuickTime",
        };
        let mut losses = Vec::new();
        if self.tags > 0 {
            losses.push(format!(
                "{} tags have no place in {file} file and were left out",
                self.tags
            ));
        }
        if self.pictures > 0 {
            losses.push(format!(
                "cover art has no place in {file} file and was left out"
            ));
        }
        losses
    }
}

fn data_box(writer: &mut BoxWriter, kind: u32, value: &[u8]) {
    writer.open(b"data");
    writer.u32(kind);
    writer.u32(0);
    writer.raw(value);
    writer.close();
}

/// A `udta` payload holding `metadata`: iTunes' list for ISO files,
/// QuickTime's text atoms for QuickTime, which have no place for a
/// picture or for a tag without an atom of its own. Empty when there is
/// nothing to write.
pub fn write(metadata: &Metadata, flavor: Flavor) -> (Vec<u8>, Unwritten) {
    let mut unwritten = Unwritten::default();
    if metadata.is_empty() {
        return (Vec::new(), unwritten);
    }
    let atom_of = |name: &str| {
        ATOMS
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(atom, _)| **atom)
    };
    let mut writer = BoxWriter::new();
    if flavor == Flavor::QuickTime {
        for tag in &metadata.tags {
            let text_atom =
                atom_of(tag.key.name()).filter(|atom| atom[0] == 0xA9 && tag.value.len() <= 0xFFFF);
            let Some(atom) = text_atom else {
                unwritten.tags += 1;
                continue;
            };
            writer.open(&atom);
            writer.u16(tag.value.len() as u16);
            // The language: "und", packed.
            writer.u16(0x55C4);
            writer.raw(tag.value.as_bytes());
            writer.close();
        }
        unwritten.pictures = metadata.pictures.len();
        return (writer.finish(), unwritten);
    }
    writer.open_full(b"meta", 0, 0);
    writer.open_full(b"hdlr", 0, 0);
    writer.u32(0);
    writer.raw(b"mdirappl");
    writer.zeros(9);
    writer.close();
    writer.open(b"ilst");
    for tag in &metadata.tags {
        let name = tag.key.name();
        match atom_of(name) {
            Some(atom @ ([b't', b'r', b'k', b'n'] | [b'd', b'i', b's', b'k'])) => {
                let mut parts = tag.value.split('/').map(|part| part.trim().parse::<u16>());
                let (Some(Ok(number)), total) = (parts.next(), parts.next()) else {
                    unwritten.tags += 1;
                    continue;
                };
                let total = total.and_then(Result::ok).unwrap_or(0);
                let mut value = vec![0, 0];
                value.extend_from_slice(&number.to_be_bytes());
                value.extend_from_slice(&total.to_be_bytes());
                if &atom == b"trkn" {
                    value.extend_from_slice(&[0, 0]);
                }
                writer.open(&atom);
                data_box(&mut writer, 0, &value);
                writer.close();
            }
            Some(atom @ [b't', b'm', b'p', b'o']) => {
                let Ok(tempo) = tag.value.trim().parse::<u16>() else {
                    unwritten.tags += 1;
                    continue;
                };
                writer.open(&atom);
                data_box(&mut writer, 21, &tempo.to_be_bytes());
                writer.close();
            }
            Some(atom) => {
                writer.open(&atom);
                data_box(&mut writer, 1, tag.value.as_bytes());
                writer.close();
            }
            None => {
                writer.open(b"----");
                writer.open_full(b"mean", 0, 0);
                writer.raw(b"com.apple.iTunes");
                writer.close();
                writer.open_full(b"name", 0, 0);
                writer.raw(name.as_bytes());
                writer.close();
                data_box(&mut writer, 1, tag.value.as_bytes());
                writer.close();
            }
        }
    }
    if !metadata.pictures.is_empty() {
        writer.open(b"covr");
        for picture in &metadata.pictures {
            let kind = match sniff_mime(&picture.data) {
                "image/jpeg" => 13,
                "image/png" => 14,
                "image/bmp" => 27,
                _ => 0,
            };
            data_box(&mut writer, kind, &picture.data);
        }
        writer.close();
    }
    writer.close();
    writer.close();
    (writer.finish(), unwritten)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn movie_with(udta: Vec<u8>) -> Movie {
        Movie {
            flavor: Flavor::Iso,
            major_brand: *b"isom",
            timescale: 1000,
            duration: 0,
            creation: 0,
            modification: 0,
            tracks: Vec::new(),
            udta: Some(udta),
            meta: None,
            fragmented: false,
            loose: Vec::new(),
            warnings: Vec::new(),
            index_first: false,
            made: Vec::new(),
        }
    }

    #[test]
    fn tags_written_read_back() {
        let mut metadata = Metadata::default();
        metadata.add(TagKey::Title, "A title");
        metadata.add(TagKey::Track, "3/12");
        metadata.add(TagKey::Other("LOCATION".into()), "+48.8577+002.2950/");
        metadata.add(TagKey::Other("MOOD".into()), "calm");
        metadata.pictures.push(Picture {
            kind: Picture::FRONT_COVER,
            mime: "image/png".into(),
            data: b"\x89PNG\r\n\x1a\n".to_vec(),
            ..Picture::default()
        });
        metadata.pictures.push(Picture {
            kind: Picture::FRONT_COVER,
            mime: "image/gif".into(),
            data: b"GIF89a".to_vec(),
            ..Picture::default()
        });
        let (udta, unwritten) = write(&metadata, Flavor::Iso);
        assert_eq!(unwritten, Unwritten::default());
        assert_eq!(read(&movie_with(udta)), metadata);

        let (udta, unwritten) = write(&metadata, Flavor::QuickTime);
        assert_eq!(
            unwritten,
            Unwritten {
                tags: 2,
                pictures: 2
            }
        );
        let back = read(&movie_with(udta));
        assert_eq!(back.first(&TagKey::Title), Some("A title"));
        assert_eq!(
            back.first(&TagKey::Other("LOCATION".into())),
            Some("+48.8577+002.2950/")
        );
        assert!(is_private(&TagKey::Other("LOCATION".into())));
    }

    #[test]
    fn damaged_tags_are_passed_over() {
        for udta in [
            vec![0, 0, 0, 99, b'm', b'e', b't', b'a'],
            vec![0xFF; 40],
            Vec::new(),
        ] {
            assert!(read(&movie_with(udta)).is_empty());
        }
    }
}
