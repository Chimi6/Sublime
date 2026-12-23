//! Pictures attached to a Matroska file, and its tags, into every format
//! of sound: carried where the format holds them and reported where it
//! does not. The files are ffmpeg's (`scripts/gen-matroska-covers.sh`):
//! `back.jpg`, `cover.png` and a font attached, a title on the file and
//! an artist on the track.
#![cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]

use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

use sublime::audio::{Metadata, Picture, TagKey};
use sublime::converter::{ConvertOptions, Input};
use sublime::event::{CollectingSink, Context, Event, amend_bytes};

const FONT: &str = "attached files were left out: font.ttf";

fn fixture(codec: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/matroska")
        .join(format!("covers-{codec}.mka"));
    fs::read(path).expect("fixture")
}

/// Converts by the plan the command line takes: the file and its losses.
fn convert(bytes: &[u8], from: &str, to: &str, options: &ConvertOptions) -> (Vec<u8>, Vec<String>) {
    let formats = sublime::registry::all_formats();
    let format = |id: &str| sublime::format::find_by_id(id, &formats).expect("a format");
    let plan = sublime::registry::plan_with(
        format(from),
        format(to),
        &Default::default(),
        options.copy.is_set(),
        &options.copy,
        false,
    )
    .expect("a plan");
    let [hop] = plan.hops.as_slice() else {
        panic!("{from} -> {to} is one pair");
    };
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, options);
    let mut output = Vec::new();
    let mut cursor = Cursor::new(bytes.to_vec());
    hop.converter
        .convert(Input::Rewindable(&mut cursor), &mut output, &mut context)
        .unwrap_or_else(|error| panic!("{from} -> {to}: {error}"));
    let amendments = std::mem::take(&mut context.amendments);
    amend_bytes(&mut output, &amendments);
    let losses = sink.events().iter().filter_map(|event| match event {
        Event::LossDetected { description, .. } => Some(description.clone()),
        _ => None,
    });
    (output, losses.collect())
}

/// What a file of `format` carries, through the ID3 tag of an MP3 made
/// of it, which every format here can become.
fn carried(bytes: &[u8], format: &str) -> Metadata {
    let mp3 = match format {
        "mp3" => bytes.to_vec(),
        _ => convert(bytes, format, "mp3", &ConvertOptions::default()).0,
    };
    sublime::io::id3::read_id3(&mp3, &mut Default::default())
}

fn check(metadata: &Metadata, name: &str) {
    assert_eq!(metadata.first(&TagKey::Title), Some("A title"), "{name}");
    assert_eq!(metadata.first(&TagKey::Artist), Some("Someone"), "{name}");
    let [back, cover] = metadata.pictures.as_slice() else {
        panic!("{name}: {} pictures", metadata.pictures.len());
    };
    assert_eq!(back.mime, "image/jpeg", "{name}");
    assert_eq!(cover.mime, "image/png", "{name}");
    assert_eq!(cover.kind, Picture::FRONT_COVER, "{name}");
}

#[test]
fn pictures_and_tags_go_into_every_sound_format_that_holds_them() {
    for codec in ["flac", "aac", "mp3", "opus"] {
        let source = fixture(codec);
        let mut targets = vec!["mp3", "flac", "wav", "aiff", "m4a"];
        if codec == "opus" {
            targets.push("opus");
        }
        for to in targets {
            let name = format!("{codec} -> {to}");
            let (made, losses) = convert(&source, "mkv", to, &ConvertOptions::default());
            let mut expected = vec![FONT.to_string()];
            // The copy into MP4's family has no place for a track's tags.
            let copied = to == "m4a" && losses.iter().any(|loss| loss.contains("ARTIST"));
            if copied {
                expected.push("tags of single tracks are left out: ENCODER, ARTIST".to_string());
                let title = carried(&made, to);
                assert_eq!(title.pictures.len(), 2, "{name}");
            } else {
                check(&carried(&made, to), &name);
            }
            let said: Vec<&String> = losses
                .iter()
                .filter(|loss| loss.contains("left out") || loss.contains("dropped"))
                .collect();
            for loss in &said {
                assert!(expected.contains(loss), "{name}: {losses:?}");
            }
            assert_eq!(said.len(), expected.len(), "{name}: {losses:?}");
        }
    }
}

#[test]
fn a_format_without_a_place_for_a_cover_says_so() {
    let source = fixture("aac");
    let plain = ConvertOptions::default();
    let (_, losses) = convert(&source, "mkv", "mov", &plain);
    let cover = "cover art has no place in a QuickTime file and was left out";
    assert!(losses.iter().any(|loss| loss == cover), "{losses:?}");
    assert!(losses.iter().any(|loss| loss == FONT), "{losses:?}");
    let (_, losses) = convert(&source, "mkv", "aac", &plain);
    assert!(
        losses.iter().any(|loss| loss.contains("pictures")),
        "{losses:?}"
    );
    let (_, losses) = convert(&fixture("opus"), "mkv", "webm", &plain);
    assert!(
        losses
            .iter()
            .any(|loss| loss.contains("WebM does not hold")),
        "{losses:?}"
    );
}

/// Asked to go, they go.
#[test]
fn stripped_files_carry_no_picture() {
    let mut options = ConvertOptions::default();
    options.copy.strip_metadata = true;
    for (codec, to) in [
        ("flac", "flac"),
        ("opus", "opus"),
        ("aac", "m4a"),
        ("mp3", "mp3"),
    ] {
        let (made, _) = convert(&fixture(codec), "mkv", to, &options);
        let found = carried(&made, to);
        assert!(found.pictures.is_empty(), "{codec} -> {to}");
        assert!(found.first(&TagKey::Title).is_none(), "{codec} -> {to}");
    }
}
