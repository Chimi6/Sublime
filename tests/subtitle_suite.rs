//! Subtitles as tracks and as files: the same three cues as ffmpeg,
//! mkvmerge and MP4Box write them into each container
//! (`scripts/gen-subtitle-fixtures.sh`) are read, carried into every other
//! container and taken out again; subtitle files are put into videos; and
//! damaged and enormous ones are not trusted.
#![cfg(any(feature = "media", not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::converter::{ConvertError, ConvertOptions, Input};
use sublime::event::{Context, Event, Sink, amend_bytes};
use sublime::io::isobmff::demux::Mp4Demuxer;
use sublime::media::options::{CopyOptions, Layout, SubtitleFile, parse_subtitles};
use sublime::media::{Codec, Demuxer, Media, TrackKind};

fn fixture(name: &str) -> Vec<u8> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/fixtures");
    path.push(name);
    fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[derive(Default)]
struct Said {
    losses: Vec<String>,
    warnings: Vec<String>,
}

impl Sink for Said {
    fn emit(&mut self, event: &Event) {
        match event {
            Event::LossDetected { description, .. } => self.losses.push(description.clone()),
            Event::Warning { message } => self.warnings.push(message.clone()),
            _ => {}
        }
    }
}

fn convert(
    bytes: &[u8],
    from: &str,
    to: &str,
    copy: CopyOptions,
) -> Result<(Vec<u8>, Said), ConvertError> {
    let known = sublime::registry::all_formats();
    let find = |id: &str| sublime::format::find_by_id(id, &known).expect("a format");
    let plan = sublime::registry::plan(find(from), find(to), &Default::default(), copy.is_set())
        .unwrap_or_else(|_| panic!("no path from {from} to {to}"));
    assert_eq!(plan.hops.len(), 1, "{from} to {to}");
    let options = ConvertOptions {
        copy,
        ..ConvertOptions::default()
    };
    let mut said = Said::default();
    let mut context = Context::new(&mut said, &options);
    let mut input = Cursor::new(bytes);
    let mut output = Vec::new();
    plan.hops[0]
        .converter
        .convert(Input::Rewindable(&mut input), &mut output, &mut context)?;
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    Ok((output, said))
}

fn plain(bytes: &[u8], from: &str, to: &str) -> (Vec<u8>, Said) {
    convert(bytes, from, to, CopyOptions::default())
        .unwrap_or_else(|error| panic!("{from} to {to}: {error}"))
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).expect("UTF-8")
}

/// The fixtures, the format each is in, and how much of the styling the
/// program that wrote it kept: all, all but the colour, none.
const FIXTURES: [(&str, &str, Kept); 7] = [
    ("subtitle/mkvmerge-srt.mkv", "mkv", Kept::All),
    ("subtitle/mkvmerge-webvtt.mkv", "mkv", Kept::All),
    ("subtitle/ffmpeg-ass.mkv", "mkv", Kept::All),
    ("subtitle/ffmpeg-webvtt.webm", "webm", Kept::NoColour),
    ("subtitle/mp4box-tx3g.mp4", "mp4", Kept::All),
    ("subtitle/mp4box-wvtt.mp4", "mp4", Kept::All),
    ("subtitle/ffmpeg-text.mov", "mov", Kept::Nothing),
];

#[derive(Clone, Copy, PartialEq)]
enum Kept {
    All,
    NoColour,
    Nothing,
}

/// The cues as SubRip.
fn wanted(kept: Kept) -> String {
    let all = "1\n00:00:00,500 --> 00:00:01,250\nOne <i>slanted</i> & <b>bold</b>\n\n2\n00:00:01,250 --> 00:00:02,000\nTwo\nlines, größer 字幕\n\n3\n00:00:03,000 --> 00:00:03,900\n<font color=\"#ff0000\">Red</font> after a gap\n\n";
    let mut wanted = all.to_string();
    if kept != Kept::All {
        wanted = wanted
            .replace("<font color=\"#ff0000\">", "")
            .replace("</font>", "");
    }
    if kept == Kept::Nothing {
        for tag in ["<i>", "</i>", "<b>", "</b>"] {
            wanted = wanted.replace(tag, "");
        }
    }
    wanted
}

