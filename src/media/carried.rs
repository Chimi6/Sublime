//! Which tags stay behind when a file's streams move to another family
//! of container. Some tags do not describe what a file holds but the
//! file itself: ffmpeg, writing a Matroska file from an MP4, records the
//! MP4's brands (`MAJOR_BRAND`, `MINOR_VERSION`, `COMPATIBLE_BRANDS`)
//! and its own name (`ENCODER`, as MP4's `©too` does) as tags of the
//! file, and the MP4 tracks' handler names and vendors as tags of the
//! tracks. Copied into a file of another kind they would say of the new
//! file what was true of the old one, so a copy that changes family
//! leaves them out, as ffmpeg does; nothing a person wrote is among
//! them, and within a family (MP4 to MOV, Matroska to WebM) a file's
//! tags are copied as they are.
//!
//! This is for tags read from Matroska, WebM, MP4, MOV and M4A files.
//! In an Ogg or a FLAC file `ENCODER` is a comment of the stream and
//! names the codec's encoder, which stays true of a copied stream: those
//! cross.

use crate::audio::{Metadata, TagKey};

/// Tags of a Matroska or MP4 file that describe the file, not its
/// content.
const OF_THE_FILE: [&str; 4] = [
    "MAJOR_BRAND",
    "MINOR_VERSION",
    "COMPATIBLE_BRANDS",
    "ENCODER",
];

/// Tags of a Matroska track that restate fields of the MP4 track it was
/// copied from.
const OF_THE_TRACK_ENTRY: [&str; 2] = ["HANDLER_NAME", "VENDOR_ID"];

/// Whether a tag of a Matroska or MP4 file goes with its streams into
/// another family of container.
pub fn file_tag_crosses(key: &TagKey) -> bool {
    !OF_THE_FILE.contains(&key.name())
}

/// Whether a tag of a Matroska track goes with the track into another
/// family of container. A track's `ENCODER` does: it names what coded
/// the stream.
pub fn track_tag_crosses(key: &TagKey) -> bool {
    !OF_THE_TRACK_ENTRY.contains(&key.name())
}

/// Leaves in `metadata` the tags that cross.
pub fn keep_what_crosses(metadata: &mut Metadata) {
    metadata.tags.retain(|tag| file_tag_crosses(&tag.key));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_describes_the_old_file_stays_behind() {
        let mut metadata = Metadata::default();
        for name in [
            "title",
            "major_brand",
            "MINOR_VERSION",
            "compatible_brands",
            "encoder",
            "COMMENT",
            "CREATION_TIME",
        ] {
            metadata.add(TagKey::from_name(name), "x");
        }
        keep_what_crosses(&mut metadata);
        let kept: Vec<&str> = metadata.tags.iter().map(|tag| tag.key.name()).collect();
        assert_eq!(kept, ["TITLE", "COMMENT", "CREATION_TIME"]);
        assert!(track_tag_crosses(&TagKey::from_name("ENCODER")));
        assert!(!track_tag_crosses(&TagKey::from_name("handler_name")));
        assert!(!track_tag_crosses(&TagKey::from_name("VENDOR_ID")));
    }
}
