//! FLAC's metadata blocks: the stream's description (STREAMINFO), its
//! tags (a Vorbis comment block) and its pictures (PICTURE blocks), to
//! and from the hub's metadata.

use crate::audio::metadata::MAX_BYTES;
use crate::audio::{AudioError, Layout, Metadata, Notes, Picture, Source, TagKey};

pub const BLOCK_STREAMINFO: u8 = 0;
pub const BLOCK_PADDING: u8 = 1;
pub const BLOCK_APPLICATION: u8 = 2;
pub const BLOCK_SEEKTABLE: u8 = 3;
pub const BLOCK_VORBIS_COMMENT: u8 = 4;
pub const BLOCK_CUESHEET: u8 = 5;
pub const BLOCK_PICTURE: u8 = 6;

/// The most bytes a metadata block's body may be: its length is 24 bits.
pub const MAX_BLOCK_BYTES: usize = (1 << 24) - 1;

/// The tag a FLAC keeps a speaker mask in when its channels are not in
/// the order the channel count implies.
const CHANNEL_MASK_TAG: &str = "WAVEFORMATEXTENSIBLE_CHANNEL_MASK";

/// What we sign our Vorbis comment blocks with.
pub const VENDOR: &str = "Sublime";

/// The stream's description: the first metadata block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StreamInfo {
    pub min_block_size: u16,
    pub max_block_size: u16,
    /// Bytes of the smallest and largest frame; zero when not known.
    pub min_frame_size: u32,
    pub max_frame_size: u32,
    pub sample_rate: u32,
    pub channels: u8,
    pub bits: u8,
    /// Frames in the stream; zero when not known.
    pub total_samples: u64,
    /// The MD5 of the decoded samples; all zero when not known.
    pub md5: [u8; 16],
}

impl StreamInfo {
    pub const BYTES: usize = 34;

    pub fn parse(body: &[u8]) -> Result<StreamInfo, AudioError> {
        if body.len() < StreamInfo::BYTES {
            return Err(AudioError::malformed(
                "the FLAC stream description is too short",
            ));
        }
        let packed = u64::from_be_bytes([
            body[10], body[11], body[12], body[13], body[14], body[15], body[16], body[17],
        ]);
        let mut md5 = [0u8; 16];
        md5.copy_from_slice(&body[18..34]);
        let info = StreamInfo {
            min_block_size: u16::from_be_bytes([body[0], body[1]]),
            max_block_size: u16::from_be_bytes([body[2], body[3]]),
            min_frame_size: u32::from_be_bytes([0, body[4], body[5], body[6]]),
            max_frame_size: u32::from_be_bytes([0, body[7], body[8], body[9]]),
            sample_rate: (packed >> 44) as u32,
            channels: ((packed >> 41) & 0x7) as u8 + 1,
            bits: ((packed >> 36) & 0x1F) as u8 + 1,
            total_samples: packed & 0xF_FFFF_FFFF,
            md5,
        };
        if info.sample_rate == 0 {
            return Err(AudioError::malformed("the FLAC declares no sample rate"));
        }
        if info.bits < 4 {
            return Err(AudioError::malformed(
                "the FLAC declares samples of fewer than 4 bits",
            ));
        }
        Ok(info)
    }

    pub fn to_bytes(&self) -> [u8; StreamInfo::BYTES] {
        let mut body = [0u8; StreamInfo::BYTES];
        body[0..2].copy_from_slice(&self.min_block_size.to_be_bytes());
        body[2..4].copy_from_slice(&self.max_block_size.to_be_bytes());
        body[4..7].copy_from_slice(&self.min_frame_size.to_be_bytes()[1..]);
        body[7..10].copy_from_slice(&self.max_frame_size.to_be_bytes()[1..]);
        let packed = (u64::from(self.sample_rate) << 44)
            | (u64::from(self.channels - 1) << 41)
            | (u64::from(self.bits - 1) << 36)
            | (self.total_samples & 0xF_FFFF_FFFF);
        body[10..18].copy_from_slice(&packed.to_be_bytes());
        body[18..34].copy_from_slice(&self.md5);
        body
    }
}