#[test]
fn every_programs_tracks_are_taken_out() {
    for (name, from, kept) in FIXTURES {
        let bytes = fixture(name);
        let (srt, _) = plain(&bytes, from, "srt");
        assert_eq!(text(srt.clone()), wanted(kept), "{name}");
        // By way of WebVTT the same.
        let (vtt, _) = plain(&bytes, from, "vtt");
        assert!(vtt.starts_with(b"WEBVTT\n\n"), "{name}");
        assert_eq!(plain(&vtt, "vtt", "srt").0, srt, "{name}");
    }
    // What WebVTT alone says is kept where both ends are WebVTT.
    for name in ["subtitle/mkvmerge-webvtt.mkv", "subtitle/mp4box-wvtt.mp4"] {
        let from = name.rsplit('.').next().unwrap();
        let vtt = text(plain(&fixture(name), from, "vtt").0);
        assert!(
            vtt.contains("intro\n00:00:00.500 --> 00:00:01.250 line:0 align:start\n"),
            "{name}: {vtt}"
        );
    }
}

#[test]
fn every_track_crosses_into_every_container() {
    for (name, from, kept) in FIXTURES {
        let bytes = fixture(name);
        for to in ["mkv", "webm", "mp4", "mov"] {
            // The sound is Opus or AAC: WebM takes the one.
            let copy = CopyOptions {
                drop_unsupported: true,
                ..CopyOptions::default()
            };
            let (made, said) = convert(&bytes, from, to, copy)
                .unwrap_or_else(|error| panic!("{name} to {to}: {error}"));
            let srt = text(plain(&made, to, "srt").0);
            assert_eq!(srt, wanted(kept), "{name} to {to}");
            if name.contains("webvtt.mkv") && matches!(to, "mp4" | "mov") {
                let placed = said.losses.iter().any(|loss| loss.contains("the place"));
                assert!(placed, "{name} to {to}: {:?}", said.losses);
            }
            if matches!(to, "mp4" | "mov") {
                let pieces = CopyOptions {
                    layout: Some(Layout::Fragmented),
                    ..CopyOptions::default()
                };
                let (made, _) = convert(&bytes, from, to, pieces)
                    .unwrap_or_else(|error| panic!("{name} to {to} in pieces: {error}"));
                let srt = text(plain(&made, to, "srt").0);
                assert_eq!(srt, wanted(kept), "{name} to {to} in pieces");
            }
        }
    }
}

fn subtitle_file(name: &str, spec: &str) -> SubtitleFile {
    SubtitleFile {
        bytes: fixture(name),
        ..parse_subtitles(spec).expect("a subtitle file")
    }
}

fn mp4_media(bytes: &[u8]) -> Media {
    let mut source = bytes;
    Mp4Demuxer::open(&mut source)
        .expect("reads")
        .media()
        .clone()
}

