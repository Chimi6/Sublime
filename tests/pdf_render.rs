//! PDF pages drawn as pictures: what is drawn, at what size, and what is
//! said of the rest. The pages here are small enough that their pixels
//! are known by reasoning; `DOCS/benchmarks/pdf-png.md` tells of the
//! comparisons with other renderers over real files.
#![cfg(any(feature = "pdf-render", not(feature = "trimmed")))]

use std::fs;
use std::path::PathBuf;

use sublime::converter::{ConvertError, ConvertOptions, Converter, Input, MemoryParts};
use sublime::event::{Context, Event, Sink};
use sublime::image::size::{PageRanges, ResizeOptions};
use sublime::image::{ColorType, Image};
use sublime::io::pdf::render::{OpenPdf, PageSize};
use sublime::io::png::{RowSink, read_png};

/// A PDF of one page 40 by 40 points (or as `page` says), its content and
/// the objects it names from number 5 on.
fn pdf(page: &str, content: &str, objects: &[&str]) -> Vec<u8> {
    let mut bodies = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        "<</Type/Pages/Kids[3 0 R]/Count 1/MediaBox[0 0 40 40]>>".to_string(),
        format!("<</Type/Page/Parent 2 0 R/Contents 4 0 R{page}>>"),
        stream("", content),
    ];
    bodies.extend(objects.iter().map(|object| object.to_string()));
    file(&bodies)
}

fn stream(entries: &str, data: &str) -> String {
    format!(
        "<<{entries}/Length {}>>stream\n{data}\nendstream",
        data.len()
    )
}

fn file(bodies: &[String]) -> Vec<u8> {
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut places = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        places.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let start = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", bodies.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for place in places {
        out.extend_from_slice(format!("{place:010} 00000 n \n").as_bytes());
    }
    let trailer = format!(
        "trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF\n",
        bodies.len() + 1
    );
    out.extend_from_slice(trailer.as_bytes());
    out
}

#[derive(Default)]
struct Collect(Image);

