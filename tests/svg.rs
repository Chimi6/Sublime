//! SVG drawn into images: what is drawn, at what size, and what is said of
//! the rest. The drawings here are small enough that their pixels are known
//! by reasoning; `DOCS/formats/svg.md` tells of the larger comparisons.
#![cfg(any(feature = "svg", not(feature = "trimmed")))]

use std::sync::Arc;

use sublime::converter::{ConvertError, ConvertOptions, Input};
use sublime::event::{Context, Event, Sink};
use sublime::image::size::{Fit, ResizeOptions};
use sublime::image::{ColorType, Image};
use sublime::io::font::Font;
use sublime::io::png::read_png;

#[derive(Default)]
struct Losses(Vec<String>);

impl Sink for Losses {
    fn emit(&mut self, event: &Event) {
        if let Event::LossDetected { description, .. } = event {
            self.0.push(description.clone());
        }
    }
}

fn convert_to(
    svg: &[u8],
    to: &str,
    options: &ConvertOptions,
) -> Result<(Vec<u8>, Vec<String>), ConvertError> {
    let mut losses = Losses::default();
    let mut context = Context::new(&mut losses, options);
    let mut source = svg;
    let mut out = Vec::new();
    let pair = sublime::converters::image::pair("svg", to);
    let converter: &dyn sublime::converter::Converter = pair;
    converter.convert(Input::Stream(&mut source), &mut out, &mut context)?;
    Ok((out, losses.0))
}

/// The font the tests set text in: no font of the machine's is asked for.
fn droid() -> Arc<Font> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/fonts/DroidSans.ttf"
    );
    let bytes = std::fs::read(path).expect("fixture");
    Arc::new(Font::parse(Arc::new(bytes), 0).expect("a font"))
}

fn draw_with(body: &str, resize: ResizeOptions) -> (Image, Vec<String>) {
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"20\" height=\"20\">{body}</svg>"
    );
    let options = ConvertOptions {
        resize,
        fonts: vec![droid()],
        ..ConvertOptions::default()
    };
    let (png, losses) = convert_to(svg.as_bytes(), "png", &options).expect("draws");
    (read_png(&png).expect("a PNG").0, losses)
}

fn draw(body: &str) -> Image {
    let (image, losses) = draw_with(body, ResizeOptions::default());
    assert!(losses.is_empty(), "{losses:?}");
    image
}

fn pixel(image: &Image, x: u32, y: u32) -> [u8; 4] {
    assert_eq!(image.color, ColorType::Rgba);
    let at = (y * image.width + x) as usize * 4;
    image.pixels[at..at + 4].try_into().expect("four channels")
}

const CLEAR: [u8; 4] = [0; 4];
const RED: [u8; 4] = [255, 0, 0, 255];
const LIME: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

#[test]
fn a_drawing_is_drawn_at_the_size_asked_for() {
    let body = r##"<rect x="5" y="5" width="10" height="10" fill="red"/>"##;
    let sized = |resize| draw_with(body, resize).0;
    let wide = sized(ResizeOptions {
        width: Some(2000),
        ..Default::default()
    });
    assert_eq!((wide.width, wide.height), (2000, 2000));
    // The edge is as sharp as at its own size: nothing was resampled.
    assert_eq!(pixel(&wide, 499, 1000), CLEAR);
    assert_eq!(pixel(&wide, 500, 1000), RED);
    let scaled = sized(ResizeOptions {
        scale: Some(2.5),
        ..Default::default()
    });
    assert_eq!((scaled.width, scaled.height), (50, 50));
    let boxed = |fit| {
        sized(ResizeOptions {
            width: Some(40),
            height: Some(80),
            fit: Some(fit),
            ..Default::default()
        })
    };
    let contain = boxed(Fit::Contain);
    assert_eq!((contain.width, contain.height), (40, 40));
    let fill = boxed(Fit::Fill);
    assert_eq!((fill.width, fill.height), (40, 80));
    assert_eq!(pixel(&fill, 20, 21), RED);
    assert_eq!(pixel(&fill, 20, 19), CLEAR);
    let cover = boxed(Fit::Cover);
    assert_eq!((cover.width, cover.height), (40, 80));
    // Drawn 80 wide, its middle 40 kept: the square starts at the edge.
    assert_eq!(pixel(&cover, 0, 40), RED);
    let inside = boxed(Fit::Inside);
    assert_eq!((inside.width, inside.height), (20, 20));
}