#[test]
fn files_are_put_into_videos() {
    let videos = [
        ("mp4/h264-aac.mp4", "mp4"),
        ("mp4/h264-aac.mov", "mov"),
        ("containers/vp9-vorbis.webm", "webm"),
        ("containers/h264-aac-srt.mkv", "mkv"),
    ];
    for (name, from) in videos {
        let bytes = fixture(name);
        for to in ["mp4", "mov", "mkv", "webm"] {
            let copy = CopyOptions {
                drop_unsupported: true,
                no_subtitles: false,
                subtitles: vec![
                    subtitle_file("subtitle/cues.srt", "a.en.srt,name=English,default"),
                    subtitle_file("subtitle/cues.vtt", "b.vtt,language=pt-BR,forced"),
                    subtitle_file("subtitle/cues.ass", "c.ass"),
                ],
                ..CopyOptions::default()
            };
            let what = format!("{name} to {to}");
            let (made, _) =
                convert(&bytes, from, to, copy).unwrap_or_else(|error| panic!("{what}: {error}"));
            let own = u32::from(name.contains("srt"));
            for (place, kept) in [(1, Kept::All), (2, Kept::All), (3, Kept::All)] {
                let nth = CopyOptions {
                    subtitle_track: Some(own + place),
                    ..CopyOptions::default()
                };
                let (srt, _) = convert(&made, to, "srt", nth).expect("taken out");
                assert_eq!(text(srt), wanted(kept), "{what}: track {place}");
            }
            if !matches!(to, "mp4" | "mov") {
                continue;
            }
            let media = mp4_media(&made);
            let texts: Vec<_> = media
                .tracks
                .iter()
                .filter(|track| track.kind == TrackKind::Subtitle)
                .skip(own as usize)
                .collect();
            assert_eq!(texts[0].language, "eng", "{what}");
            assert_eq!(texts[0].name, "English", "{what}");
            assert!(texts[0].default && !texts[0].forced, "{what}");
            assert_eq!(texts[1].language, "pt-BR", "{what}");
            assert!(!texts[1].default && texts[1].forced, "{what}");
            assert!(texts.iter().all(|track| track.codec == Codec::Text));
        }
    }
}

/// A script's styling is kept as a file and as a track, and only what is
/// dropped is said to be.
#[test]
fn a_scripts_styling_is_kept_into_files_and_tracks() {
    let script = "[Script Info]\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, Bold, Italic, Underline\nStyle: Default,Arial,20,&H00FFFFFF,0,0,0\nStyle: Thought,Arial,20,&H00FFFFFF,0,-1,0\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:00.00,0:00:01.00,Default,,0,0,0,,{\\i1}Hey{\\i0}, {\\c&H00FFFF&}you\nDialogue: 0,0:00:01.00,0:00:02.00,Thought,,0,0,0,,Hm\n";
    let wanted = "1\n00:00:00,000 --> 00:00:01,000\n<i>Hey</i>, <font color=\"#ffff00\">you</font>\n\n2\n00:00:01,000 --> 00:00:02,000\n<i>Hm</i>\n\n";
    let (srt, said) = plain(script.as_bytes(), "ass", "srt");
    assert_eq!(text(srt), wanted);
    assert_eq!(said.losses, [""; 0]);
    let (vtt, said) = plain(script.as_bytes(), "ass", "vtt");
    assert!(text(vtt).contains("<i>Hey</i>, <c.yellow>you</c>\n"));
    assert_eq!(said.losses, [""; 0]);
    let (_, said) = plain(&fixture("subtitle/ffmpeg-ass.mkv"), "mkv", "srt");
    assert!(
        said.losses
            .iter()
            .any(|loss| loss.contains("were kept; fonts")),
        "{:?}",
        said.losses
    );
    // A style that comes after the line that names it is not known there.
    let late = "[Events]\nDialogue: 0,0:00:00.00,0:00:01.00,Thought,,0,0,0,,Hm\n[V4+ Styles]\nStyle: Thought,Arial,20,&H0,0,0,0,0,-1\n";
    let (_, said) = plain(late.as_bytes(), "ass", "srt");
    assert!(
        said.losses[0].contains("1 style(s) stated after"),
        "{:?}",
        said.losses
    );
}

/// Leaving the source's subtitles out leaves the files put in: they take
/// its place.
#[test]
fn files_take_the_place_of_what_is_there() {
    for (name, from) in [
        ("containers/h264-aac-srt.mkv", "mkv"),
        ("mp4/subtitle.mp4", "mp4"),
    ] {
        for to in ["mkv", "mp4", "mov"] {
            let copy = CopyOptions {
                no_subtitles: true,
                subtitles: vec![subtitle_file("subtitle/cues.srt", "a.srt")],
                ..CopyOptions::default()
            };
            let (made, _) = convert(&fixture(name), from, to, copy).expect("replaced");
            let (srt, said) = plain(&made, to, "srt");
            assert_eq!(text(srt), wanted(Kept::All), "{name} to {to}");
            assert!(said.warnings.is_empty(), "{name} to {to}: one track");
        }
    }
}