impl RowSink for Collect {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> std::io::Result<()> {
        self.0 = Image {
            width,
            height,
            color,
            pixels: Vec::new(),
        };
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> std::io::Result<()> {
        self.0.pixels.extend_from_slice(pixels);
        Ok(())
    }
}

fn at_dpi(dpi: f64) -> PageSize {
    PageSize {
        dpi: Some(dpi),
        resize: ResizeOptions::default(),
    }
}

/// The page at a pixel a point, and what was not drawn.
fn draw_noting(bytes: &[u8]) -> (Image, Vec<String>) {
    let mut pdf = OpenPdf::open(bytes, Vec::new(), false).expect("opens");
    let drawing = pdf.draw(1, &at_dpi(72.0)).expect("draws");
    let mut image = Collect::default();
    let notes = drawing.finish(&mut image).expect("is drawn");
    (image.0, notes.0.into_iter().map(|(what, _)| what).collect())
}

fn draw(bytes: &[u8]) -> Image {
    let (image, notes) = draw_noting(bytes);
    assert!(notes.is_empty(), "{notes:?}");
    image
}

fn pixel(image: &Image, x: u32, y: u32) -> [u8; 3] {
    assert_eq!(image.color, ColorType::Rgb);
    let at = (y * image.width + x) as usize * 3;
    image.pixels[at..at + 3].try_into().expect("three channels")
}

fn near(got: [u8; 3], want: [u8; 3], by: u8) -> bool {
    got.iter()
        .zip(want)
        .all(|(got, want)| got.abs_diff(want) <= by)
}

const WHITE: [u8; 3] = [255; 3];
const BLACK: [u8; 3] = [0; 3];
const RED: [u8; 3] = [255, 0, 0];
const LIME: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

#[test]
fn paths_are_filled_stroked_and_clipped() {
    // Red over the lower left quarter; a lime square with a hole; a blue
    // line 4 wide along the top, cut to the right half.
    let image = draw(&pdf(
        "",
        "1 0 0 rg 0 0 20 20 re f \
         0 1 0 rg 22 2 16 16 re 26 6 8 8 re f* \
         q 20 30 20 10 re W n 0 0 1 RG 4 w 0 35 m 40 35 l S Q",
        &[],
    ));
    assert_eq!((image.width, image.height), (40, 40));
    assert_eq!(pixel(&image, 5, 35), RED);
    assert_eq!(pixel(&image, 5, 15), WHITE);
    assert_eq!(pixel(&image, 23, 36), LIME);
    assert_eq!(pixel(&image, 30, 30), WHITE);
    assert_eq!(pixel(&image, 30, 4), BLUE);
    assert_eq!(pixel(&image, 10, 4), WHITE);
    assert_eq!(pixel(&image, 30, 1), WHITE);
}

/// The rules of tables and forms: thinner than a pixel, they are drawn a
/// pixel wide in their full colour, lines and rectangles alike.
#[test]
fn thin_rules_are_a_pixel_wide_and_dark() {
    // Two lines and two rectangles, across and down, of 0.1 to 0.5 of a
    // pixel, none on a pixel's edge; a frame; a dashed line.
    let image = draw(&pdf(
        "",
        "0.1 w 2 35.6 m 12 35.6 l S 0.5 w 4.7 20 m 4.7 30 l S \
         20 35.6 10 0.3 re f 25.2 20 0.2 10 re f \
         0.25 w 4.3 4.3 10 10 re S \
         0 0 1 RG 0.4 w [4 4] 0 d 20 10.4 m 36 10.4 l S",
        &[],
    ));
    let across = |x: u32| (0..10).filter(|y| pixel(&image, x, *y) == BLACK).count();
    let down = |from: u32, to: u32| {
        (from..to)
            .filter(|x| pixel(&image, *x, 15) == BLACK)
            .count()
    };
    assert_eq!((across(6), across(25)), (1, 1));
    assert_eq!((down(0, 15), down(20, 30)), (1, 1));
    // Nothing gray beside them.
    for x in [6, 25] {
        assert!((0..10).all(|y| [WHITE, BLACK].contains(&pixel(&image, x, y))));
    }
    for x in 0..40 {
        assert!([WHITE, BLACK].contains(&pixel(&image, x, 15)));
    }
    // The frame, by its left and lower sides and its inside.
    assert_eq!(pixel(&image, 4, 30), BLACK);
    assert_eq!(pixel(&image, 9, 36), BLACK);
    assert_eq!(pixel(&image, 9, 30), WHITE);
    // The dashes are as long as they were.
    assert_eq!(pixel(&image, 22, 29), BLUE);
    assert_eq!(pixel(&image, 26, 29), WHITE);
    assert_eq!(pixel(&image, 30, 29), BLUE);
}

/// A slanting line keeps its place and gains the width; a letter's
/// outline, a hair drawn to thicken it, does not.
#[test]
fn thin_slanting_lines_gain_width_and_letters_do_not() {
    let ink = |content: &str| -> u64 {
        let image = draw(&pdf(
            "/Resources<</Font<</F1<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>>>>>",
            content,
            &[],
        ));
        let light: u64 = image.pixels.iter().map(|value| u64::from(*value)).sum();
        image.pixels.len() as u64 * 255 - light
    };
    let thin = ink("0.05 w 5 5 m 35 30 l S");
    let whole = ink("1 w 5 5 m 35 30 l S");
    assert!(thin.abs_diff(whole) * 100 < whole, "{thin} and {whole}");
    let letter = ink("BT /F1 30 Tf 10 10 Td (H) Tj ET");
    let thickened = ink("0.05 w BT /F1 30 Tf 2 Tr 10 10 Td (H) Tj ET");
    assert!(thickened < letter * 105 / 100, "{thickened} and {letter}");
}

#[test]
fn a_page_is_cropped_turned_and_scaled() {
    let content = "1 0 0 rg 10 10 10 20 re f";
    // Cropped to 10..30 by 10..30: red on the left half.
    let cropped = draw(&pdf("/CropBox[10 10 30 30]", content, &[]));
    assert_eq!((cropped.width, cropped.height), (20, 20));
    assert_eq!(pixel(&cropped, 2, 10), RED);
    assert_eq!(pixel(&cropped, 17, 10), WHITE);
    // Turned a quarter clockwise: the left is on top.
    let turned = draw(&pdf("/CropBox[10 10 30 40]/Rotate 90", content, &[]));
    assert_eq!((turned.width, turned.height), (30, 20));
    assert_eq!(pixel(&turned, 2, 2), RED);
    assert_eq!(pixel(&turned, 2, 17), WHITE);
    assert_eq!(pixel(&turned, 25, 2), WHITE);
    // A unit of two points doubles it.
    let doubled = draw(&pdf("/UserUnit 2", content, &[]));
    assert_eq!((doubled.width, doubled.height), (80, 80));
    let mut open = OpenPdf::open(pdf("", content, &[]), Vec::new(), false).unwrap();
    assert_eq!(open.page_size(1).unwrap(), (40.0, 40.0));
    let size = PageSize {
        dpi: None,
        resize: ResizeOptions {
            width: Some(100),
            ..ResizeOptions::default()
        },
    };
    let drawing = open.draw(1, &size).unwrap();
    assert_eq!((drawing.width, drawing.height), (100, 100));
    assert!(open.draw(2, &size).is_err());
}

#[test]
fn colour_spaces_become_srgb() {
    let resources = "/Resources<</ColorSpace<<\
        /I[/Indexed/DeviceRGB 1<FF000000FF00>]\
        /S[/Separation/Spot/DeviceRGB 5 0 R]\
        /L[/Lab<</WhitePoint[0.9642 1 0.8249]>>]\
        /N[/Separation/None/DeviceRGB 5 0 R]>>>>";
    let tint = "<</FunctionType 2/Domain[0 1]/C0[1 1 1]/C1[0 0 1]/N 1>>";
    let image = draw(&pdf(
        resources,
        "/I cs 1 sc 0 30 10 10 re f \
         /S cs 1 scn 10 30 10 10 re f 0.5 scn 20 30 10 10 re f \
         /L cs 100 0 0 sc 30 30 10 10 re f \
         0 0 0 1 k 0 20 10 10 re f 1 0 0 0 k 10 20 10 10 re f \
         0.5 g 20 20 10 10 re f /N cs 1 scn 30 20 10 10 re f",
        &[tint],
    ));
    assert_eq!(pixel(&image, 5, 5), LIME);
    assert_eq!(pixel(&image, 15, 5), BLUE);
    assert!(near(pixel(&image, 25, 5), [128, 128, 255], 1));
    assert!(near(pixel(&image, 35, 5), WHITE, 1));
    // Black and cyan as inks on paper make them.
    assert!(near(pixel(&image, 5, 15), [35, 31, 32], 1));
    assert!(near(pixel(&image, 15, 15), [0, 173, 239], 1));
    assert!(near(pixel(&image, 25, 15), [128; 3], 1));
    assert_eq!(pixel(&image, 35, 15), WHITE);
}

#[test]
fn text_is_set_in_the_standard_fonts() {
    let fonts = "/Resources<</Font<<\
        /H<</Type/Font/Subtype/Type1/BaseFont/Helvetica-Bold>>\
        /Z<</Type/Font/Subtype/Type1/BaseFont/ZapfDingbats>>>>>>";
    // An I is a bar 0.28 em wide; `n` in Dingbats is a black square.
    let image = draw(&pdf(
        fonts,
        "BT /H 40 Tf 2 5 Td (I) Tj ET 1 0 0 rg BT /Z 20 Tf 20 10 Td (n) Tj ET",
        &[],
    ));
    assert_eq!(pixel(&image, 7, 20), BLACK);
    assert_eq!(pixel(&image, 16, 20), WHITE);
    assert_eq!(pixel(&image, 27, 23), RED);
    // Unseen text (mode 3) is not drawn, and mode 7 cuts what follows.
    let cut = draw(&pdf(
        fonts,
        "BT 3 Tr /H 40 Tf 20 5 Td (I) Tj ET \
         q BT 7 Tr 2 5 Td (I) Tj ET 0 0 1 rg 0 0 40 40 re f Q",
        &[],
    ));
    assert_eq!(pixel(&cut, 7, 20), BLUE);
    assert_eq!(pixel(&cut, 16, 20), WHITE);
    assert_eq!(pixel(&cut, 25, 20), WHITE);
}

#[test]
fn a_font_that_is_not_there_is_named() {
    let font = "/Resources<</Font<</F<</Type/Font/Subtype/TrueType/BaseFont/Nowhere-Bold\
        /FirstChar 73/Widths[278]>>>>>>";
    let (image, notes) = draw_noting(&pdf(font, "BT /F 40 Tf 2 5 Td (I) Tj ET", &[]));
    assert_eq!(pixel(&image, 7, 20), BLACK);
    assert_eq!(
        notes,
        ["text in a font that is not in the file is drawn in another: Nowhere-Bold"]
    );
}

#[test]
fn type_3_glyphs_take_the_text_colour_or_their_own() {
    let square = stream("", "10 0 0 0 10 10 d1 0 0 10 10 re f");
    let own = stream("", "10 0 d0 0 1 0 rg 0 0 10 10 re f");
    let font = "<</Type/Font/Subtype/Type3/FontBBox[0 0 10 10]/FontMatrix[0.1 0 0 0.1 0 0]\
        /CharProcs<</a 6 0 R/b 7 0 R>>/Encoding<</Differences[97/a/b]>>\
        /FirstChar 97/LastChar 98/Widths[10 10]>>";
    let image = draw(&pdf(
        "/Resources<</Font<</T 5 0 R>>>>",
        "1 0 0 rg BT /T 20 Tf 0 10 Td (ab) Tj ET",
        &[font, &square, &own],
    ));
    assert_eq!(pixel(&image, 10, 20), RED);
    assert_eq!(pixel(&image, 30, 20), LIME);
}

#[test]
fn groups_masks_and_blend_modes_combine() {
    // Two red squares in a group at half strength: no darker where they
    // overlap. Multiply of blue on red is black. A soft mask of a black
    // to white ramp lets more through to the right.
    let group = stream(
        "/Type/XObject/Subtype/Form/BBox[0 0 40 40]/Group<</S/Transparency>>",
        "1 0 0 rg 0 30 10 10 re f 5 30 10 10 re f",
    );
    let ramp = stream(
        "/Type/XObject/Subtype/Form/BBox[0 0 40 40]/Group<</S/Transparency/CS/DeviceGray>>\
         /Resources<</Shading<</R<</ShadingType 2/ColorSpace/DeviceGray/Coords[0 0 40 0]\
         /Function<</FunctionType 2/Domain[0 1]/C0[0]/C1[1]/N 1>>/Extend[true true]>>>>>>",
        "/R sh",
    );
    let image = draw(&pdf(
        "/Resources<</XObject<</G 5 0 R>>/ExtGState<<\
         /H<</ca 0.5>>/M<</BM/Multiply>>/S<</SMask<</S/Luminosity/G 6 0 R>>>>>>>>",
        "q /H gs /G Do Q 1 0 0 rg 20 30 10 10 re f \
         q /M gs 0 0 1 rg 25 30 10 10 re f Q \
         q /S gs 0 0 0 rg 0 0 40 20 re f Q",
        &[&group, &ramp],
    ));
    assert!(near(pixel(&image, 2, 5), [255, 128, 128], 1));
    assert!(near(pixel(&image, 7, 5), [255, 128, 128], 1));
    assert_eq!(pixel(&image, 22, 5), RED);
    assert_eq!(pixel(&image, 27, 5), BLACK);
    assert_eq!(pixel(&image, 33, 5), BLUE);
    let (left, right) = (pixel(&image, 4, 30)[0], pixel(&image, 36, 30)[0]);
    assert!(left > 220 && right < 35, "{left} {right}");
}

#[test]
fn shadings_and_patterns_paint_shapes() {
    let ramp = "<</FunctionType 2/Domain[0 1]/C0[1 0 0]/C1[0 0 1]/N 1>>";
    let tile = stream(
        "/Type/Pattern/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 4 4]/XStep 4/YStep 4\
         /Resources<<>>",
        "0 1 0 rg 0 0 2 4 re f",
    );
    // A triangle mesh: flag, x, y (a byte each over 0..40), and gray.
    let mesh = "<</ShadingType 4/ColorSpace/DeviceGray/BitsPerCoordinate 8/BitsPerComponent 8\
        /BitsPerFlag 8/Decode[0 255 0 255 0 1]/Filter/ASCIIHexDecode/Length 25>>stream\n\
        00140000 00280000 00281400>\nendstream";
    let image = draw(&pdf(
        "/Resources<</Shading<</A<</ShadingType 2/ColorSpace/DeviceRGB/Coords[10 0 30 0]\
         /Function 5 0 R/Extend[true false]>>\
         /R<</ShadingType 3/ColorSpace/DeviceRGB/Coords[10 10 0 10 10 8]/Function 5 0 R>>\
         /M 7 0 R>>/Pattern<</P 6 0 R>>>>",
        "q 0 30 40 10 re W n /A sh Q /R sh /M sh \
         /Pattern cs /P scn 0 22 40 6 re f",
        &[ramp, &tile, mesh],
    ));
    assert_eq!(pixel(&image, 2, 5), RED);
    assert!(near(pixel(&image, 20, 5), [124, 0, 131], 8));
    assert_eq!(pixel(&image, 35, 5), WHITE);
    assert!(near(pixel(&image, 10, 29), RED, 25));
    assert_eq!(pixel(&image, 1, 38), WHITE);
    assert_eq!(pixel(&image, 38, 38), BLACK);
    assert_eq!(pixel(&image, 22, 22), WHITE);
    assert_eq!(pixel(&image, 0, 15), LIME);
    assert_eq!(pixel(&image, 2, 15), WHITE);
    assert_eq!(pixel(&image, 36, 15), LIME);
}

#[test]
fn images_are_drawn_with_their_masks() {
    // Two pixels, red and blue, the second hidden by a soft mask; the same
    // with blue keyed out; a stencil painting its left half lime.
    let soft = "<</Type/XObject/Subtype/Image/Width 2/Height 1/BitsPerComponent 8\
        /ColorSpace/DeviceGray/Filter/ASCIIHexDecode/Length 5>>stream\nFF00>\nendstream";
    let image = |mask: &str| {
        format!(
            "<</Type/XObject/Subtype/Image/Width 2/Height 1/BitsPerComponent 8{mask}\
             /ColorSpace/DeviceRGB/Filter/ASCIIHexDecode/Length 13>>stream\n\
             FF00000000FF>\nendstream"
        )
    };
    let (masked, keyed) = (image("/SMask 5 0 R"), image("/Mask[0 0 0 0 255 255]"));
    let drawn = draw(&pdf(
        "/Resources<</XObject<</A 6 0 R/B 7 0 R>>>>",
        "q 16 0 0 8 0 32 cm /A Do Q q 16 0 0 8 0 20 cm /B Do Q \
         0 1 0 rg q 16 0 0 8 0 8 cm BI /W 2 /H 1 /IM true /BPC 1 ID \x7f EI Q",
        &[soft, &masked, &keyed],
    ));
    for y in [4, 16] {
        assert_eq!(pixel(&drawn, 1, y), RED);
        assert_eq!(pixel(&drawn, 14, y), WHITE);
    }
    assert_eq!(pixel(&drawn, 1, 28), LIME);
    assert_eq!(pixel(&drawn, 14, 28), WHITE);
}

#[test]
fn layers_that_are_off_and_hidden_annotations_do_not_show() {
    let red = stream(
        "/Type/XObject/Subtype/Form/BBox[0 0 10 10]",
        "1 0 0 rg 0 0 10 10 re f",
    );
    let bodies = [
        "<</Type/Catalog/Pages 2 0 R/OCProperties<</OCGs[6 0 R 7 0 R]/D<</OFF[7 0 R]>>>>>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1/MediaBox[0 0 40 40]>>".into(),
        "<</Type/Page/Parent 2 0 R/Contents 4 0 R/Resources<</Properties<</On 6 0 R/Off 7 0 R>>>>\
         /Annots[<</Subtype/Stamp/Rect[20 0 30 10]/AP<</N 5 0 R>>>>\
         <</Subtype/Stamp/F 2/Rect[30 0 40 10]/AP<</N 5 0 R>>>>\
         <</Subtype/Square/Rect[0 0 10 10]/IC[0 0 1]/C[0 0 1]>>\
         <</Subtype/Redact/Rect[0 0 10 10]>>]>>"
            .into(),
        stream(
            "",
            "0 1 0 rg /OC/On BDC 0 30 10 10 re f EMC /OC/Off BDC 10 30 10 10 re f EMC",
        ),
        red,
        "<</Type/OCG/Name(On)>>".into(),
        "<</Type/OCG/Name(Off)>>".into(),
    ];
    let (image, notes) = draw_noting(&file(&bodies));
    assert_eq!(pixel(&image, 5, 5), LIME);
    assert_eq!(pixel(&image, 15, 5), WHITE);
    assert_eq!(pixel(&image, 25, 35), RED);
    assert_eq!(pixel(&image, 35, 35), WHITE);
    assert_eq!(pixel(&image, 5, 35), BLUE);
    assert_eq!(
        notes,
        ["a Redact annotation without an appearance is not drawn"]
    );
}

fn fixture(name: &str) -> Vec<u8> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pdf/render");
    fs::read(folder.join(format!("{name}.pdf"))).expect("fixture")
}

