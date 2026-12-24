//! What a stream copy says of a track it left out, of tags it removed
//! and of a cut, in one wording for every container: the copies within
//! MP4, MOV and M4A (`io::isobmff::remux`), those among Matroska, WebM,
//! Ogg, Opus, FLAC and MPEG-TS (`stream::filter`), and the crossings
//! between the two families (`converters::container::write_from`,
//! `stream::bridge`) all report through these, so whoever reads the
//! losses of one reads the same of another. A codec is named as `probe`
//! and `sublime info` name it (`h264`, `opus`).

/// Tags, cover art, dates and names were removed (`--strip-metadata`).
pub const TAGS_REMOVED: &str = "tags and other metadata were removed";

/// The text track that names an MP4's chapters stayed behind.
pub const CHAPTERS_LEFT_OUT: &str = "the chapters are left out: the target has no place for them";

/// A track of `kind` (`video`, `audio`, `subtitle`) was left out
/// because the copy was asked to (`--no-video`, `--no-audio`,
/// `--no-subtitles`), or
/// because the target is sound alone.
pub fn left_out(kind: &str, codec: &str) -> String {
    format!("the {kind} track ({codec}) was left out")
}

/// Files attached to the source (fonts, mostly) were left out: the
/// format written holds none.
pub fn attachments_left_out<'n>(names: impl Iterator<Item = &'n str>) -> String {
    const NAMED: usize = 5;
    let names: Vec<&str> = names.collect();
    let mut listed = names[..names.len().min(NAMED)].join(", ");
    if names.len() > NAMED {
        listed.push_str(&format!(" and {} more", names.len() - NAMED));
    }
    format!("attached files were left out: {listed}")
}

/// The `number`th audio track, from 1, was not the one asked for
/// (`--audio-track`).
pub fn audio_left_out(number: u32, codec: &str) -> String {
    format!("audio track {number} ({codec}) was left out")
}

/// Track `number` (from 1 among the source's tracks) was dropped
/// because `target`, the id of the format written, cannot hold it and
/// the copy was asked to drop such tracks (`--drop-unsupported`).
pub fn dropped(number: usize, kind: &str, codec: &str, target: &str) -> String {
    format!("track {number} ({kind}, {codec}) was dropped: {target} does not hold it")
}

/// The stretch a cut kept, in seconds of the source: a loss.
pub fn cut(start: f64, end: Option<f64>) -> String {
    let shown_end = match end {
        Some(end) => format!("{end:.3} s"),
        None => "the end".to_string(),
    };
    format!("cut to the stretch from {start:.3} s to {shown_end}")
}

/// The cut starts at a key frame, not where it was asked to: a warning,
/// or `None` when the two are the same to the microsecond.
pub fn cut_moved(start: f64, asked: f64) -> Option<String> {
    if asked - start > 1e-6 {
        return Some(format!(
            "the cut starts at {start:.3} s, the key frame before {asked:.3} s: nothing is re-encoded, so it cannot start between key frames"
        ));
    }
    if start - asked > 1e-6 {
        return Some(format!(
            "the cut starts at {start:.3} s, the first key frame after {asked:.3} s: nothing is re-encoded, so it cannot start between key frames"
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_is_said_with_its_bounds() {
        assert_eq!(
            cut(1.0, Some(4.2)),
            "cut to the stretch from 1.000 s to 4.200 s"
        );
        assert_eq!(
            cut(0.25, None),
            "cut to the stretch from 0.250 s to the end"
        );
        assert!(cut_moved(1.0, 1.0000001).is_none());
        let earlier = cut_moved(1.0, 1.5).unwrap_or_default();
        assert!(earlier.starts_with("the cut starts at 1.000 s, the key frame before 1.500 s"));
        let later = cut_moved(2.0, 1.5).unwrap_or_default();
        assert!(later.contains("the first key frame after 1.500 s"));
    }
}