/// `length` bytes from `at`, when the block holds them: no sum of the
/// file's numbers is made that could wrap.
fn piece(bytes: &[u8], at: usize, length: usize) -> Option<&[u8]> {
    bytes.get(at..)?.get(..length)
}

fn le32(bytes: &[u8], at: usize) -> Option<usize> {
    let field = piece(bytes, at, 4)?;
    Some(u32::from_le_bytes([field[0], field[1], field[2], field[3]]) as usize)
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    let field = piece(bytes, at, 4)?;
    Some(u32::from_be_bytes([field[0], field[1], field[2], field[3]]))
}

/// Reads a Vorbis comment block's fields into `metadata`. Returns the
/// speaker mask when the block carries one. Damage ends the block where
/// it lies, with a warning.
pub fn read_comments(body: &[u8], metadata: &mut Metadata, notes: &mut Notes) -> Option<Layout> {
    let mut layout = None;
    let damaged = "the FLAC's tag block is damaged: what follows the damage is dropped";
    let Some(vendor_length) = le32(body, 0) else {
        notes.warn(damaged);
        return None;
    };
    let mut at = vendor_length.saturating_add(4);
    let Some(count) = le32(body, at) else {
        notes.warn(damaged);
        return None;
    };
    at += 4;
    for _ in 0..count {
        let field = le32(body, at).and_then(|length| piece(body, at + 4, length));
        let Some(field) = field else {
            notes.warn(damaged);
            break;
        };
        at += 4 + field.len();
        let text = String::from_utf8_lossy(field);
        let Some((name, value)) = text.split_once('=') else {
            continue;
        };
        if name.eq_ignore_ascii_case(CHANNEL_MASK_TAG) {
            let digits = value
                .trim()
                .trim_start_matches("0x")
                .trim_start_matches("0X");
            if let Ok(mask) = u32::from_str_radix(digits, 16) {
                layout = Some(Layout(mask));
            }
            continue;
        }
        // DESCRIPTION is the comment field of the Vorbis recommendation;
        // players write and read COMMENT.
        let key = if name.eq_ignore_ascii_case("DESCRIPTION") {
            TagKey::Comment
        } else {
            TagKey::from_name(name)
        };
        metadata.add(key, value);
    }
    layout
}

/// A Vorbis comment block's body for `metadata`'s tags, with the speaker
/// mask when the layout says more than the channel count.
pub fn write_comments(metadata: &Metadata, layout: Layout, channels: u16) -> Vec<u8> {
    let mut fields: Vec<String> = Vec::new();
    for tag in &metadata.tags {
        // A field name is printable ASCII without '='.
        let name: String = tag
            .key
            .name()
            .chars()
            .map(|character| match character {
                ' '..='<' | '>'..='}' => character,
                _ => '_',
            })
            .collect();
        fields.push(format!("{name}={}", tag.value));
    }
    if layout.differs_from_implied(channels) {
        fields.push(format!("{CHANNEL_MASK_TAG}=0x{:04X}", layout.0));
    }
    let mut body = Vec::new();
    body.extend_from_slice(&(VENDOR.len() as u32).to_le_bytes());
    body.extend_from_slice(VENDOR.as_bytes());
    body.extend_from_slice(&(fields.len() as u32).to_le_bytes());
    for field in fields {
        body.extend_from_slice(&(field.len() as u32).to_le_bytes());
        body.extend_from_slice(field.as_bytes());
    }
    body
}