#[test]
fn a_cut_takes_the_subtitles_with_it() {
    let srt = b"1\n00:00:00,200 --> 00:00:01,200\nover the cut\n\n2\n00:00:01,500 --> 00:00:03,000\nover the end\n\n3\n00:00:04,000 --> 00:00:05,000\nafter\n";
    let sound = fixture("subtitle/ffmpeg-webvtt.webm");
    let cut = CopyOptions {
        no_subtitles: false,
        start: Some(1_000_000),
        end: Some(2_000_000),
        subtitles: vec![SubtitleFile {
            file: "a.srt".to_string(),
            bytes: srt.to_vec(),
            ..SubtitleFile::default()
        }],
        ..CopyOptions::default()
    };
    for to in ["mkv", "webm"] {
        let (made, _) = convert(&sound, "webm", to, cut.clone()).expect("cut");
        let second = CopyOptions {
            subtitle_track: Some(2),
            ..CopyOptions::default()
        };
        let (srt, _) = convert(&made, to, "srt", second).expect("taken out");
        assert_eq!(
            text(srt),
            "1\n00:00:00,000 --> 00:00:00,200\nover the cut\n\n2\n00:00:00,500 --> 00:00:01,000\nover the end\n\n",
            "{to}"
        );
    }
}

fn stamp(millis: i64) -> String {
    let (seconds, millis) = (millis / 1000, millis % 1000);
    format!("00:00:{seconds:02},{millis:03}")
}

/// A SubRip file of cues in milliseconds.
fn subrip(cues: &[(i64, i64, &str)]) -> String {
    let mut srt = String::new();
    for (index, (start, end, text)) in cues.iter().enumerate() {
        let (start, end) = (stamp(*start), stamp(*end));
        srt.push_str(&format!("{}\n{start} --> {end}\n{text}\n\n", index + 1));
    }
    srt
}

/// `video` with `cues` as its one subtitle track, cut or not.
fn with_cues(video: &str, from: &str, to: &str, cues: &str, cut: CopyOptions) -> (Vec<u8>, Said) {
    let copy = CopyOptions {
        no_subtitles: true,
        subtitles: vec![SubtitleFile {
            file: "a.srt".to_string(),
            bytes: cues.as_bytes().to_vec(),
            ..SubtitleFile::default()
        }],
        ..cut
    };
    convert(&fixture(video), from, to, copy).expect("put in")
}

/// Of the first text track: the edit list, as (milliseconds, media time),
/// and each sample's milliseconds. The other tracks: every sample's bytes.
type Laid = (Vec<(u64, Option<i64>)>, Vec<u32>, Vec<Vec<u8>>);

fn laid_out(bytes: &[u8]) -> Laid {
    let movie = sublime::io::isobmff::demux::read(&mut &bytes[..]).expect("reads");
    let is_text = |kind: TrackKind| kind == TrackKind::Subtitle;
    let table = movie.tracks.iter().find(|table| is_text(table.track.kind));
    let table = table.expect("a text track");
    let scale = u64::from(movie.timescale);
    let edits = table.track.edits.iter();
    let ticks = table.track.timescale / 1000;
    let others = movie
        .tracks
        .iter()
        .filter(|table| !is_text(table.track.kind));
    let sample = |offset: u64, size: u32| bytes[offset as usize..][..size as usize].to_vec();
    (
        edits
            .map(|edit| (edit.duration * 1000 / scale, edit.media_time))
            .collect(),
        table
            .samples
            .iter()
            .map(|each| each.duration / ticks)
            .collect(),
        others
            .flat_map(|table| &table.samples)
            .map(|each| sample(each.offset, each.size))
            .collect(),
    )
}

