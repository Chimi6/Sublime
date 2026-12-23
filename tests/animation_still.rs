//! Animations read as still images, in every build with the images family,
//! the one without the animation family too: the first frame, and the
//! others reported as a loss, never passed over.
#![cfg(any(feature = "images", not(feature = "trimmed")))]

use sublime::converter::{ConvertOptions, Converter, Input};
use sublime::converters::image::pair;
use sublime::event::{CollectingSink, Context, Event};

/// Converts a fixture of `tests/fixtures/animation`; the output and what was
/// reported lost.
fn convert(name: &str, from: &str, to: &str) -> (Vec<u8>, Vec<String>) {
    let path = format!(
        "{}/tests/fixtures/animation/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let bytes = std::fs::read(path).unwrap();
    let options = ConvertOptions::default();
    let mut events = CollectingSink::new();
    let mut context = Context::new(&mut events, &options);
    let mut output = Vec::new();
    pair(from, to)
        .convert(Input::Stream(&mut &bytes[..]), &mut output, &mut context)
        .unwrap();
    let losses = events
        .into_events()
        .into_iter()
        .filter_map(|event| match event {
            Event::LossDetected { description, .. } => Some(description),
            _ => None,
        });
    (output, losses.collect())
}

#[test]
fn the_first_frame_is_read_and_the_others_are_a_loss() {
    for (name, from) in [
        ("keep.gif", "gif"),
        ("dispose0-blend1.apng", "png"),
        ("clears0-blends1.webp", "webp"),
    ] {
        for to in ["bmp", "png", "ppm"] {
            if from == to {
                continue;
            }
            let (_, losses) = convert(name, from, to);
            let dropped = "the first frame is kept and 5 more are dropped";
            assert!(
                losses.iter().any(|loss| loss.contains(dropped)),
                "{name} -> {to}: {losses:?}"
            );
        }
    }
    // One frame loses none.
    assert!(convert("notes.gif", "gif", "png").1.is_empty());
}

/// Without the animation family a GIF is read and not written, and an APNG is
/// refused by name with the family that has it.
#[cfg(all(feature = "trimmed", not(feature = "animation")))]
#[test]
fn a_build_without_animation_says_what_brings_it() {
    use sublime::format::{find_by_id, formats};
    use sublime::planner::PlanOptions;
    let known = sublime::registry::all_formats();
    let refused = find_by_id("apng", &known).unwrap_err().to_string();
    assert!(refused.contains("animation family"), "{refused}");
    let plan = |from, to| sublime::registry::plan(from, to, &PlanOptions::default(), false);
    assert!(plan(&formats::GIF, &formats::PNG).is_ok());
    let refused = plan(&formats::PNG, &formats::GIF).unwrap_err().to_string();
    assert!(refused.contains("animation family"), "{refused}");
}