/// The black and white picture of the fixtures
/// (`scripts/gen-pdf-render-fixtures.py`).
fn is_ink(x: u32, y: u32) -> bool {
    (x * x + 3 * y * y) / 97 % 3 == 0
}

#[test]
fn every_fax_and_jbig2_coding_gives_the_picture() {
    for name in [
        "fax-group4",
        "fax-group3",
        "fax-group3-2d",
        "jbig2-generic",
        "jbig2-fax",
    ] {
        let image = draw(&fixture(name));
        assert_eq!((image.width, image.height), (61, 47), "{name}");
        for y in 0..47 {
            for x in 0..61 {
                let want = if is_ink(x, y) { BLACK } else { WHITE };
                assert_eq!(pixel(&image, x, y), want, "{name} at {x},{y}");
            }
        }
    }
}

#[test]
fn jbig2_text_is_set_from_shared_symbols() {
    let image = draw(&fixture("jbig2-text"));
    let letters = [
        [
            "01110", "10001", "10001", "11111", "10001", "10001", "10001",
        ],
        [
            "111110", "100001", "111110", "100001", "100001", "100001", "111110",
        ],
    ];
    let mut want = vec![false; 61 * 47];
    for row in 0..3 {
        for column in 0..6 {
            let (left, bottom) = (3 + 9 * column, 12 + 11 * row);
            for (up, line) in letters[(row + column) % 2].iter().rev().enumerate() {
                for (along, bit) in line.bytes().enumerate() {
                    want[(bottom - up) * 61 + left + along] = bit == b'1';
                }
            }
        }
    }
    for (index, is_ink) in want.iter().enumerate() {
        let (x, y) = (index as u32 % 61, index as u32 / 61);
        let want = if *is_ink { BLACK } else { WHITE };
        assert_eq!(pixel(&image, x, y), want, "at {x},{y}");
    }
}

