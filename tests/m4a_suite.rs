//! M4A's sound decoded: AAC and ALAC tracks against what ffmpeg's
//! decoders make of them (`tests/fixtures/aac/*.m4a`,
//! `tests/fixtures/alac`, from `scripts/gen-aac-fixtures.sh`). ALAC is
//! lossless, so its samples must be ffmpeg's exactly.
#![cfg(any(all(feature = "audio", feature = "media"), not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::audio::{Collect, SampleFormat, TagKey};
use sublime::converters::m4a::read_m4a;

fn fixture(path: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(path);
    fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn read(bytes: &[u8]) -> Collect {
    let mut collect = Collect::default();
    let mut source: &[u8] = bytes;
    read_m4a(&mut source, None, &mut collect).expect("an M4A file");
    assert!(collect.finished);
    collect
}

#[test]
fn alac_decodes_bit_for_bit() {
    let streams = [
        ("16-44-mono", 1, 16, 44100),
        ("16-44-stereo", 2, 16, 44100),
        ("24-48-stereo", 2, 24, 48000),
        ("24-48-surround", 6, 24, 48000),
        ("16-96-8ch", 8, 16, 96000),
    ];
    for (name, channels, bits, rate) in streams {
        let collect = read(&fixture(&format!("alac/{name}.m4a")));
        let spec = collect.spec.expect("a stream");
        assert_eq!(spec.channels, channels, "{name}");
        assert_eq!(spec.format, SampleFormat::Int(bits), "{name}");
        assert_eq!(spec.sample_rate, rate, "{name}");
        // ffmpeg gives 16-bit samples as they are and wider ones at the
        // top of 32 bits.
        let raw = fixture(&format!("alac/{name}.pcm"));
        let theirs: Vec<i32> = if bits == 16 {
            raw.chunks_exact(2)
                .map(|pair| i32::from(i16::from_le_bytes([pair[0], pair[1]])))
                .collect()
        } else {
            raw.chunks_exact(4)
                .map(|word| i32::from_le_bytes([word[0], word[1], word[2], word[3]]) >> (32 - bits))
                .collect()
        };
        assert_eq!(collect.ints.len(), theirs.len(), "{name}: the length");
        assert!(collect.ints == theirs, "{name}: the samples differ");
    }
}

#[test]
fn aac_in_m4a_plays_what_the_edit_list_says() {
    let collect = read(&fixture("aac/lc-96-44.m4a"));
    let spec = collect.spec.expect("a stream");
    assert_eq!(spec.sample_rate, 44100);
    assert_eq!(spec.channels, 2);
    // Half a second: the priming before it and the padding after it
    // are cut.
    assert_eq!(collect.ints.len(), 44100);
    assert_eq!(spec.frames, Some(22050));
    // ffmpeg cuts the priming too, but not the padding at the end.
    let raw = fixture("aac/lc-96-44.m4a.pcm");
    let theirs: Vec<i32> = raw
        .chunks_exact(2)
        .map(|pair| i32::from(i16::from_le_bytes([pair[0], pair[1]])))
        .collect();
    let worst = collect
        .ints
        .iter()
        .zip(&theirs)
        .map(|(one, other)| (one - other).abs())
        .max()
        .unwrap_or(0);
    assert!(worst <= 1, "{worst} steps apart");
    let title = collect
        .metadata
        .tags
        .iter()
        .find(|tag| tag.key == TagKey::Title);
    assert_eq!(title.map(|tag| tag.value.as_str()), Some("A Title"));
}

#[test]
fn he_aac_v2_in_m4a_is_its_core() {
    let mut collect = Collect::default();
    let bytes = fixture("aac/he2-32-44.m4a");
    let mut source: &[u8] = &bytes;
    let notes = read_m4a(&mut source, None, &mut collect).expect("an M4A file");
    let spec = collect.spec.expect("a stream");
    // Parametric stereo's core is one channel at half the rate.
    assert_eq!(spec.channels, 1);
    assert_eq!(spec.sample_rate, 22050);
    assert_eq!(collect.ints.len(), 13230);
    assert!(notes.losses.iter().any(|loss| loss.contains("HE-AAC")));
}

#[test]
fn damaged_files_never_panic() {
    for name in ["alac/24-48-stereo.m4a", "aac/lc-96-44.m4a"] {
        let bytes = fixture(name);
        let mut state = 0x1234_5678u32;
        for _ in 0..200 {
            let mut damaged = bytes.clone();
            for _ in 0..8 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let place = state as usize % damaged.len();
                damaged[place] ^= (state >> 24) as u8 | 1;
            }
            let mut collect = Collect::default();
            let mut source: &[u8] = &damaged;
            let _ = read_m4a(&mut source, None, &mut collect);
        }
    }
}