/// An edit list that enters a text sample partway has players drop its cue
/// and show the rest early: a cut makes the first sample shorter instead.
#[test]
fn no_cut_enters_a_text_sample_partway() {
    let equal = [
        (0, 1000, "a"),
        (1000, 2000, "b"),
        (2000, 3000, "c"),
        (3000, 4000, "d"),
    ];
    let gaps = [(400, 1200, "a"), (1700, 2600, "b"), (3000, 3900, "c")];
    // The cues, the cut, and the edits and samples it leaves.
    type Case<'c> = (
        &'c [(i64, i64, &'c str)],
        (u64, Option<u64>),
        &'c [(u64, Option<i64>)],
        &'c [u32],
    );
    let cases: [Case; 8] = [
        // Inside a cue among equal ones, which share an entry of `stts`.
        (&equal, (1300, None), &[(2700, Some(0))], &[700, 1000, 1000]),
        (
            &equal,
            (1000, None),
            &[(3000, Some(0))],
            &[1000, 1000, 1000],
        ),
        (&equal, (1300, Some(2500)), &[(1200, Some(0))], &[700, 500]),
        (&equal, (1300, Some(1600)), &[(300, Some(0))], &[300]),
        // In the gap ahead of the first cue, in one between two, on a cue's
        // end.
        (
            &gaps,
            (100, None),
            &[(300, None), (3500, Some(0))],
            &[800, 500, 900, 400, 900],
        ),
        (
            &gaps,
            (1500, None),
            &[(2400, Some(0))],
            &[200, 900, 400, 900],
        ),
        (
            &gaps,
            (1200, None),
            &[(2700, Some(0))],
            &[500, 900, 400, 900],
        ),
        (
            &gaps,
            (0, Some(2800)),
            &[(400, None), (2400, Some(0))],
            &[800, 500, 900, 200],
        ),
    ];
    let video = "subtitle/mp4box-tx3g.mp4";
    let layouts = [Layout::FastStart, Layout::End, Layout::Fragmented];
    for (cues, (start, end), edits, samples) in cases {
        let cut = |layout| CopyOptions {
            start: (start > 0).then_some(start * 1000),
            end: end.map(|end| end * 1000),
            layout,
            ..CopyOptions::default()
        };
        let until = end.map_or(i64::MAX, |end| end as i64);
        let start = start as i64;
        let left: Vec<(i64, i64, &str)> = cues
            .iter()
            .filter(|(from, to, _)| *to > start && *from < until)
            .map(|(from, to, text)| ((*from).max(start) - start, (*to).min(until) - start, *text))
            .collect();
        let wanted = subrip(&left);
        let srt = subrip(cues);
        for to in ["mp4", "mov"] {
            for layout in layouts {
                let what = format!("{to} {layout:?} from {start} to {end:?} of {cues:?}");
                let (made, _) = with_cues(video, "mp4", to, &srt, cut(Some(layout)));
                let (found, lengths, others) = laid_out(&made);
                assert_eq!((&found[..], &lengths[..]), (edits, samples), "{what}");
                assert_eq!(text(plain(&made, to, "srt").0), wanted, "{what}");
                // The sound is what it is without the subtitles.
                let alone = CopyOptions {
                    no_subtitles: true,
                    ..cut(Some(layout))
                };
                let (alone, _) = convert(&fixture(video), "mp4", to, alone).expect("cut");
                let movie = sublime::io::isobmff::demux::read(&mut &alone[..]).expect("reads");
                let same = movie.tracks[0]
                    .samples
                    .iter()
                    .zip(&others)
                    .all(|(each, other)| {
                        alone[each.offset as usize..][..each.size as usize] == other[..]
                    });
                assert!(
                    same && movie.tracks[0].samples.len() == others.len(),
                    "{what}"
                );
            }
        }
        // A file cut after it is made, whole or in pieces, is the same.
        for layout in layouts {
            let whole = CopyOptions {
                layout: Some(layout),
                ..CopyOptions::default()
            };
            let (made, _) = with_cues(video, "mp4", "mp4", &srt, whole);
            let (made, _) = convert(&made, "mp4", "mp4", cut(None)).expect("cut");
            let (found, lengths, _) = laid_out(&made);
            assert_eq!(
                (&found[..], &lengths[..]),
                (edits, samples),
                "{layout:?} then cut"
            );
        }
        // Into Matroska, and from there into MP4, by way of its cut.
        let (made, _) = with_cues(video, "mp4", "mkv", &srt, cut(None));
        assert_eq!(text(plain(&made, "mkv", "srt").0), wanted, "into mkv");
    }
}