#[test]
fn jpeg_2000_gives_the_picture() {
    for (name, by) in [("jpx-reversible", 0), ("jpx-tiles", 0), ("jpx-lossy", 20)] {
        let image = draw(&fixture(name));
        for y in 0..47u32 {
            for x in 0..61u32 {
                let want = [x * 4, y * 5, (x ^ y) * 4].map(|value| value as u8);
                let got = pixel(&image, x, y);
                assert!(near(got, want, by), "{name} at {x},{y}: {got:?} {want:?}");
            }
        }
    }
}

#[test]
fn encrypted_files_open_when_they_ask_for_nothing() {
    for name in [
        "crypt-rc4-40",
        "crypt-rc4-128",
        "crypt-aes-128",
        "crypt-aes-256",
    ] {
        let image = draw(&fixture(name));
        assert_eq!(pixel(&image, 0, 0), BLACK, "{name}");
        assert_eq!(
            pixel(&image, 30, 0),
            if is_ink(30, 0) { BLACK } else { WHITE }
        );
    }
    let refused = OpenPdf::open(fixture("crypt-password"), Vec::new(), false);
    let message = refused.err().expect("asks for a password").0;
    assert!(message.contains("password"), "{message}");
}

#[test]
fn drawings_go_on_apart_from_each_other_and_from_the_file() {
    let content = "1 0 0 rg 0 0 40 40 re f";
    let mut open = OpenPdf::open(pdf("", content, &[]), Vec::new(), false).unwrap();
    // Tall enough for several steps.
    let mut large = open.draw(1, &at_dpi(72.0 * 40.0)).unwrap();
    let small = open.draw(1, &at_dpi(72.0)).unwrap();
    drop(open);
    let mut first = Collect::default();
    let mut steps = 1;
    while large.next(&mut first).unwrap() {
        steps += 1;
    }
    assert!(steps > 5, "{steps}");
    assert_eq!(first.0.pixels.len(), 1600 * 1600 * 4);
    let mut second = Collect::default();
    small.finish(&mut second).unwrap();
    assert_eq!(pixel(&second.0, 20, 20), RED);
}

