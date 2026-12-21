//! `--codec` into M4A: what the sound is written as, the same whichever
//! build runs the call, or refused in words where the build cannot do
//! it. `aac` encodes (an ADTS stream's AAC is copied), `flac` writes
//! FLAC (a FLAC file's frames copied, other sound encoded as FLAC first),
//! `copy` never encodes, and `auto` is the build's own choice: AAC
//! encoded with the audio family, a FLAC file's frames copied with the
//! media family alone and by a copy that never encodes (`remux`).
#![cfg(any(feature = "media", not(feature = "trimmed")))]

use std::io::Cursor;

use sublime::converter::{ConvertOptions, FidelityKind, Input};
use sublime::event::{CollectingSink, Context, amend_bytes};
use sublime::format::Format;
use sublime::media::options::{AudioCodec, CopyOptions};
use sublime::planner::{Plan, PlanError};

fn format(id: &str) -> &'static Format {
    sublime::format::find_by_id(id, &sublime::registry::all_formats()).expect(id)
}

fn fixture(path: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/tests/fixtures/{path}",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect(path)
}

fn with(codec: Option<AudioCodec>) -> CopyOptions {
    CopyOptions {
        codec,
        ..CopyOptions::default()
    }
}

fn planned(from: &str, codec: Option<AudioCodec>, copying: bool) -> Result<Plan, PlanError> {
    let copy = with(codec);
    sublime::registry::plan_with(
        format(from),
        format("m4a"),
        &Default::default(),
        copy.codec.is_some(),
        &copy,
        copying,
    )
}

/// Runs `plan` over `bytes` with `codec` asked for.
fn run(plan: &Plan, bytes: &[u8], codec: Option<AudioCodec>) -> Result<Vec<u8>, String> {
    let options = ConvertOptions {
        copy: with(codec),
        ..ConvertOptions::default()
    };
    let mut input = bytes.to_vec();
    for hop in &plan.hops {
        let mut sink = CollectingSink::new();
        let mut context = Context::new(&mut sink, &options);
        let mut output = Vec::new();
        hop.converter
            .convert(
                Input::Rewindable(&mut Cursor::new(input)),
                &mut output,
                &mut context,
            )
            .map_err(|error| error.to_string())?;
        let amendments = std::mem::take(&mut context.amendments);
        amend_bytes(&mut output, &amendments);
        input = output;
    }
    Ok(input)
}

/// The codec of an M4A file's sound, by its sample entry.
fn codec_of(m4a: &[u8]) -> &'static str {
    let has = |name: &[u8]| m4a.windows(4).any(|window| window == name);
    if has(b"fLaC") && has(b"dfLa") {
        "flac"
    } else if has(b"mp4a") {
        "aac"
    } else {
        "other"
    }
}

#[test]
fn a_flac_file_into_m4a_is_what_the_codec_says() {
    let bytes = fixture("flac/level8.flac");
    for codec in [Some(AudioCodec::Copy), Some(AudioCodec::Flac)] {
        for copying in [false, true] {
            let plan = planned("flac", codec, copying).expect("a plan");
            assert_eq!(plan.hops.len(), 1);
            assert_ne!(plan.hops[0].fidelity.kind(), FidelityKind::Lossy);
            let written = run(&plan, &bytes, codec).expect("copies");
            assert_eq!(codec_of(&written), "flac", "{codec:?}");
        }
    }
    // A copy that never encodes copies by its own choice too.
    let plan = planned("flac", None, true).expect("a plan");
    assert_ne!(plan.hops[0].fidelity.kind(), FidelityKind::Lossy);
}

#[cfg(any(feature = "audio", not(feature = "trimmed")))]
#[test]
fn with_the_audio_family_aac_is_encoded_and_flac_written_from_samples() {
    let flac = fixture("flac/level8.flac");
    // The build's own choice: AAC.
    for codec in [None, Some(AudioCodec::Auto), Some(AudioCodec::Aac)] {
        let plan = planned("flac", codec, false).expect("a plan");
        assert_eq!(plan.hops[0].fidelity.kind(), FidelityKind::Lossy);
        assert_eq!(codec_of(&run(&plan, &flac, codec).expect("encodes")), "aac");
    }
    // A copy is not asked to encode.
    let refused = planned("flac", Some(AudioCodec::Aac), true).expect_err("refused");
    assert!(refused.to_string().contains("never encodes"), "{refused}");
    // From samples: FLAC encoded, then its frames copied; lossless.
    let wav = run(
        &sublime::registry::plan(format("flac"), format("wav"), &Default::default(), false)
            .expect("a plan"),
        &flac,
        None,
    )
    .expect("a WAV");
    let plan = planned("wav", Some(AudioCodec::Flac), false).expect("a plan");
    let names: Vec<&str> = plan.hops.iter().map(|hop| hop.name).collect();
    assert_eq!(names, ["wav-to-flac", "flac-to-m4a"]);
    assert!(
        plan.hops
            .iter()
            .all(|hop| hop.fidelity.kind() != FidelityKind::Lossy)
    );
    let m4a = run(&plan, &wav, Some(AudioCodec::Flac)).expect("writes");
    assert_eq!(codec_of(&m4a), "flac");
    let back = run(
        &sublime::registry::plan(format("m4a"), format("wav"), &Default::default(), false)
            .expect("a plan"),
        &m4a,
        None,
    )
    .expect("reads back");
    assert_eq!(back, wav, "the samples come back as they went in");
    // Samples have no stream to copy.
    for from in ["wav", "aiff", "mp3"] {
        let refused = planned(from, Some(AudioCodec::Copy), false).expect_err("refused");
        assert!(matches!(refused, PlanError::Refused(_)), "{from}");
        assert!(refused.to_string().contains("codec copy"), "{refused}");
    }
    // An ADTS stream's AAC is copied either way.
    let adts = fixture("aac/lc-128-44-stereo.aac");
    for codec in [Some(AudioCodec::Copy), Some(AudioCodec::Aac)] {
        let plan = planned("aac", codec, false).expect("a plan");
        assert_eq!(plan.hops[0].name, "aac-to-m4a");
        assert_eq!(codec_of(&run(&plan, &adts, codec).expect("copies")), "aac");
    }
}

#[cfg(all(feature = "media", not(feature = "audio"), feature = "trimmed"))]
#[test]
fn without_the_audio_family_aac_is_refused_in_words() {
    let refused = planned("flac", Some(AudioCodec::Aac), false).expect_err("refused");
    assert!(refused.to_string().contains("no AAC encoder"), "{refused}");
    // Its own choice is the copy.
    let plan = planned("flac", None, false).expect("a plan");
    assert_ne!(plan.hops[0].fidelity.kind(), FidelityKind::Lossy);
}