/// WebVTT's samples are cut alike, and a cue in several stays one.
#[test]
fn a_cut_shortens_webvtt_samples_too() {
    let bytes = fixture("subtitle/mp4box-wvtt.mp4");
    let cut = CopyOptions {
        start: Some(800_000),
        end: Some(3_500_000),
        ..CopyOptions::default()
    };
    let (made, _) = convert(&bytes, "mp4", "mp4", cut).expect("cut");
    let (edits, samples, _) = laid_out(&made);
    assert_eq!(edits, [(2700, Some(0))]);
    assert_eq!(samples, [450, 750, 1000, 500]);
    let vtt = text(plain(&made, "mp4", "vtt").0);
    assert!(
        vtt.contains("intro\n00:00:00.000 --> 00:00:00.450 line:0 align:start\n"),
        "{vtt}"
    );
}

/// An entry of a Matroska file's Cues.
#[derive(Debug)]
struct Point {
    track: u64,
    /// Milliseconds.
    time: u64,
    relative: Option<u64>,
    /// Milliseconds.
    duration: Option<u64>,
    /// What the block at `relative` holds.
    block: Vec<u8>,
}

fn cue_points(bytes: &[u8]) -> Vec<Point> {
    use sublime::io::ebml::{self, Elements};
    use sublime::io::matroska::ids;
    let at = |needle: &[u8]| {
        bytes
            .windows(needle.len())
            .position(|found| found == needle)
    };
    let body = |place: usize| {
        let (_, id) = ebml::read_id(&bytes[place..]).expect("an id");
        let (_, size) = ebml::read_size(&bytes[place + id..]).expect("a size");
        place + id + size
    };
    let segment = body(at(&ids::SEGMENT.to_be_bytes()).expect("a segment"));
    let mut points = Vec::new();
    for (id, element) in Elements::new(&bytes[segment..]) {
        if id != ids::CUES {
            continue;
        }
        for (_, point) in Elements::new(element) {
            let field = |of: &[u8], wanted: u32| {
                let mut fields = Elements::new(of);
                let found = fields.find(|(id, _)| *id == wanted);
                found.map(|(_, value)| value.to_vec())
            };
            let positions = field(point, ids::CUE_TRACK_POSITIONS).expect("positions");
            let number = |id| field(&positions, id).map(|value| ebml::uint(&value));
            let relative = number(ids::CUE_RELATIVE_POSITION);
            let cluster = number(ids::CUE_CLUSTER_POSITION).expect("a cluster") as usize;
            let block = relative.map_or(Vec::new(), |relative| {
                let place = body(segment + cluster) + relative as usize;
                let (id, group) = Elements::new(&bytes[place..]).next().expect("a block");
                assert_eq!(id, ids::BLOCK_GROUP);
                field(group, ids::BLOCK).expect("a block")[4..].to_vec()
            });
            points.push(Point {
                track: number(ids::CUE_TRACK).expect("a track"),
                time: ebml::uint(&field(point, ids::CUE_TIME).expect("a time")),
                relative,
                duration: number(ids::CUE_DURATION),
                block,
            });
        }
    }
    points
}