#[derive(Default)]
struct Told(Vec<String>);

impl Sink for Told {
    fn emit(&mut self, event: &Event) {
        match event {
            Event::LossDetected { description, .. } => self.0.push(description.clone()),
            Event::Warning { message } => self.0.push(message.clone()),
            _ => {}
        }
    }
}

fn convert(
    bytes: &[u8],
    to: &str,
    options: &ConvertOptions,
) -> Result<(MemoryParts, Vec<String>), ConvertError> {
    let mut told = Told::default();
    let mut context = Context::new(&mut told, options);
    let mut source = bytes;
    let mut parts = MemoryParts::default();
    let pair = sublime::converters::image::pair("pdf", to);
    pair.convert_parts(Input::Stream(&mut source), &mut parts, &mut context)?;
    Ok((parts, told.0))
}

/// Twelve pages, each `10 + n` points wide.
fn twelve_pages() -> Vec<u8> {
    let mut bodies = vec!["<</Type/Catalog/Pages 2 0 R>>".to_string(), String::new()];
    let mut kids = String::new();
    for page in 1..=12 {
        kids.push_str(&format!("{} 0 R ", page + 2));
        bodies.push(format!(
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 {} 10]>>",
            10 + page
        ));
    }
    bodies[1] = format!("<</Type/Pages/Kids[{kids}]/Count 12>>");
    file(&bodies)
}

