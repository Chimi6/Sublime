//! What a converter leaves out, it says: small inputs with something the
//! target cannot hold, and beside each one the same without it, of which
//! nothing is said.
#![cfg(not(feature = "trimmed"))]

use std::io::Cursor;

use sublime::converter::{ConvertOptions, Input, MemoryParts};
use sublime::event::{CollectingSink, Context, Event};
use sublime::image::{ColorType, Image};

/// One pair's output and all it said, with whether each is a loss.
fn convert(from: &str, to: &str, input: &[u8]) -> (Vec<u8>, Vec<(bool, String)>) {
    let formats = sublime::registry::all_formats();
    let format = |id: &str| sublime::format::find_by_id(id, &formats).expect("a format");
    let entry = sublime::registry::all_converters()
        .iter()
        .find(|entry| entry.from.id == format(from).id && entry.to.id == format(to).id)
        .unwrap_or_else(|| panic!("{from} -> {to} is one pair"));
    let options = ConvertOptions::default();
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, &options);
    let mut cursor = Cursor::new(input.to_vec());
    let mut parts = MemoryParts::default();
    entry
        .converter
        .convert_parts(Input::Rewindable(&mut cursor), &mut parts, &mut context)
        .unwrap_or_else(|error| panic!("{from} -> {to}: {error}"));
    let said = sink.events().iter().filter_map(|event| match event {
        Event::LossDetected { description, .. } => Some((true, description.clone())),
        Event::Warning { message } => Some((false, message.clone())),
        _ => None,
    });
    let output = parts.parts.into_iter().flat_map(|(_, bytes)| bytes);
    (output.collect(), said.collect())
}

/// The losses of a pair.
fn losses(from: &str, to: &str, input: &[u8]) -> Vec<String> {
    let said = convert(from, to, input).1.into_iter();
    said.filter(|(is_loss, _)| *is_loss)
        .map(|(_, line)| line)
        .collect()
}

#[test]
fn text_outside_a_documents_tables() {
    let table = "# Sales\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let with_text = format!("Before.\n\n{table}");
    for to in ["csv", "tsv", "xlsx", "ods", "numbers", "json"] {
        assert_eq!(losses("markdown", to, table.as_bytes()), [""; 0], "{to}");
        assert_eq!(
            losses("markdown", to, with_text.as_bytes()),
            ["the document's text outside its tables is dropped"],
            "{to}"
        );
    }
}

#[test]
fn transparent_pixels_laid_on_white() {
    let png = |alpha: u8| {
        let mut image = Image::new(2, 1, ColorType::Rgba);
        image.pixels = vec![10, 20, 30, 255, 10, 20, 30, alpha];
        let mut bytes = Vec::new();
        sublime::io::png::write_png(&image, &mut bytes).expect("writes");
        bytes
    };
    let said = "transparent pixels are laid on white: the format has no transparency";
    for to in ["jpeg", "ppm", "pgm", "pbm"] {
        assert_eq!(losses("png", to, &png(255)), [""; 0], "{to}");
        assert_eq!(losses("png", to, &png(254)), [said], "{to}");
    }
    for to in ["webp", "bmp", "pam", "tiff"] {
        assert_eq!(losses("png", to, &png(254)), [""; 0], "{to}");
    }
}

/// An alpha channel alone is no loss: only a pixel that is not opaque is,
/// wherever in the picture it comes.
#[test]
fn an_alpha_channel_is_no_loss_without_a_transparent_pixel() {
    let (width, height) = (300u32, 200u32);
    let picture = |color: ColorType, transparent: Option<usize>| {
        let mut image = Image::new(width, height, color);
        let channels = image.pixels.len() / (width * height) as usize;
        image.pixels.fill(255);
        if let Some(pixel) = transparent {
            image.pixels[pixel * channels + channels - 1] = 254;
        }
        image
    };
    let last = (width * height) as usize - 1;
    for color in [ColorType::Rgba, ColorType::GrayAlpha] {
        for transparent in [None, Some(0), Some(last)] {
            let image = picture(color, transparent);
            let expected = usize::from(transparent.is_some());
            let mut png = Vec::new();
            sublime::io::png::write_png(&image, &mut png).expect("writes");
            for to in ["jpeg", "ppm"] {
                let said = losses("png", to, &png);
                assert_eq!(said.len(), expected, "{color:?} {transparent:?} {to}");
            }
        }
    }
}

#[test]
fn integers_too_long_for_64_bits() {
    let said = "integers past 64 bits became floats, rounded to about 17 digits";
    for to in ["yaml", "toml", "msgpack", "cbor"] {
        let long = br#"{"a":123456789012345678901234567890,"b":0.5,"c":1e30}"#;
        assert_eq!(losses("json", to, long), [said], "{to}");
        let held = br#"{"a":18446744073709551616,"b":0.5,"c":1e30}"#;
        assert_eq!(losses("json", to, held), [""; 0], "{to}");
    }
    assert_eq!(losses("yaml", "json", b"a: 12345678901234567891\n"), [said]);
    assert_eq!(losses("yaml", "json", b"a: .5\nb: 1.25\n"), [""; 0]);
}

#[test]
fn a_chosen_resolution_is_kept_or_said() {
    let png = std::fs::read("tests/fixtures/dpi/r300.png").expect("fixture");
    let per_metre = 11811u32;
    for to in ["jpeg", "bmp", "tiff"] {
        let (output, said) = convert("png", to, &png);
        let mut said = said.iter();
        assert!(!said.any(|(_, line)| line.contains("resolution")), "{to}");
        let (back, _) = convert(to, "png", &output);
        let at = back
            .windows(4)
            .position(|name| name == b"pHYs")
            .unwrap_or_else(|| panic!("{to} keeps the resolution"));
        assert_eq!(back[at + 4..at + 8], per_metre.to_be_bytes(), "{to}");
    }
    let dropped = "the resolution (300 pixels per inch) is dropped (metadata is not carried)";
    for to in ["webp", "qoi", "ppm"] {
        let (_, said) = convert("png", to, &png);
        assert!(
            said.iter()
                .any(|(is_loss, line)| !is_loss && line == dropped),
            "{to}: {said:?}"
        );
    }
}
