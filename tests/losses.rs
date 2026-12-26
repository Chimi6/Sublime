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
        image.pixels = vec![0, 0, 0, 255, 0, 0, 0, alpha];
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

/// A picture's losses into a target, from its pixels.
fn picture_losses(
    to: &str,
    width: u32,
    height: u32,
    color: ColorType,
    pixel: &[u8],
) -> Vec<String> {
    let mut image = Image::new(width, height, color);
    image.pixels = pixel.repeat((width * height) as usize);
    let mut png = Vec::new();
    sublime::io::png::write_png(&image, &mut png).expect("writes");
    losses("png", to, &png)
}

#[test]
fn colors_a_gray_or_black_and_white_picture_has_no_place_for() {
    let to_gray = "colors became shades of gray: PGM has no others";
    let to_black = "colors and grays became black or white: PBM has no others";
    let cases: [(ColorType, &[u8], bool, bool); 8] = [
        (ColorType::Rgb, &[200, 10, 10], true, true),
        (ColorType::Rgb, &[90, 90, 90], false, true),
        (ColorType::Rgb, &[0, 0, 0], false, false),
        (ColorType::Rgba, &[200, 10, 10, 255], true, true),
        (ColorType::Rgba, &[255, 255, 255, 255], false, false),
        (ColorType::Gray, &[90], false, true),
        (ColorType::Gray, &[255], false, false),
        (ColorType::GrayAlpha, &[90, 255], false, true),
    ];
    for (color, pixel, in_gray, in_black) in cases {
        let expected = |is_lost: bool, line: &str| match is_lost {
            true => vec![line.to_string()],
            false => Vec::new(),
        };
        let gray = picture_losses("pgm", 3, 2, color, pixel);
        assert_eq!(gray, expected(in_gray, to_gray), "{color:?} {pixel:?}");
        let black = picture_losses("pbm", 3, 2, color, pixel);
        assert_eq!(black, expected(in_black, to_black), "{color:?} {pixel:?}");
        for to in ["ppm", "pam"] {
            assert_eq!(picture_losses(to, 3, 2, color, pixel), [""; 0], "{to}");
        }
    }
}

#[test]
fn a_picture_larger_than_an_icon() {
    let said = |width, height| picture_losses("ico", width, height, ColorType::Gray, &[7]);
    assert_eq!(said(256, 100), [""; 0]);
    assert_eq!(said(20, 20), [""; 0]);
    assert_eq!(
        said(512, 256),
        ["the picture is scaled down from 512x256 to 256x128, the icon's largest size"]
    );
}

#[test]
fn the_pictures_after_a_netpbm_files_first() {
    let picture = b"P5\n2 2\n255\nabcd".as_slice();
    let bits = b"P4\n9 1\nab".as_slice();
    let wide = b"P6 1 1 65535\nabcdef".as_slice();
    assert_eq!(losses("pgm", "pam", picture), [""; 0]);
    for (rest, count) in [
        (vec![b"\n".as_slice()], 0),
        (vec![b"trailing"], 0),
        (vec![b"Png"], 0),
        (vec![picture], 1),
        (vec![picture, b"\n", bits, wide, picture], 4),
        // Cut short, it was there all the same.
        (vec![bits, b"P5\n2 2\n255\nab"], 2),
    ] {
        let file = [picture, &rest.concat()].concat();
        let expected: Vec<String> = (count > 0)
            .then(|| format!("the first picture is kept and {count} more are dropped"))
            .into_iter()
            .collect();
        assert_eq!(losses("pgm", "pam", &file), expected, "{rest:?}");
    }
}

/// A TIFF of 1x1 gray pages, each with the tags given before its own; the
/// samples of a pixel are the first page's `samples`.
fn tiff(pages: &[&[(u16, u32)]], samples: u32) -> Vec<u8> {
    let mut file = b"II*\0\x10\0\0\0\x07\x07\x07\x07\0\0\0\0".to_vec();
    for (at, page) in pages.iter().enumerate() {
        let mut tags = page.to_vec();
        tags.extend([(256, 1), (257, 1), (258, 8), (259, 1), (262, 1), (273, 8)]);
        tags.extend([(277, samples), (278, 1), (279, samples)]);
        file.extend((tags.len() as u16).to_le_bytes());
        for (tag, value) in &tags {
            file.extend(tag.to_le_bytes());
            file.extend(4u16.to_le_bytes());
            file.extend(1u32.to_le_bytes());
            file.extend(value.to_le_bytes());
        }
        let next = if at + 1 < pages.len() {
            file.len() as u32 + 4
        } else {
            0
        };
        file.extend(next.to_le_bytes());
    }
    file
}