#[test]
fn chosen_pages_are_a_picture_each() {
    let bytes = twelve_pages();
    let options = ConvertOptions {
        pages: PageRanges::parse("11-,2"),
        dpi: Some(72.0),
        ..ConvertOptions::default()
    };
    let (parts, told) = convert(&bytes, "png", &options).unwrap();
    assert!(told.is_empty(), "{told:?}");
    let named: Vec<(String, u32)> = parts
        .parts
        .iter()
        .map(|(name, bytes)| (name.clone(), read_png(bytes).unwrap().0.width))
        .collect();
    let want = [("page-11", 21), ("page-12", 22), ("page-02", 12)];
    assert_eq!(named, want.map(|(name, width)| (name.to_string(), width)));
    // The first, and it is said that there are more.
    let (parts, told) = convert(&bytes, "jpeg", &ConvertOptions::default()).unwrap();
    assert_eq!(parts.parts.len(), 1);
    assert!(told[0].starts_with("page 1 of 12 is drawn"), "{told:?}");
    let missing = ConvertOptions {
        pages: PageRanges::parse("9-13"),
        ..ConvertOptions::default()
    };
    let Err(error) = convert(&bytes, "png", &missing) else {
        panic!("a page that is not there is refused");
    };
    assert!(error.to_string().contains("there is no page 13"), "{error}");
}

