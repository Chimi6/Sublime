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
