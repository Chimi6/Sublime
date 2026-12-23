//! What a converter leaves out, it says: small inputs with something the
//! target cannot hold, and beside each one the same without it, of which
//! nothing is said.
#![cfg(not(feature = "trimmed"))]

use std::io::Cursor;

use sublime::converter::{ConvertOptions, Input, MemoryParts};
use sublime::event::{CollectingSink, Context, Event};
use sublime::image::{ColorType, Image};

/// The losses of every step from one format to another.
fn losses(from: &str, to: &str, input: &[u8]) -> Vec<String> {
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
        Event::LossDetected { description, .. } => Some(description.clone()),
        _ => None,
    });
    said.collect()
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