#[test]
fn an_icon_is_drawn_at_its_largest_size() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" fill="red"/></svg>"##;
    let (icon, _) = convert_to(svg, "ico", &ConvertOptions::default()).expect("an icon");
    // An entry's width of 0 means 256.
    let count = usize::from(icon[4]);
    let widths: Vec<u8> = (0..count).map(|entry| icon[6 + 16 * entry]).collect();
    assert!(widths.contains(&0), "{widths:?}");
    assert!(widths.contains(&16), "{widths:?}");
}

#[test]
fn every_image_format_takes_a_drawing() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><circle cx="4" cy="4" r="3" fill="red"/></svg>"##;
    let targets: Vec<&str> = sublime::converters::image::pairs()
        .iter()
        .filter(|pair| pair.from.id == "svg")
        .map(|pair| pair.to.id)
        .collect();
    assert!(targets.contains(&"webp") && targets.contains(&"tiff"));
    for to in targets {
        let (bytes, losses) =
            convert_to(svg, to, &ConvertOptions::default()).unwrap_or_else(|error| {
                panic!("svg to {to}: {error}");
            });
        // What is not drawn is transparent, where the format can say so.
        let expected: &[&str] = match to {
            "jpeg" | "ppm" => {
                &["transparent pixels are laid on white: the format has no transparency"]
            }
            "pgm" => &[
                "transparent pixels are laid on white: the format has no transparency",
                "colors became shades of gray: PGM has no others",
            ],
            "pbm" => &[
                "transparent pixels are laid on white: the format has no transparency",
                "colors and grays became black or white: PBM has no others",
            ],
            // Nor has a GIF partly transparent pixels for the circle's edge.
            "gif" => &["partly transparent pixels made opaque or fully transparent"],
            _ => &[],
        };
        assert!(!bytes.is_empty(), "{to}");
        assert_eq!(losses, expected, "{to}");
    }
}

#[test]
fn a_gif_inside_is_drawn_its_first_frame() {
    // Two frames of 2 by 2: lime with a clear corner, then all red.
    let gif = "R0lGODlhAgACAPIAAAD/AP8AAAAAAAAAAAAAAAAAAAAAAAAAACH/C05FVFNDQVBFMi4wAwEAAAAh+QQFCgAHACwAAAAAAgACAAADAwh6CQAh+QQECgAAACwAAAAAAgACAAADAxgaCQA7";
    let image = draw(&format!(
        r##"<image href="data:image/gif;base64,{gif}" width="20" height="20" style="image-rendering:pixelated"/>"##
    ));
    assert_eq!(pixel(&image, 3, 3), LIME);
    assert_eq!(pixel(&image, 3, 16), LIME);
    assert_eq!(pixel(&image, 17, 17), CLEAR);
}

#[test]
fn patterns_repeat_few_or_many() {
    // Four copies drawn as they are, and a hundred from one tile.
    for size in [10, 2] {
        let half = size / 2;
        let image = draw(&format!(
            r##"<pattern id="p" width="{size}" height="{size}" patternUnits="userSpaceOnUse"><rect width="{half}" height="{size}" fill="red"/></pattern><rect width="20" height="20" fill="url(#p)"/>"##
        ));
        for x in 0..20 {
            let expected = if x % size < half { RED } else { CLEAR };
            assert_eq!(pixel(&image, x, 7), expected, "{size}: {x}");
        }
    }
}

#[test]
fn masks_filters_and_blending() {
    let image = draw(
        r##"<mask id="m"><rect width="10" height="20" fill="white"/></mask>
        <rect width="20" height="10" fill="red" mask="url(#m)"/>
        <filter id="f" x="0" y="0" width="1" height="1"><feFlood flood-color="lime"/></filter>
        <rect y="10" width="10" height="10" filter="url(#f)"/>
        <rect x="10" y="10" width="10" height="10" fill="#0ff"/>
        <rect x="10" y="10" width="10" height="10" fill="#f0f" style="mix-blend-mode:multiply"/>"##,
    );
    assert_eq!(pixel(&image, 5, 5), RED);
    assert_eq!(pixel(&image, 15, 5), CLEAR);
    assert_eq!(pixel(&image, 5, 15), LIME);
    assert_eq!(pixel(&image, 15, 15), BLUE);
}