/// Reads a PICTURE block; `None` when it is damaged.
pub fn read_picture(body: &[u8]) -> Option<Picture> {
    let kind = be32(body, 0)?;
    let mime_length = be32(body, 4)? as usize;
    let mime = piece(body, 8, mime_length)?;
    let mut at = 8 + mime_length;
    let description_length = be32(body, at)? as usize;
    let description = piece(body, at + 4, description_length)?;
    at += 4 + description_length;
    let width = be32(body, at)?;
    let height = be32(body, at + 4)?;
    let depth = be32(body, at + 8)?;
    let colors = be32(body, at + 12)?;
    let data_length = be32(body, at + 16)? as usize;
    let data = piece(body, at + 20, data_length)?;
    Some(Picture {
        kind: kind.min(255) as u8,
        mime: String::from_utf8_lossy(mime).into_owned(),
        description: String::from_utf8_lossy(description).into_owned(),
        width,
        height,
        depth,
        colors,
        data: data.to_vec(),
    })
}

/// A PICTURE block's body.
pub fn write_picture(picture: &Picture) -> Vec<u8> {
    let mime = if picture.mime.is_empty() {
        crate::audio::metadata::sniff_mime(&picture.data)
    } else {
        &picture.mime
    };
    // The block states the image's size; a tag that did not is measured.
    let stated = picture.width != 0 || picture.height != 0;
    let (width, height, depth) = if stated {
        (picture.width, picture.height, picture.depth)
    } else {
        crate::audio::metadata::image_size(&picture.data).unwrap_or((0, 0, 0))
    };
    let mut body = Vec::with_capacity(picture.data.len() + 64);
    body.extend_from_slice(&u32::from(picture.kind).to_be_bytes());
    body.extend_from_slice(&(mime.len() as u32).to_be_bytes());
    body.extend_from_slice(mime.as_bytes());
    body.extend_from_slice(&(picture.description.len() as u32).to_be_bytes());
    body.extend_from_slice(picture.description.as_bytes());
    for field in [width, height, depth, picture.colors] {
        body.extend_from_slice(&field.to_be_bytes());
    }
    body.extend_from_slice(&(picture.data.len() as u32).to_be_bytes());
    body.extend_from_slice(&picture.data);
    body
}

/// Reads the metadata blocks after the `fLaC` marker. Returns the stream
/// description, the tags and pictures, and the speaker mask if any.
/// (The FLAC reader's; a media-only build reads them a block at a time.)
#[cfg(any(feature = "audio", not(feature = "trimmed")))]
pub(super) fn read_blocks(
    source: &mut Source<'_>,
    notes: &mut Notes,
) -> Result<(StreamInfo, Metadata, Option<Layout>), AudioError> {
    let mut blocks = Blocks::default();
    while !blocks.next(source, notes)? {}
    blocks.finish()
}

/// The metadata blocks read so far: `read_blocks` a block at a time,
/// for a reader whose source may make it wait (a file read a slice at a
/// time). A block that fails changes nothing here, so a block whose
/// bytes were not in is read again from its start.
#[derive(Default)]
pub(super) struct Blocks {
    info: Option<StreamInfo>,
    metadata: Metadata,
    layout: Option<Layout>,
}

impl Blocks {
    /// Reads the next block; `true` when it was the last.
    pub(super) fn next(
        &mut self,
        source: &mut Source<'_>,
        notes: &mut Notes,
    ) -> Result<bool, AudioError> {
        let Blocks {
            info,
            metadata,
            layout,
        } = self;
        let mut header = [0u8; 4];
        source.read_exact(&mut header)?;
        let last = header[0] & 0x80 != 0;
        let kind = header[0] & 0x7F;
        let length = u64::from(u32::from_be_bytes([0, header[1], header[2], header[3]]));
        match (kind, &*info) {
            (BLOCK_STREAMINFO, None) => {
                let body = source.read_bytes(length, 1 << 16)?;
                *info = Some(StreamInfo::parse(&body)?);
            }
            (_, None) => {
                return Err(AudioError::malformed(
                    "the FLAC does not start with its stream description",
                ));
            }
            (BLOCK_VORBIS_COMMENT, Some(_)) => {
                let body = source.read_bytes(length, MAX_BYTES)?;
                *layout = read_comments(&body, metadata, notes).or(*layout);
            }
            (BLOCK_PICTURE, Some(_)) => {
                let body = source.read_bytes(length, MAX_BYTES)?;
                match read_picture(&body) {
                    Some(picture) => metadata.pictures.push(picture),
                    None => notes.warn("a damaged FLAC picture block is dropped"),
                }
            }
            (kind, Some(_)) => {
                match kind {
                    BLOCK_APPLICATION => {
                        notes.warn("an application's own FLAC block is dropped (it is not carried)")
                    }
                    BLOCK_CUESHEET => {
                        notes.warn("the FLAC's cue sheet is dropped (it is not carried)")
                    }
                    BLOCK_STREAMINFO => {
                        return Err(AudioError::malformed(
                            "the FLAC has two stream descriptions",
                        ));
                    }
                    _ => {}
                }
                if source.skip(length)? < length {
                    return Err(AudioError::malformed("the file ends inside a chunk"));
                }
            }
        }
        if metadata.bytes() > MAX_BYTES {
            return Err(AudioError::malformed(
                "the file's tags are too large to hold",
            ));
        }
        Ok(last)
    }