#[test]
fn a_page_that_is_one_scan_keeps_its_pixels() {
    // Coded in a way only drawing reads: its own size, not 150 dots an inch.
    let (parts, _) = convert(&fixture("fax-group4"), "png", &ConvertOptions::default()).unwrap();
    let image = read_png(&parts.parts[0].1).unwrap().0;
    assert_eq!((image.width, image.height), (61, 47));
    let sized = ConvertOptions {
        dpi: Some(144.0),
        ..ConvertOptions::default()
    };
    let (parts, _) = convert(&fixture("fax-group4"), "png", &sized).unwrap();
    assert_eq!(read_png(&parts.parts[0].1).unwrap().0.width, 122);
}

#[test]
fn a_turned_scan_keeps_its_pixels_as_the_page_shows_them() {
    // Three by two pixels, no two alike, over a page of 30 by 20 points.
    let scan = stream(
        "/Type/XObject/Subtype/Image/Width 3/Height 2/BitsPerComponent 8/ColorSpace/DeviceRGB/Filter/ASCIIHexDecode",
        "ff0000 00ff00 0000ff ffff00 00ffff ff00ff>",
    );
    let upright = "/MediaBox[0 0 30 20]";
    let tall = "/MediaBox[0 0 20 30]";
    let placings = [
        (upright, "30 0 0 20 0 0"),
        (upright, "-30 0 0 -20 30 20"),
        (upright, "-30 0 0 20 30 0"),
        (upright, "30 0 0 -20 0 20"),
        (tall, "0 30 -20 0 20 0"),
        (tall, "0 -30 20 0 0 30"),
        (tall, "0 30 20 0 0 0"),
        // As programs write a quarter turn's cosine.
        (tall, "0.0000000000000018 30 -20 0.0000000000000012 20 0"),
    ];
    for (page, matrix) in placings {
        for turn in [0, 90, 180, 270] {
            let page = format!("{page}/Rotate {turn}/Resources<</XObject<</Scan 5 0 R>>>>");
            let bytes = pdf(&page, &format!("q {matrix} cm /Scan Do Q"), &[&scan]);
            let told = format!("{matrix}, turned {turn}");
            let (parts, _) = convert(&bytes, "png", &ConvertOptions::default()).unwrap();
            let kept = read_png(&parts.parts[0].1).unwrap().0;
            assert_eq!(kept.width * kept.height, 6, "{told}");
            // Drawn ten times as large, each pixel is a square of its colour.
            let drawn = draw(&bytes);
            assert_eq!(
                (drawn.width, drawn.height),
                (kept.width * 10, kept.height * 10)
            );
            for y in 0..kept.height {
                for x in 0..kept.width {
                    let shown = pixel(&drawn, x * 10 + 5, y * 10 + 5);
                    assert_eq!(pixel(&kept, x, y), shown, "{told}: ({x}, {y})");
                }
            }
        }
    }
}