/// A player that seeks into a cue finds it by the Cues, as ffmpeg writes
/// them: the key frames' entries stay what they are.
#[test]
fn the_cues_of_matroska_name_every_subtitle() {
    // The second is shown over many clusters' time; two start at once.
    let cues = [
        (100, 400, "a"),
        (200, 900, "b"),
        (600, 950, "c"),
        (600, 800, "d"),
    ];
    let srt = subrip(&cues);
    for (video, from, to) in [
        ("mp4/h264-aac.mp4", "mp4", "mkv"),
        ("containers/vp8-opus.webm", "webm", "webm"),
        ("subtitle/ffmpeg-webvtt.webm", "webm", "webm"),
    ] {
        let what = format!("{video} to {to}");
        let (made, _) = with_cues(video, from, to, &srt, CopyOptions::default());
        let points = cue_points(&made);
        assert!(
            points.is_sorted_by_key(|point| point.time),
            "{what}: {points:?}"
        );
        let texts: Vec<_> = points
            .iter()
            .filter(|point| point.relative.is_some())
            .collect();
        assert_eq!(texts.len(), cues.len(), "{what}: {points:?}");
        for (found, (start, end, said)) in texts.iter().zip(cues) {
            assert_eq!(found.time, start as u64, "{what}");
            assert_eq!(found.duration, Some((end - start) as u64), "{what}");
            assert!(
                text(found.block.clone()).ends_with(said),
                "{what}: {found:?}"
            );
        }
        let without = CopyOptions {
            no_subtitles: true,
            ..CopyOptions::default()
        };
        let (alone, _) = convert(&fixture(video), from, to, without).expect("copied");
        let times = |points: &[Point]| -> Vec<(u64, u64)> {
            let keys = points.iter().filter(|point| point.relative.is_none());
            keys.map(|point| (point.track, point.time)).collect()
        };
        assert_eq!(times(&points), times(&cue_points(&alone)), "{what}");
        assert!(!times(&points).is_empty(), "{what}");
    }
}

#[test]
fn cues_shown_at_once_are_joined_in_mp4_and_said_to_be() {
    let srt = b"1\n00:00:00,000 --> 00:00:02,000\na\n\n2\n00:00:01,000 --> 00:00:03,000\nb\n";
    let copy = CopyOptions {
        subtitles: vec![SubtitleFile {
            file: "a.srt".to_string(),
            bytes: srt.to_vec(),
            ..SubtitleFile::default()
        }],
        ..CopyOptions::default()
    };
    let (made, said) = convert(&fixture("mp4/h264-aac.mp4"), "mp4", "mp4", copy).expect("put in");
    assert!(
        said.losses.iter().any(|loss| loss.contains("was joined")),
        "{:?}",
        said.losses
    );
    let srt = text(plain(&made, "mp4", "srt").0);
    assert_eq!(
        srt,
        "1\n00:00:00,000 --> 00:00:01,000\na\n\n2\n00:00:01,000 --> 00:00:02,000\na\nb\n\n3\n00:00:02,000 --> 00:00:03,000\nb\n\n"
    );
}

#[test]
fn what_cannot_be_taken_out_is_said() {
    for (name, from) in [
        ("mp4/h264-aac.mp4", "mp4"),
        ("containers/vp8-opus.webm", "webm"),
    ] {
        let refused = convert(&fixture(name), from, "srt", CopyOptions::default());
        let message = refused.err().expect("no subtitles").to_string();
        assert!(message.contains("no subtitle track"), "{name}: {message}");
    }
    let third = CopyOptions {
        subtitle_track: Some(3),
        ..CopyOptions::default()
    };
    let refused = convert(&fixture("subtitle/mkvmerge-srt.mkv"), "mkv", "srt", third);
    let message = refused.err().expect("no third track").to_string();
    assert!(message.contains("track 3: the file has 1"), "{message}");
}