#[test]
fn a_shadow_falls_where_it_is_sent() {
    let shadows = [
        r##"<filter id="f" x="-1" y="-1" width="4" height="4" color-interpolation-filters="sRGB"><feDropShadow dx="8" dy="0" stdDeviation="0" flood-color="blue"/></filter><rect x="2" y="2" width="4" height="4" fill="red" filter="url(#f)"/>"##,
        r##"<rect x="2" y="2" width="4" height="4" fill="red" style="filter:drop-shadow(8px 0 0 blue)"/>"##,
        // Turned a quarter, the shadow's own direction turns too.
        r##"<g transform="rotate(90 4 4)"><rect x="2" y="2" width="4" height="4" fill="red" style="filter:drop-shadow(0 -8px 0 blue)"/></g>"##,
    ];
    for shadow in shadows {
        let image = draw(shadow);
        assert_eq!(pixel(&image, 4, 4), RED, "{shadow}");
        assert_eq!(pixel(&image, 12, 4), BLUE, "{shadow}");
        assert_eq!(pixel(&image, 4, 12), CLEAR, "{shadow}");
    }
}

#[test]
fn css_variables_and_media_are_followed() {
    let image = draw(
        r##"<style>:root{--none:x} svg{--brand:red} .a{fill:var(--brand)} .b{fill:var(--missing, lime)} @media (prefers-color-scheme: dark){.a{fill:blue}} .c{fill:light-dark(blue, red)}</style>
        <rect class="a" width="5" height="5"/><rect class="b" x="5" width="5" height="5"/><rect class="c" x="10" width="5" height="5"/>"##,
    );
    assert_eq!(pixel(&image, 2, 2), RED);
    assert_eq!(pixel(&image, 7, 2), LIME);
    assert_eq!(pixel(&image, 12, 2), BLUE);
}

