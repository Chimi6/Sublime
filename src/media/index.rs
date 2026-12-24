//! A file's tracks described for a player and an editor, and the index
//! of a track's samples as columns: what a page needs to decode a file
//! with WebCodecs, seek in it and cut it, without holding more than the
//! index. `io::isobmff::index` fills these from MP4, MOV, M4A and 3GP
//! files; `DOCS/formats/media.md` ("The index for a player") is the
//! contract in prose.

use super::params::{Colour, Light, Mastering, Stream};
use super::{Codec, TrackKind};

/// Decoding can start at this sample and everything shown from it on
/// decodes: an IDR picture, a key frame.
pub const SYNC: u8 = 1;
/// Decoding can start at this sample, but it does not start a closed
/// group: pictures shown before it or frames after it may need what
/// came before (a recovery point, a clean random access picture, an
/// intra-only frame).
pub const OPEN: u8 = 2;
/// A picture shown before the key picture it follows that needs the
/// group before that one: skipped when decoding starts at its key.
pub const LEADING: u8 = 4;
/// No other picture refers to this one: it may be dropped.
pub const DISPOSABLE: u8 = 8;
/// The sample's bytes are missing or are not a picture.
pub const DAMAGED: u8 = 16;

/// How far the flags of an index were checked against the samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Level {
    /// What the container says, and what the timestamps show.
    #[default]
    Container,
    /// Every sample the container calls a key: its first bytes read.
    Keys,
    /// Every sample's first bytes read.
    All,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Container => "container",
            Level::Keys => "keys",
            Level::All => "all",
        }
    }

    pub fn named(name: &str) -> Option<Level> {
        match name {
            "container" => Some(Level::Container),
            "keys" => Some(Level::Keys),
            "all" => Some(Level::All),
            _ => None,
        }
    }
}

/// What a file is, beside its tracks.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    /// `mp4` (MP4, M4A, 3GP), `mov`, `matroska`, `webm` or `mpegts`.
    pub container: &'static str,
    pub brand: String,
    pub fragmented: bool,
    /// When the file says it was made, in seconds from 1970.
    pub created: Option<i64>,
    /// The index lies before the media.
    pub index_first: bool,
    pub timescale: u32,
    pub duration: u64,
}

/// The samples of one track in decode order, a column a field.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SampleIndex {
    pub timescale: u32,
    /// Where each sample's bytes start in the file; -1 for one that is
    /// not one run of bytes.
    pub offset: Vec<i64>,
    pub size: Vec<u32>,
    /// Decode times in the track's timescale.
    pub dts: Vec<i64>,
    /// Presentation time less decode time.
    pub pts_offset: Vec<i32>,
    pub duration: Vec<u32>,
    pub flags: Vec<u8>,
    /// The media time presentation starts from (the edit list's): what
    /// to take off a presentation time so the first shown is at zero.
    pub start_ticks: i64,
    /// The length of what is presented, in the track's timescale.
    pub presented_ticks: u64,
    /// The most samples that come before a sample in decode order and
    /// after it in presentation order: what a decoder holds before its
    /// output is in order.
    pub reorder_depth: u32,
    /// How far `flags` were checked.
    pub level: Level,
}

/// One entry of an edit list, in the track's own timescale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditInfo {
    /// The media time the stretch plays from; -1 for a gap.
    pub media_ticks: i64,
    pub duration_ticks: u64,
    pub rate: f64,
}

/// A video track's picture.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VideoInfo {
    pub coded_width: u32,
    pub coded_height: u32,
    /// The size shown: the clean aperture stretched by the pixel's
    /// shape, before any rotation.
    pub display_width: u32,
    pub display_height: u32,
    pub pixel_aspect: (u32, u32),
    /// Quarter turns clockwise, and a mirroring left to right done
    /// before them.
    pub rotation: u16,
    pub flip: bool,
    /// The display matrix in real numbers, when it is neither.
    pub matrix: Option<[f64; 9]>,
    /// Frames a second as a fraction, when every frame lasts the same.
    pub frame_rate: Option<(u32, u32)>,
    pub variable: bool,
    pub min_frame_ticks: u32,
    pub max_frame_ticks: u32,
    pub stream: Stream,
    pub colour: Option<Colour>,
    pub high_range: Option<HighRange>,
    pub has_b_frames: bool,
    /// Every sync sample starts a closed group: no picture after one is
    /// shown before it.
    pub closed_groups: bool,
}

/// How a picture's high dynamic range is coded.
#[derive(Debug, Clone, PartialEq)]
pub struct HighRange {
    /// `pq`, `hlg` or `dolby-vision`.
    pub kind: &'static str,
    pub mastering: Option<Mastering>,
    pub light: Option<Light>,
    /// Dolby Vision's profile, level and compatibility with a base
    /// layer, when the file has its configuration.
    pub dolby: Option<(u8, u8, u8)>,
}

/// An audio track's sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AudioInfo {
    pub sample_rate: u32,
    pub channels: u16,
    /// Samples a decoder gives before the first that was recorded, and
    /// after the last, when the file says.
    pub encoder_delay: u32,
    pub padding: u32,
}