#[test]
fn a_subtitles_option_says_what_its_track_is() {
    let parsed = |text: &str| parse_subtitles(text).expect("parses");
    let file = parsed("dir.x/film.pt-BR.srt,name=Português,default");
    assert_eq!(file.file, "dir.x/film.pt-BR.srt");
    assert_eq!(file.language.as_deref(), Some("pt-BR"));
    assert_eq!(file.name, "Português");
    assert!(file.default && !file.forced);
    let file = parsed("film.en.forced.srt");
    assert_eq!((file.language.as_deref(), file.forced), (Some("en"), true));
    // A comma of the path's own, a name that is no language.
    let file = parsed("a, b.final.srt");
    assert_eq!(
        (file.file.as_str(), file.language),
        ("a, b.final.srt", None)
    );
    assert_eq!(parsed("en.srt").language, None);
    assert!(parse_subtitles("a.srt,language=not a language").is_none());
    assert!(parse_subtitles("").is_none());
}

/// A generator of the same bytes every run.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Damaged and cut files give an error or what of them is whole.
#[test]
fn damaged_subtitles_are_not_trusted() {
    let files = [
        ("subtitle/cues.srt", "srt"),
        ("subtitle/cues.vtt", "vtt"),
        ("subtitle/cues.ass", "ass"),
    ];
    let mut noise = Noise(0x2545_F491_4F6C_DD1D);
    let targets = |from: &str| -> &[&str] {
        match from {
            "srt" => &["vtt"],
            "vtt" => &["srt"],
            "ass" => &["srt", "vtt"],
            _ => &["srt", "vtt", "mp4", "webm", "mkv", "mov"],
        }
    };
    let videos = FIXTURES.iter().map(|(name, from, _)| (*name, *from));
    for (name, from) in files.into_iter().chain(videos) {
        let whole = fixture(name);
        for round in 0..60 {
            let mut bytes = whole.clone();
            if round % 3 == 0 {
                bytes.truncate(noise.next() as usize % whole.len());
            }
            for _ in 0..1 + round % 7 {
                if bytes.is_empty() {
                    break;
                }
                let at = noise.next() as usize % bytes.len();
                bytes[at] = noise.next() as u8;
            }
            for to in targets(from) {
                let copy = CopyOptions {
                    drop_unsupported: true,
                    ..CopyOptions::default()
                };
                let _ = convert(&bytes, from, to, copy);
            }
        }
    }
}

/// A hundred thousand cues go through every path in the time and memory of
/// their text.
#[test]
fn a_great_many_cues_are_no_trouble() {
    let mut srt = String::new();
    let count = 100_000u64;
    for number in 0..count {
        let start = number * 40;
        let stamp = |millis: u64| {
            let (seconds, millis) = (millis / 1000, millis % 1000);
            let (minutes, seconds) = (seconds / 60, seconds % 60);
            format!(
                "{:02}:{:02}:{seconds:02},{millis:03}",
                minutes / 60,
                minutes % 60
            )
        };
        // Every tenth is on the screen for ten minutes.
        let length = if number % 10 == 0 { 600_000 } else { 40 };
        srt.push_str(&format!(
            "{}\n{} --> {}\ncue {number}\n\n",
            number + 1,
            stamp(start),
            stamp(start + length)
        ));
    }
    let (vtt, _) = plain(srt.as_bytes(), "srt", "vtt");
    assert_eq!(plain(&vtt, "vtt", "srt").0, srt.as_bytes());
    let copy = CopyOptions {
        subtitles: vec![SubtitleFile {
            file: "many.srt".to_string(),
            bytes: srt.clone().into_bytes(),
            ..SubtitleFile::default()
        }],
        no_audio: true,
        ..CopyOptions::default()
    };
    let video = fixture("mp4/h264-aac.mp4");
    let (made, _) = convert(&video, "mp4", "mp4", copy.clone()).expect("into MP4");
    assert!(made.len() < 160 << 20, "{} bytes", made.len());
    let (made, _) = convert(&video, "mp4", "mkv", copy).expect("into Matroska");
    assert_eq!(plain(&made, "mkv", "srt").0, srt.as_bytes());
}