    /// The description, the tags and pictures, and the speaker mask.
    pub(super) fn finish(self) -> Result<(StreamInfo, Metadata, Option<Layout>), AudioError> {
        match self.info {
            Some(info) => Ok((info, self.metadata, self.layout)),
            None => Err(AudioError::malformed(
                "the FLAC does not start with its stream description",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stream_description_round_trips() {
        let info = StreamInfo {
            min_block_size: 4096,
            max_block_size: 4096,
            min_frame_size: 14,
            max_frame_size: 0x01_2345,
            sample_rate: 96000,
            channels: 6,
            bits: 24,
            total_samples: 0xF_1234_5678,
            md5: [7; 16],
        };
        assert_eq!(StreamInfo::parse(&info.to_bytes()).unwrap(), info);
        assert!(StreamInfo::parse(&[0; 33]).is_err());
        assert!(StreamInfo::parse(&[0; 34]).is_err());
    }

    #[test]
    fn tags_round_trip_with_the_speaker_mask() {
        let mut metadata = Metadata::default();
        metadata.add(TagKey::Title, "Tïtle = x");
        metadata.add(TagKey::Artist, "One");
        metadata.add(TagKey::Artist, "Two");
        metadata.add(TagKey::Other("ALBUMARTIST".to_string()), "Three");
        let body = write_comments(&metadata, Layout(0x60F), 6);
        let mut back = Metadata::default();
        let mut notes = Notes::default();
        let layout = read_comments(&body, &mut back, &mut notes);
        assert_eq!(layout, Some(Layout(0x60F)));
        assert_eq!(back, metadata);
        assert_eq!(notes, Notes::default());
        let plain = write_comments(&metadata, Layout::implied(6), 6);
        assert_eq!(read_comments(&plain, &mut back, &mut notes), None);
    }

    #[test]
    fn damaged_tag_blocks_keep_what_came_before() {
        let mut metadata = Metadata::default();
        metadata.add(TagKey::Title, "kept");
        metadata.add(TagKey::Album, "lost");
        let body = write_comments(&metadata, Layout::UNSPECIFIED, 2);
        for length in 0..body.len() {
            let mut back = Metadata::default();
            let mut notes = Notes::default();
            read_comments(&body[..length], &mut back, &mut notes);
            assert_eq!(notes.warnings.len(), 1, "{length}");
        }
        let mut lying = body.clone();
        lying[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut back = Metadata::default();
        let mut notes = Notes::default();
        read_comments(&lying, &mut back, &mut notes);
        assert!(back.is_empty());
    }

    #[test]
    fn pictures_round_trip_and_damage_is_refused() {
        let picture = Picture {
            kind: 3,
            mime: "image/jpeg".to_string(),
            description: "côver".to_string(),
            width: 600,
            height: 500,
            depth: 24,
            colors: 0,
            data: vec![0xFF, 0xD8, 0xFF, 1, 2, 3],
        };
        let body = write_picture(&picture);
        assert_eq!(read_picture(&body), Some(picture));
        for length in 0..body.len() {
            assert_eq!(read_picture(&body[..length]), None);
        }
    }
}