/// One track, described.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackInfo {
    pub id: u32,
    pub kind: TrackKind,
    pub codec: Codec,
    /// RFC 6381, from the stream; empty for a codec with none.
    pub codec_string: String,
    /// The codec's configuration in the form `media::Codec` gives:
    /// WebCodecs' `description`.
    pub description: Vec<u8>,
    pub timescale: u32,
    pub sample_count: usize,
    pub keyframe_count: usize,
    /// Bits a second over the track's length.
    pub bitrate: Option<u64>,
    pub duration_ticks: u64,
    pub language: String,
    pub name: String,
    pub enabled: bool,
    /// As `media::Track` says them, of subtitles.
    pub default: bool,
    pub forced: bool,
    pub chapters: bool,
    pub edits: Vec<EditInfo>,
    /// Where the track's first presented sample sits on the movie's
    /// clock, in microseconds.
    pub start_us: i64,
    pub video: Option<VideoInfo>,
    pub audio: Option<AudioInfo>,
}

/// Marks the pictures shown before the open key picture they follow
/// (`LEADING`), from the times alone: `pts` is each sample's
/// presentation time, in decode order. With `demote`, a `SYNC` sample
/// that pictures after it are shown before is made `OPEN` first (H.264:
/// nothing follows an IDR picture that is shown before it). With
/// `promote`, an `OPEN` sample with no such picture becomes `SYNC`
/// (HEVC: a clean random access picture without leading pictures starts
/// a closed group). With `mark` off, `LEADING` is left as it is (the
/// samples themselves said which pictures are skipped).
pub fn leading_by_time(pts: &[i64], flags: &mut [u8], demote: bool, promote: bool, mark: bool) {
    let mut key: Option<usize> = None;
    let mut led = false;
    let count = pts.len().min(flags.len());
    for at in 0..=count {
        let is_key = at < count && flags[at] & (SYNC | OPEN) != 0;
        if (at == count || is_key)
            && let Some(start) = key
        {
            // The group that ends here is settled.
            if demote && led && flags[start] & SYNC != 0 {
                flags[start] = flags[start] & !SYNC | OPEN;
            }
            let open = flags[start] & OPEN != 0;
            if promote && open && !led {
                flags[start] = flags[start] & !OPEN | SYNC;
            }
            if mark && open && led {
                for later in start + 1..at {
                    if pts[later] < pts[start] {
                        flags[later] |= LEADING;
                    }
                }
            }
        }
        if at == count {
            break;
        }
        if is_key {
            key = Some(at);
            led = false;
        } else if let Some(start) = key {
            let before = pts[at] < pts[start];
            led = led
                || if mark {
                    before
                } else {
                    flags[at] & LEADING != 0
                };
        }
    }
}

/// The most samples that come before a sample in decode order and after
/// it in presentation order, looking `WINDOW` samples back: no codec
/// reorders further.
pub fn reorder_depth(pts: &[i64]) -> u32 {
    const WINDOW: usize = 32;
    let mut most = 0;
    for (at, time) in pts.iter().enumerate() {
        let from = at.saturating_sub(WINDOW);
        let later = pts[from..at].iter().filter(|other| *other > time).count();
        most = most.max(later);
    }
    most as u32
}

/// Whether no picture after a sync sample is shown before it.
pub fn closed_by_time(present: &[i64], flags: &[u8]) -> bool {
    let mut key: Option<i64> = None;
    for (time, flags) in present.iter().zip(flags) {
        if flags & SYNC != 0 {
            key = Some(*time);
        } else if key.is_some_and(|key| *time < key) {
            return false;
        }
    }
    true
}

pub fn gcd(first: u32, second: u32) -> u32 {
    let (mut larger, mut smaller) = (first, second);
    while smaller != 0 {
        (larger, smaller) = (smaller, larger % smaller);
    }
    larger
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_pictures_are_found_by_time() {
        // I P B B | I B B P, the second group open: its B pictures are
        // shown before its I.
        let pts = [0, 3, 1, 2, 6, 4, 5, 7];
        let mut flags = [SYNC, 0, 0, 0, SYNC, 0, 0, 0];
        leading_by_time(&pts, &mut flags, true, false, true);
        assert_eq!(flags, [SYNC, 0, 0, 0, OPEN, LEADING, LEADING, 0]);
        // Without the demotion a sync sample is believed.
        let mut flags = [SYNC, 0, 0, 0, SYNC, 0, 0, 0];
        leading_by_time(&pts, &mut flags, false, false, true);
        assert_eq!(flags, [SYNC, 0, 0, 0, SYNC, 0, 0, 0]);
        // An open key with nothing shown before it is a closed start.
        let mut flags = [OPEN, 0, 0, 0, OPEN, 0, 0, 0];
        leading_by_time(&pts, &mut flags, false, true, true);
        assert_eq!(flags, [SYNC, 0, 0, 0, OPEN, LEADING, LEADING, 0]);
    }

    #[test]
    fn reorder_depth_is_counted() {
        assert_eq!(reorder_depth(&[0, 1, 2, 3]), 0);
        assert_eq!(reorder_depth(&[0, 3, 1, 2]), 1);
        // A pyramid: I P B b b, the two b after both B and P.
        assert_eq!(reorder_depth(&[0, 4, 2, 1, 3]), 2);
        assert_eq!(reorder_depth(&[]), 0);
    }
}