#[test]
fn the_pages_after_a_tiffs_first() {
    let said =
        |pages: &[&[(u16, u32)]], samples: u32| convert("tiff", "png", &tiff(pages, samples)).1;
    let line = |is_loss: bool, text: &str| (is_loss, text.to_string());
    assert_eq!(said(&[&[]], 1), []);
    assert_eq!(
        said(&[&[], &[], &[(254, 2)]], 1),
        [line(true, "the first page is kept and 2 more are dropped")]
    );
    // A thumbnail is the same page again; a mask is its transparency.
    assert_eq!(
        said(&[&[], &[(254, 1)], &[(255, 2)]], 1),
        [line(false, "2 smaller copies are dropped")]
    );
    assert_eq!(
        said(&[&[], &[(254, 4)]], 1),
        [line(true, "1 transparency masks are not applied")]
    );
    assert_eq!(
        said(&[&[]], 3),
        [line(true, "2 channels beyond the colors are dropped")]
    );
}

#[test]
fn the_colors_of_a_tiffs_palette_past_eight_bits() {
    let mut file = b"II*\0\x10\0\0\0\0\0\0\0\0\0\0\0".to_vec();
    let palette_at = 16 + 2 + 10 * 12 + 4;
    let tags: [(u16, u16, u32, u32); 10] = [
        (256, 4, 1, 1),
        (257, 4, 1, 1),
        (258, 4, 1, 1),
        (259, 4, 1, 1),
        (262, 4, 1, 3),
        (273, 4, 1, 8),
        (277, 4, 1, 1),
        (278, 4, 1, 1),
        (279, 4, 1, 1),
        (320, 3, 6, palette_at),
    ];
    file.extend((tags.len() as u16).to_le_bytes());
    for (tag, kind, count, value) in tags {
        file.extend(tag.to_le_bytes());
        file.extend(kind.to_le_bytes());
        file.extend(count.to_le_bytes());
        file.extend(value.to_le_bytes());
    }
    file.extend([0; 4]);
    for (last, is_loss) in [(0x1200u16, false), (0x1212, false), (0x1234, true)] {
        let mut whole = file.clone();
        for color in [0, 0xffff, 0, 0xffff, 0, last] {
            whole.extend(color.to_le_bytes());
        }
        assert_eq!(
            losses("tiff", "png", &whole).len(),
            usize::from(is_loss),
            "{last:x}"
        );
    }
}

#[test]
fn the_other_pictures_of_a_heic_file() {
    let alpha = std::fs::read("tests/fixtures/heic/x265-alpha.heic").expect("fixture");
    let patched = |from: &[u8], to: &[u8]| {
        let mut file = alpha.clone();
        let at = file.windows(from.len()).position(|part| part == from);
        let at = at.expect("in the file");
        file[at..at + to.len()].copy_from_slice(to);
        convert("heic", "png", &file).1
    };
    assert_eq!(patched(b"auxl", b"auxl"), []);
    // Not the first's alpha any more: a picture of its own, or a thumbnail.
    let dropped = "the primary image is read and 1 other images are dropped";
    assert_eq!(patched(b"auxl", b"none"), [(true, dropped.to_string())]);
    assert_eq!(patched(b"auxl", b"thmb"), []);
    let said = patched(b"auxid:1", b"auxid:2");
    let belongs =
        "1 images that belong to the picture are dropped (depth maps, HDR gain maps, mattes)";
    assert_eq!(said, [(false, belongs.to_string())]);
    let mut sequence = alpha.clone();
    sequence.extend(b"\0\0\0\x08moov");
    assert_eq!(
        losses("heic", "png", &sequence),
        ["the still picture is read and the file's image sequence is dropped"]
    );
}

#[test]
fn sixteen_bits_into_heic() {
    let wide = b"P5 1 1 65535\nab";
    assert_eq!(
        losses("pgm", "heic", wide),
        ["16-bit samples reduced to 10 bits"]
    );
    assert_eq!(losses("pgm", "heic", b"P5 1 1 255\na"), [""; 0]);
}