#[test]
fn hostile_pages_are_refused_or_cut_short() {
    // A form that draws itself.
    let itself = stream(
        "/Type/XObject/Subtype/Form/BBox[0 0 40 40]/Resources<</XObject<</F 5 0 R>>>>",
        "/F Do /F Do 1 0 0 rg 0 0 9 9 re f",
    );
    let page = "/Resources<</XObject<</F 5 0 R>>>>";
    let bytes = pdf(page, "/F Do", &[&itself]);
    let mut open = OpenPdf::open(&bytes[..], Vec::new(), false).unwrap();
    // Twice as many at each of 24 levels: refused, or drawn with a note.
    match open.draw(1, &at_dpi(72.0)) {
        Ok(drawing) => assert!(!drawing.notes.0.is_empty()),
        Err(error) => assert!(error.0.contains("more drawing"), "{error}"),
    }
    // A page of 200 inches at 10,000 dots an inch.
    let bytes = pdf("/MediaBox[0 0 14400 14400]", "", &[]);
    let mut open = OpenPdf::open(&bytes[..], Vec::new(), false).unwrap();
    assert!(open.draw(1, &at_dpi(10_000.0)).is_err());
    // A pattern whose steps are next to nothing.
    let tile = stream(
        "/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 1 1]/XStep 0.0001/YStep 0.0001\
         /Resources<<>>",
        "0 0 1 1 re f",
    );
    let bytes = pdf(
        "/Resources<</Pattern<</P 5 0 R>>>>",
        "/Pattern cs /P scn 0 0 40 40 re f",
        &[&tile],
    );
    let mut open = OpenPdf::open(&bytes[..], Vec::new(), false).unwrap();
    let _ = open.draw(1, &at_dpi(72.0));
}