#[test]
fn text_is_set_in_the_font_given() {
    let ink = |body: &str| {
        let image = draw(body);
        let mut columns = (u32::MAX, 0);
        let mut count = 0;
        for y in 0..20 {
            for x in 0..20 {
                if pixel(&image, x, y)[3] > 127 {
                    columns = (columns.0.min(x), columns.1.max(x));
                    count += 1;
                }
            }
        }
        (columns, count)
    };
    let text = |attributes: &str| {
        format!(r##"<text y="15" font-size="16" font-family="Droid Sans" {attributes}>H</text>"##)
    };
    let ((left, right), count) = ink(&text("x=\"2\""));
    assert!(
        (3..=4).contains(&left) && (11..=13).contains(&right),
        "{left} {right}"
    );
    assert!(count > 30, "{count}");
    // Anchored at its end, the same letter ends where it was put.
    let ((_, right), _) = ink(&text("x=\"18\" text-anchor=\"end\""));
    assert!((15..=17).contains(&right), "{right}");
    let (_, bold) = ink(&text("x=\"2\" font-weight=\"bold\""));
    assert!(bold > count, "{bold} {count}");
}

#[test]
fn what_is_not_drawn_is_named() {
    let cases = [
        (
            r##"<image href="photo.png" width="9" height="9"/>"##,
            "picture linked",
        ),
        (
            r##"<image href="https://example.com/a.png" width="9" height="9"/>"##,
            "picture linked",
        ),
        (
            r##"<image href="data:image/gif;base64,R0lGODlhAQABAAAAACw=" width="9" height="9"/>"##,
            "cannot be read",
        ),
        (r##"<use href="other.svg#a"/>"##, "another file"),
        ("<script>alert(1)</script>", "script"),
        (
            r##"<rect width="9" height="9"><animate attributeName="x"/></rect>"##,
            "animation",
        ),
        (
            "<foreignObject width=\"9\" height=\"9\"><p>x</p></foreignObject>",
            "foreign",
        ),
        ("<style>@import url(a.css);</style>", "stylesheet"),
        (
            "<text font-family=\"Nobody Has This\">x</text>",
            "Nobody Has This",
        ),
        (
            "<text font-family=\"Droid Sans\" writing-mode=\"tb\">x</text>",
            "vertical",
        ),
        (
            r##"<rect width="9" height="9" fill="lab(50% 40 59)"/>"##,
            "lab(...)",
        ),
        (
            r##"<rect width="9" height="9" style="clip-path:circle(3px)"/>"##,
            "clip-path",
        ),
    ];
    for (body, named) in cases {
        let (_, losses) = draw_with(body, ResizeOptions::default());
        assert!(
            losses.iter().any(|loss| loss.contains(named)),
            "{body}: {losses:?}"
        );
    }
}

/// Drawings that would take all day or all the memory there is, made here
/// because most are long. Each must end soon, drawn or refused.
#[test]
fn hostile_drawings_end_soon() {
    let tenfold = |open: &str, close: &str, inner: &str, levels: usize| -> String {
        (1..levels)
            .map(|level| {
                let inner = inner.replace('?', &(level - 1).to_string());
                format!(
                    "{}{}{close}",
                    open.replace('?', &level.to_string()),
                    inner.repeat(10)
                )
            })
            .collect()
    };
    let cases = [
        format!(
            r##"<g id="g0"><rect width="9" height="9"/></g>{}<use href="#g11"/>"##,
            tenfold("<g id=\"g?\">", "</g>", "<use href=\"#g?\"/>", 12)
        ),
        format!(
            r##"{}<rect width="9" height="9" mask="url(#m11)"/>"##,
            tenfold("<mask id=\"m?\">", "</mask>", "<rect width=\"9\" height=\"9\" fill=\"red\" mask=\"url(#m?)\"/>", 12)
        ),
        format!(
            r##"{}<rect width="9" height="9" clip-path="url(#c11)"/>"##,
            tenfold("<clipPath id=\"c?\">", "</clipPath>", "<rect width=\"9\" height=\"9\" clip-path=\"url(#c?)\"/>", 12)
        ),
        format!(
            r##"{}<rect width="20" height="20" fill="url(#p11)"/>"##,
            tenfold("<pattern id=\"p?\" width=\"5\" height=\"5\" patternUnits=\"userSpaceOnUse\">", "</pattern>", "<rect width=\"9\" height=\"9\" fill=\"url(#p?)\"/>", 12)
        ),
        "<g>".repeat(300) + &"</g>".repeat(300),
        r##"<g id="a"><use href="#b"/></g><g id="b"><use href="#a"/></g>"##.to_string(),
        r##"<mask id="m" mask="url(#m)"><rect width="9" height="9" mask="url(#m)"/></mask><rect width="9" height="9" mask="url(#m)"/>"##.to_string(),
        r##"<filter id="f"><feImage href="#r"/></filter><rect id="r" width="9" height="9" filter="url(#f)"/>"##.to_string(),
        r##"<path d="M0 0H1e9" stroke="red" stroke-dasharray="1e-9"/>"##.to_string(),
        r##"<path d="M1e308 1e308L-1e308 0C1e308 0 0 1e308 0 0z" stroke="red" transform="scale(1e200)"/>"##.to_string(),
        format!(
            r##"<filter id="f">{}</filter><rect width="20" height="20" filter="url(#f)"/>"##,
            "<feGaussianBlur stdDeviation=\"900\"/>".repeat(20_000)
        ),
        format!("<text>{}</text>", "word ".repeat(200_000)),
    ];
    let started = std::time::Instant::now();
    for body in cases {
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"20\">{body}</svg>"
        );
        let options = ConvertOptions {
            fonts: vec![droid()],
            ..ConvertOptions::default()
        };
        // On the stack a conversion is given: a debug build's frames are
        // far larger than a release's.
        let ended = std::thread::Builder::new()
            .stack_size(sublime::limits::STACK)
            .spawn(move || convert_to(svg.as_bytes(), "png", &options).is_ok())
            .expect("a thread")
            .join();
        assert!(ended.is_ok(), "{}", &body[..body.len().min(80)]);
        assert!(started.elapsed().as_secs() < 300, "too slow");
    }
}

#[test]
fn a_canvas_past_the_limit_is_refused() {
    let huge = br##"<svg xmlns="http://www.w3.org/2000/svg" width="1e9" height="1e9"/>"##;
    let refused = convert_to(huge, "png", &ConvertOptions::default());
    assert!(refused.is_err());
    // Asked for at a size that fits, it is drawn.
    let options = ConvertOptions {
        resize: ResizeOptions {
            width: Some(10),
            ..Default::default()
        },
        ..ConvertOptions::default()
    };
    assert!(convert_to(huge, "png", &options).is_ok());
}
