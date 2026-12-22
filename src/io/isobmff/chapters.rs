//! Chapters in the two forms the MP4 family's players read. Nero's
//! `chpl` box is a list in the movie's `udta`: a time in units of 100 ns
//! and a title each, at most 255 of them. QuickTime's is a text track,
//! turned off so that nothing shows it as subtitles, whose samples are
//! the titles, each lasting until the next chapter; the tracks that have
//! chapters refer to it (`tref`, `chap`). It holds any number.

use crate::media::stream::Chapter;
use crate::media::{Codec, Edit, Track, TrackKind, rescale};

use super::boxes::BoxWriter;
use super::demux::{Flavor, IDENTITY};
use super::mux::{Look, SampleTables, TrackOut, handler_name};

/// The most chapters a `chpl` box counts, and the most bytes of a title.
pub const MOST_LISTED: usize = 255;

/// The text track's ticks a second: a frame's time at any usual rate is
/// near a whole number of them, and a chapter of 13 hours fits.
const TIMESCALE: u32 = 90_000;

/// The start of `text`, `most` bytes at most, cut between characters.
fn cut(text: &str, most: usize) -> &str {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The `chpl` box of `chapters`, the first `MOST_LISTED` of them; nothing
/// when there are none.
pub fn list(chapters: &[Chapter]) -> Vec<u8> {
    if chapters.is_empty() {
        return Vec::new();
    }
    let mut writer = BoxWriter::new();
    writer.open_full(b"chpl", 1, 0);
    writer.u32(0);
    writer.u8(chapters.len().min(MOST_LISTED) as u8);
    for chapter in chapters.iter().take(MOST_LISTED) {
        let title = cut(&chapter.title, 255);
        writer.u64(chapter.start / 100);
        writer.u8(title.len() as u8);
        writer.raw(title.as_bytes());
    }
    writer.finish()
}

/// QuickTime's description of a text track's samples: black on nothing,
/// in the default font.
fn sample_entry() -> Vec<u8> {
    let mut writer = BoxWriter::new();
    writer.open(b"text");
    writer.zeros(6);
    writer.u16(1);
    // Display flags; the text centred.
    writer.u32(0);
    writer.u32(1);
    // The background's colour, the text's box, eight bytes reserved, the
    // font and its face, three bytes reserved, the text's colour.
    writer.zeros(6 + 8 + 8 + 2 + 2 + 3 + 6);
    // The font's name: none.
    writer.u8(0);
    writer.finish()
}

/// The media header of a text track (`gmhd`): a `gmin` and a `text` box,
/// without which QuickTime does not take the track for chapters.
fn media_header() -> Vec<u8> {
    let mut writer = BoxWriter::new();
    writer.open(b"gmhd");
    writer.open_full(b"gmin", 0, 0);
    writer.u16(0x40);
    writer.u16(0x8000);
    writer.u16(0x8000);
    writer.u16(0x8000);
    writer.u32(0);
    writer.close();
    writer.open(b"text");
    for value in IDENTITY {
        writer.u32(value as u32);
    }
    writer.close();
    writer.finish()
}

/// The text track `id` of `chapters` (in order of time) for a movie of
/// `length` (ticks, ticks a second), and the bytes of its samples, which
/// go in the file at `position`.
pub fn track(
    chapters: &[Chapter],
    id: u32,
    length: (u64, u32),
    position: u64,
    flavor: Flavor,
) -> (TrackOut, Vec<u8>) {
    let (length, movie_timescale) = length;
    let ticks = |start: u64| {
        let start = i64::try_from(start).unwrap_or(i64::MAX);
        rescale(start, 1_000_000_000, TIMESCALE)
    };
    let first = chapters.first().map_or(0, |chapter| ticks(chapter.start));
    let end = rescale(
        i64::try_from(length).unwrap_or(i64::MAX),
        movie_timescale,
        TIMESCALE,
    );
    let mut tables = SampleTables::default();
    tables.begin_chunk(position);
    let mut samples = Vec::new();
    for (index, chapter) in chapters.iter().enumerate() {
        let start = ticks(chapter.start);
        let next = chapters
            .get(index + 1)
            .map_or(end, |next| ticks(next.start));
        let duration = next.saturating_sub(start).clamp(1, i64::from(u32::MAX)) as u32;
        let title = cut(&chapter.title, usize::from(u16::MAX));
        let from = samples.len();
        samples.extend_from_slice(&(title.len() as u16).to_be_bytes());
        samples.extend_from_slice(title.as_bytes());
        // The text is UTF-8.
        samples.extend_from_slice(b"\0\0\0\x0cencd\0\0\x01\0");
        tables.push((samples.len() - from) as u32, duration, 0, true);
    }
    let mut track = Track::new(id, TrackKind::Subtitle, Codec::Text, TIMESCALE);
    track.enabled = false;
    if first > 0 {
        // The first chapter starts after the movie does.
        track.edits = vec![
            Edit {
                duration: rescale(first, TIMESCALE, movie_timescale).max(0) as u64,
                media_time: None,
            },
            Edit {
                duration: rescale(
                    i64::try_from(tables.duration).unwrap_or(i64::MAX),
                    TIMESCALE,
                    movie_timescale,
                )
                .max(0) as u64,
                media_time: Some(0),
            },
        ];
    }
    let mut look = Look::of(&track, flavor);
    look.handler = *b"text";
    look.handler_name = handler_name("ChapterHandler", flavor);
    look.media_header = media_header();
    let out = TrackOut {
        track,
        entry: sample_entry(),
        more_entries: Vec::new(),
        tables,
        look,
    };
    (out, samples)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chapter(seconds: u64, title: &str) -> Chapter {
        Chapter {
            start: seconds * 1_000_000_000,
            title: title.to_string(),
            ..Chapter::default()
        }
    }

    #[test]
    fn a_list_states_times_and_titles() {
        assert!(list(&[]).is_empty());
        let made = list(&[chapter(0, "One"), chapter(2, "Zwölf")]);
        assert_eq!(made[..4], (made.len() as u32).to_be_bytes());
        assert_eq!(made[4..17], *b"chpl\x01\0\0\0\0\0\0\0\x02");
        assert_eq!(made[17..29], *b"\0\0\0\0\0\0\0\0\x03One");
        assert_eq!(made[29..37], 20_000_000u64.to_be_bytes());
        assert_eq!(made[37], 6);
    }

    #[test]
    fn a_long_title_is_cut_between_characters() {
        let long = "é".repeat(200);
        let made = list(&[chapter(0, &long)]);
        assert_eq!(made[25], 254);
        assert_eq!(made.len(), 26 + 254);
        let many: Vec<Chapter> = (0..300).map(|index| chapter(index, "")).collect();
        assert_eq!(list(&many)[16], 255);
    }

    #[test]
    fn the_track_lasts_as_long_as_the_movie() {
        let chapters = [chapter(1, "A"), chapter(4, "B")];
        let (out, samples) = track(&chapters, 3, (10_000, 1000), 500, Flavor::Iso);
        assert_eq!(out.tables.count, 2);
        assert_eq!(out.tables.duration, 9 * u64::from(TIMESCALE));
        assert_eq!(out.track.edits[0].duration, 1000);
        assert_eq!(out.track.edits[1].duration, 9000);
        assert_eq!(samples.len(), 2 * (2 + 1 + 12));
    }
}
