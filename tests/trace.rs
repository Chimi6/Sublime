//! Pictures traced into SVG: drawn from known drawings, traced, drawn
//! again and compared, with what must hold of any picture at all.
#![cfg(any(feature = "svg", not(feature = "trimmed")))]

use sublime::converter::{ConvertOptions, Input};
use sublime::converters::image;
use sublime::draw::geom::{Path, Segment};
use sublime::event::{Context, Event, Sink};
use sublime::format::formats;
use sublime::image::tracing::{Colors, Outline, Threshold, TraceOptions};
use sublime::image::{ColorType, Image};
use sublime::io::png::read_png;
use sublime::planner::PlanOptions;
use sublime::registry;
use sublime::trace::{Drawing, Tracer};

#[derive(Default)]
struct Told {
    warnings: Vec<String>,
}

impl Sink for Told {
    fn emit(&mut self, event: &Event) {
        if let Event::Warning { message } = event {
            self.warnings.push(message.clone());
        }
    }
}

fn convert(bytes: &[u8], from: &str, to: &str, options: &ConvertOptions) -> (Vec<u8>, Told) {
    let mut told = Told::default();
    let mut context = Context::new(&mut told, options);
    let mut source = bytes;
    let mut output = Vec::new();
    let pair = image::pair(from, to).entry();
    pair.converter
        .convert(Input::Stream(&mut source), &mut output, &mut context)
        .expect("converts");
    (output, told)
}

/// An SVG drawn at `width`, as RGBA.
fn drawn(svg: &[u8], width: u32) -> Image {
    let mut options = ConvertOptions::default();
    options.resize.width = Some(width);
    let (png, _) = convert(svg, "svg", "png", &options);
    let image = read_png(&png).expect("a PNG").0;
    let channels = image.color.channels();
    let mut pixels = Vec::new();
    for pixel in image.pixels.chunks_exact(channels) {
        pixels.extend_from_slice(&match pixel {
            [gray] => [*gray, *gray, *gray, 255],
            [gray, alpha] => [*gray, *gray, *gray, *alpha],
            [red, green, blue] => [*red, *green, *blue, 255],
            _ => [pixel[0], pixel[1], pixel[2], pixel[3]],
        });
    }
    Image {
        color: ColorType::Rgba,
        pixels,
        ..image
    }
}

fn tracer(image: &Image) -> Tracer {
    image::open_tracer_of_pixels(&image.pixels, image.width, image.height, image.color)
        .expect("opens")
}

fn written(drawing: &Drawing) -> Vec<u8> {
    let mut svg = Vec::new();
    sublime::io::svg::write::write_svg(drawing, &mut svg).expect("writes");
    svg
}

/// The root of the mean square difference, of alpha and of the colours
/// times it, from 0 to 255.
fn difference(left: &Image, right: &Image) -> f64 {
    assert_eq!((left.width, left.height), (right.width, right.height));
    let mut total = 0.0;
    for (one, other) in left
        .pixels
        .chunks_exact(4)
        .zip(right.pixels.chunks_exact(4))
    {
        for channel in 0..4 {
            let value = |pixel: &[u8]| {
                if channel == 3 {
                    f64::from(pixel[3])
                } else {
                    f64::from(pixel[channel]) * f64::from(pixel[3]) / 255.0
                }
            };
            total += (value(one) - value(other)).powi(2);
        }
    }
    (total / left.pixels.len() as f64).sqrt()
}

/// Traces what `body` draws at `size`, and says how far the tracing is
/// from the drawing at four times that size.
fn trace_of(body: &str, size: u32) -> (Drawing, f64) {
    let svg =
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">{body}</svg>"#);
    let source = drawn(svg.as_bytes(), size);
    let drawing = tracer(&source)
        .trace(&TraceOptions::default())
        .expect("traces");
    let wanted = drawn(svg.as_bytes(), 4 * size);
    let made = drawn(&written(&drawing), 4 * size);
    let off = difference(&wanted, &made);
    (drawing, off)
}

fn counts(path: &Path) -> (usize, usize) {
    let lines = path.segments.iter();
    let lines = lines.filter(|segment| matches!(segment, Segment::Line(_)));
    let curves = path.segments.iter();
    let curves = curves.filter(|segment| matches!(segment, Segment::Cubic(..)));
    (lines.count(), curves.count())
}

#[test]
fn a_circle_is_a_few_curves() {
    let (drawing, off) = trace_of(r##"<circle cx="50.3" cy="49.6" r="31" fill="#d33"/>"##, 200);
    assert_eq!(drawing.layers.len(), 1);
    let (lines, curves) = counts(&drawing.layers[0].path);
    assert_eq!(lines, 0);
    assert!((2..=5).contains(&curves), "{curves} curves");
    assert!(off < 2.5, "{off}");
}

#[test]
fn a_square_is_four_corners_where_they_were() {
    let (drawing, off) = trace_of(
        r##"<rect width="100" height="100" fill="#fff"/><rect x="20.2" y="30.3" width="50" height="40" fill="#246"/>"##,
        200,
    );
    assert_eq!(drawing.layers.len(), 2);
    let path = &drawing.layers[1].path;
    assert_eq!(counts(path), (4, 0));
    for segment in &path.segments {
        if let Segment::Line(point) = segment {
            let is_near =
                |value: f64, edges: [f64; 2]| edges.iter().any(|edge| (value - edge).abs() < 0.03);
            assert!(is_near(point.x, [40.4, 140.4]), "{point:?}");
            assert!(is_near(point.y, [60.6, 140.6]), "{point:?}");
        }
    }
    assert!(off < 1.0, "{off}");
}

#[test]
fn a_rounded_square_is_lines_joined_by_curves() {
    let (drawing, off) = trace_of(
        r##"<rect x="10" y="10" width="80" height="60" rx="12" fill="#246"/>"##,
        250,
    );
    assert_eq!(counts(&drawing.layers[0].path), (4, 4));
    assert!(off < 1.5, "{off}");
}

/// Where colours meet nothing behind them shows, whoever draws the edge.
#[test]
fn colours_meet_without_a_gap() {
    let (drawing, off) = trace_of(
        r##"<rect width="100" height="100" fill="#fff"/><path d="M0 0H100L50 50z" fill="#e33"/><path d="M100 0V100L50 50z" fill="#3a3"/><path d="M100 100H0L50 50z" fill="#33e"/><path d="M0 100V0L50 50z" fill="#cc3"/><circle cx="50" cy="50" r="22" fill="#111"/>"##,
        180,
    );
    assert!(off < 6.0, "{off}");
    let made = drawn(&written(&drawing), 1000);
    let pixels = made.pixels.chunks_exact(4);
    let palest = pixels.map(|pixel| pixel[..3].iter().min().copied().unwrap_or(0));
    assert!(palest.max() < Some(150), "white shows between the colours");
}

#[test]
fn transparency_is_kept() {
    let (drawing, off) = trace_of(
        r##"<circle cx="40" cy="40" r="30" fill="#f00" fill-opacity=".5"/><rect x="45" y="20" width="12" height="70" fill="#222"/><circle cx="75" cy="75" r="15" fill="#06c"/><circle cx="75" cy="75" r="7" fill="#fff" fill-opacity="0"/>"##,
        200,
    );
    assert!(off < 2.5, "{off}");
    let alphas: Vec<u8> = drawing.layers.iter().map(|layer| layer.color[3]).collect();
    assert!(
        alphas.iter().any(|alpha| (120..=135).contains(alpha)),
        "{alphas:?}"
    );
    let made = drawn(&written(&drawing), 200);
    assert_eq!(made.pixels[3], 0);
}

/// The counter of a letter shows the background through a hole.
#[test]
fn a_ring_on_its_background_has_a_hole() {
    let (drawing, off) = trace_of(
        r##"<rect width="100" height="100" fill="#fff"/><circle cx="50" cy="50" r="36"/><circle cx="50" cy="50" r="24" fill="#fff"/>"##,
        200,
    );
    assert_eq!(drawing.layers.len(), 2);
    assert!(off < 5.0, "{off}");
}

/// Thinner than a pixel, and still one line.
#[test]
fn a_thin_line_stays_whole() {
    let (drawing, off) = trace_of(
        r##"<rect width="100" height="100" fill="#fff"/><path d="M10 20L90 63" stroke="#000" stroke-width=".45"/>"##,
        200,
    );
    assert_eq!(drawing.layers.len(), 2);
    let moves = drawing.layers[1].path.segments.iter();
    let moves = moves.filter(|segment| matches!(segment, Segment::Move(_)));
    assert_eq!(moves.count(), 1);
    assert!(off < 6.0, "{off}");
}

#[test]
fn colours_are_as_many_as_asked() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200"><rect width="200" height="200" fill="#fff"/><rect x="10" y="10" width="80" height="80" fill="#e00"/><rect x="110" y="10" width="80" height="80" fill="#a50"/><rect x="10" y="110" width="80" height="80" fill="#00e"/><rect x="110" y="110" width="80" height="80" fill="#0a0"/></svg>"##;
    let source = drawn(svg, 200);
    let mut tracer = tracer(&source);
    let mut colors = |colors: Colors| {
        let drawing = tracer
            .trace(&TraceOptions {
                colors,
                ..TraceOptions::default()
            })
            .expect("traces");
        let mut found: Vec<[u8; 4]> = drawing.layers.iter().map(|layer| layer.color).collect();
        found.sort_unstable();
        found.dedup();
        found
    };
    assert_eq!(colors(Colors::Auto).len(), 5);
    assert_eq!(colors(Colors::Count(4)).len(), 4);
    assert_eq!(colors(Colors::Count(2)).len(), 2);
    assert_eq!(colors(Colors::Count(64)).len(), 5);
    let two = colors(Colors::BlackAndWhite);
    assert_eq!(two, vec![[0, 0, 0, 255], [255, 255, 255, 255]]);
}

/// Black grows with the threshold.
#[test]
fn the_threshold_moves_the_edge() {
    let mut pixels = Vec::new();
    for _ in 0..64 {
        pixels.extend((0..128u32).map(|column| (column * 2) as u8));
    }
    let image = Image {
        width: 128,
        height: 64,
        color: ColorType::Gray,
        pixels,
    };
    let mut tracer = tracer(&image);
    let mut widths = Vec::new();
    for threshold in [40, 100, 200] {
        let drawing = tracer
            .trace(&TraceOptions {
                colors: Colors::BlackAndWhite,
                threshold: Threshold::At(threshold),
                ..TraceOptions::default()
            })
            .expect("traces");
        let made = drawn(&written(&drawing), 128);
        let row = &made.pixels[128 * 4 * 30..128 * 4 * 31];
        widths.push(row.chunks_exact(4).filter(|pixel| pixel[0] < 128).count());
    }
    assert_eq!(widths, vec![20, 50, 100]);
}

/// A run after others draws what a first one does, and one begun in the
/// middle of another replaces it.
#[test]
fn runs_do_not_depend_on_those_before() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="160" height="160"><circle cx="60" cy="70" r="50" fill="#e00"/><path d="M80 20L150 90 90 150z" fill="#08c"/><circle cx="100" cy="95" r="20" fill="#fc0"/></svg>"##;
    let source = drawn(svg, 160);
    let asked = [
        TraceOptions::default(),
        TraceOptions {
            smoothing: Some(90),
            ..TraceOptions::default()
        },
        TraceOptions {
            colors: Colors::BlackAndWhite,
            ..TraceOptions::default()
        },
        TraceOptions {
            colors: Colors::Count(2),
            corners: Some(0),
            ..TraceOptions::default()
        },
        TraceOptions {
            despeckle: Some(2000),
            ..TraceOptions::default()
        },
        TraceOptions::default(),
    ];
    let mut held = tracer(&source);
    for options in &asked {
        held.begin(&asked[1]);
        held.step();
        held.begin(&asked[2]);
        held.step();
        held.step();
        let again = written(&held.trace(options).expect("traces"));
        let alone = written(&tracer(&source).trace(options).expect("traces"));
        assert_eq!(again, alone, "{options:?}");
    }
}

/// Small pictures of few colours at random: every way pixels can meet.
#[test]
fn any_picture_is_traced() {
    let mut state = 7u32;
    let mut random = move |below: u32| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 16) % below
    };
    let colors: [[u8; 4]; 6] = [
        [255, 255, 255, 255],
        [0, 0, 0, 255],
        [0, 0, 0, 0],
        [220, 30, 30, 255],
        [40, 60, 200, 128],
        [128, 128, 128, 255],
    ];
    for round in 0..1500 {
        let (width, height) = (1 + random(14), 1 + random(14));
        let many = 1 + random(6);
        let mut pixels = Vec::new();
        for _ in 0..width * height {
            pixels.extend_from_slice(&colors[random(many) as usize]);
        }
        let image = Image {
            width,
            height,
            color: ColorType::Rgba,
            pixels,
        };
        let options = TraceOptions {
            shapes: Outline::Curves,
            colors: match round % 4 {
                0 => Colors::Count(2 + random(5) as u8),
                1 => Colors::BlackAndWhite,
                _ => Colors::Auto,
            },
            threshold: Threshold::Auto,
            smoothing: Some(random(101) as u8),
            corners: Some(random(101) as u8),
            despeckle: Some(random(5)),
        };
        let drawing = tracer(&image).trace(&options).expect("traces");
        for layer in &drawing.layers {
            let bounds = layer.path.control_bounds();
            assert!(bounds.is_finite(), "round {round}: {options:?}");
            let reach = f64::from(width.max(height)) + 8.0;
            let most = [bounds.left, bounds.top, bounds.right, bounds.bottom];
            assert!(
                most.iter().all(|side| side.abs() <= 2.0 * reach),
                "round {round}: {most:?}"
            );
        }
        let made = drawn(&written(&drawing), width);
        assert_eq!((made.width, made.height), (width, height));
    }
}

/// Noise is the worst there is: it ends, in bounds, and says so.
#[test]
fn noise_is_bounded_and_warned_of() {
    let mut state = 1u32;
    let mut pixels = Vec::new();
    for _ in 0..400 * 400 * 3 {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        pixels.push((state >> 24) as u8);
    }
    let image = Image {
        width: 400,
        height: 400,
        color: ColorType::Rgb,
        pixels,
    };
    let drawing = tracer(&image)
        .trace(&TraceOptions {
            colors: Colors::Count(64),
            despeckle: Some(0),
            ..TraceOptions::default()
        })
        .expect("traces");
    assert!(drawing.notes.is_photo);
    assert!(drawing.notes.despeckled.is_some());
    assert!(!drawing.notes.warnings().is_empty());
    assert!(written(&drawing).len() < 6_000_000);
}

#[test]
fn a_photo_is_warned_of_and_a_logo_is_not() {
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"><rect width="120" height="80" fill="#fff"/><circle cx="50" cy="40" r="30" fill="#c00"/></svg>"##;
    let (png, _) = convert(svg, "svg", "png", &ConvertOptions::default());
    let (made, told) = convert(&png, "png", "svg", &ConvertOptions::default());
    let made = String::from_utf8(made).expect("text");
    assert!(made.contains(r#"viewBox="0 0 120 80""#), "{made}");
    assert!(!made.contains("<image"));
    assert!(told.warnings.is_empty(), "{:?}", told.warnings);
}

/// A tracing is the whole of a plan or no part of it, PDF's pages are not
/// traced, and a drawing is not traced into itself.
#[test]
fn no_plan_goes_through_a_tracing() {
    let all = registry::all_formats();
    let options = PlanOptions::default();
    let mut traced = 0;
    for from in &all {
        for to in &all {
            let Ok(plan) = registry::plan(from, to, &options, false) else {
                continue;
            };
            let traces = plan.hops.iter().any(|hop| hop.to.id == "svg");
            if traces {
                assert_eq!(plan.hops.len(), 1, "{} -> {}", from.id, to.id);
                assert_eq!(to.id, "svg");
                traced += 1;
            }
        }
    }
    let readable = image::codecs()
        .filter(|(format, read, _)| read.is_some() && !matches!(format.id, "svg" | "pdf"))
        .count();
    assert_eq!(traced, readable);
    assert!(registry::plan(&formats::SVG, &formats::SVG, &options, true).is_err());
}

#[test]
fn options_are_checked() {
    let mut options = TraceOptions::default();
    for (name, value) in [
        ("colors", "1"),
        ("colors", "65"),
        ("colors", "many"),
        ("threshold", "256"),
        ("smoothing", "101"),
        ("corners", "-1"),
        ("despeckle", "10001"),
        ("sharpness", "5"),
    ] {
        assert!(options.set(name, value).is_none(), "{name}={value}");
    }
    assert_eq!(options, TraceOptions::default());
    assert!(options.set("threshold", "9").is_some());
    assert!(options.conflict().is_some());
    assert!(options.set("colors", "bw").is_some());
    assert!(options.conflict().is_none());
}

/// `body` drawn at `size`, saved as a JPEG, and, when `larger` is given,
/// enlarged that many times and saved again: a logo as people have it.
fn as_jpeg(body: &str, size: u32, quality: u8, larger: Option<u32>) -> Vec<u8> {
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect width="100" height="100" fill="#fff"/>{body}</svg>"##
    );
    let mut options = ConvertOptions {
        quality: Some(quality),
        ..ConvertOptions::default()
    };
    options.resize.width = Some(size);
    let (jpeg, _) = convert(svg.as_bytes(), "svg", "jpeg", &options);
    let Some(larger) = larger else {
        return jpeg;
    };
    options.resize.width = Some(size * larger);
    let (png, _) = convert(&jpeg, "jpeg", "png", &options);
    options.resize.width = None;
    convert(&png, "png", "jpeg", &options).0
}

fn traced_jpeg(jpeg: &[u8], colors: Colors) -> Drawing {
    let options = ConvertOptions::default();
    let mut told = Told::default();
    let mut context = Context::new(&mut told, &options);
    let format = image::reader_for("jpeg").expect("a reader");
    let mut tracer = image::open_tracer(format, jpeg, &mut context).expect("opens");
    tracer
        .trace(&TraceOptions {
            colors,
            ..TraceOptions::default()
        })
        .expect("traces")
}

const MASK: &str = r##"<path d="M10 15C30 20 40 30 50 31C60 30 70 20 90 15C93 40 89 60 75 75C65 86 55 90 50 94C45 90 35 86 25 75C11 60 7 40 10 15z" fill="#1b3a8f"/><path d="M25 47C32 44 40 47 44 56C36 58 29 55 25 47z" fill="#fff"/>"##;

const FACE: &str = r##"<g stroke="#000" stroke-width="2.4"><circle cx="50" cy="52" r="40" fill="#ffcf56"/><circle cx="50" cy="40" r="14" fill="#fff"/><path d="M28 65Q50 87 72 65Q50 72 28 65z" fill="#d62828"/></g>"##;

/// What compression leaves along an edge is no colour, at any quality,
/// with the colours at half the resolution (below 90) and without, as
/// saved and enlarged; an outline is one.
#[test]
fn a_jpeg_has_the_colours_it_was_drawn_in() {
    for quality in [50, 70, 85, 95] {
        for larger in [None, Some(3)] {
            for (body, size, count) in [(MASK, 200, 2), (FACE, 200, 4)] {
                let jpeg = as_jpeg(body, size, quality, larger);
                let drawing = traced_jpeg(&jpeg, Colors::Auto);
                let mut colors: Vec<[u8; 4]> =
                    drawing.layers.iter().map(|layer| layer.color).collect();
                colors.sort_unstable();
                colors.dedup();
                let what = format!("quality {quality}, enlarged {larger:?}: {colors:?}");
                assert_eq!(colors.len(), count, "{what}");
                assert!(drawing.nodes() < 260, "{} nodes, {what}", drawing.nodes());
            }
        }
    }
}

/// Fewer colours than asked are said to be, and why.
#[test]
fn colours_that_are_not_there_are_told() {
    let jpeg = as_jpeg(MASK, 300, 80, None);
    let drawing = traced_jpeg(&jpeg, Colors::Count(6));
    assert_eq!(drawing.notes.fewer_colors, Some((2, 6)));
    assert!(drawing.notes.warnings()[0].contains("2 colours, not the 6"));
    let drawing = traced_jpeg(&jpeg, Colors::Count(2));
    assert_eq!(drawing.notes.fewer_colors, None);
    assert!(drawing.notes.warnings().is_empty());
}

/// A sprite of 40 by 40 pixels, a ball and a hat in shades that change at
/// every pixel or two, with a small mark of a colour of its own.
fn sprite() -> Image {
    let mut pixels = Vec::new();
    for row in 0..40i32 {
        for column in 0..40i32 {
            let from_ball = (column - 20).pow(2) + (row - 24).pow(2);
            // A step of 17 a pixel, as a palette of 16 levels has.
            let shade = |base: i32, by: i32| (base + 17 * by).clamp(0, 255) as u8;
            let light = ((column - row) / 2).rem_euclid(7);
            let color = if (18..23).contains(&column) && (24..29).contains(&row) {
                [255, shade(170, light % 3), 51, 255]
            } else if from_ball < 130 {
                [0, shade(17, light % 2), shade(119, light), 255]
            } else if from_ball < 170 {
                [0, 0, shade(17, light % 3), 255]
            } else if row < 14 && row > 4 && (column - 20).abs() < row {
                [shade(136, light), shade(17, light % 3), 17, 255]
            } else {
                [0, 0, 0, 0]
            };
            pixels.extend_from_slice(&color);
        }
    }
    Image {
        width: 40,
        height: 40,
        color: ColorType::Rgba,
        pixels,
    }
}

/// Pixel art gives the colours asked for, a small mark's among them, and
/// round shapes rather than shards.
#[test]
fn pixel_art_keeps_its_colours() {
    let sprite = sprite();
    let mut tracer = tracer(&sprite);
    for count in [8, 12] {
        let drawing = tracer
            .trace(&TraceOptions {
                colors: Colors::Count(count),
                ..TraceOptions::default()
            })
            .expect("traces");
        let mut colors: Vec<[u8; 4]> = drawing.layers.iter().map(|layer| layer.color).collect();
        colors.sort_unstable();
        colors.dedup();
        assert!(
            colors.len() + 2 >= usize::from(count),
            "{count}: {colors:?}"
        );
        let is_mark = |color: &[u8; 4]| color[0] > 200 && color[1] > 130 && color[2] < 120;
        assert!(colors.iter().any(is_mark), "{count}: {colors:?}");
    }
    let drawing = tracer.trace(&TraceOptions::default()).expect("traces");
    assert!(drawing.notes.is_art);
    let warnings = drawing.notes.warnings();
    assert!(
        warnings.iter().any(|warning| warning.contains("small")),
        "{warnings:?}"
    );
}

/// A picture from a function of column and row.
fn painted(width: u32, height: u32, color: impl Fn(u32, u32) -> [u8; 4]) -> Image {
    let places = (0..height).flat_map(|row| (0..width).map(move |column| (column, row)));
    Image {
        width,
        height,
        color: ColorType::Rgba,
        pixels: places
            .flat_map(|(column, row)| color(column, row))
            .collect(),
    }
}

fn enlarged(image: &Image, size: u32) -> Image {
    painted(image.width * size, image.height * size, |column, row| {
        let at = 4 * ((row / size) * image.width + column / size) as usize;
        [0, 1, 2, 3].map(|part| image.pixels[at + part])
    })
}

const PIXELS: TraceOptions = TraceOptions {
    shapes: Outline::Pixels,
    colors: Colors::Auto,
    threshold: Threshold::Auto,
    smoothing: None,
    corners: None,
    despeckle: None,
};

/// Every pixel comes back in its own colour, see-through ones too, whatever
/// its neighbours are, and by the pixels it was made of when enlarged.
#[test]
fn pixels_come_back_as_they_were() {
    let mut state = 11u32;
    let mut random = move |below: u32| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 16) % below
    };
    let colors: [[u8; 4]; 7] = [
        [0, 0, 0, 0],
        [255, 255, 255, 255],
        [0, 0, 0, 255],
        [220, 30, 31, 255],
        [40, 60, 200, 128],
        [201, 100, 7, 3],
        [200, 101, 9, 3],
    ];
    for round in 0..300 {
        let (width, height) = (1 + random(12), 1 + random(12));
        let (first, many) = (random(2), 1 + random(6));
        let cells: Vec<[u8; 4]> = (0..width * height)
            .map(|_| colors[(first + random(many)) as usize])
            .collect();
        let small = painted(width, height, |column, row| {
            cells[(row * width + column) as usize]
        });
        for size in [1, 2, 5] {
            let picture = enlarged(&small, size);
            let drawing = tracer(&picture).trace(&PIXELS).expect("traces");
            let is_plain = cells.iter().all(|cell| *cell == cells[0]);
            let found = drawing.pixel_size.expect("a size");
            assert!(is_plain || found % size == 0, "round {round}: {found}");
            assert!(drawing.notes.warnings().is_empty());
            let back = drawn(&written(&drawing), picture.width);
            assert_eq!(back.pixels, picture.pixels, "round {round}, {size}");
            let mut fills: Vec<[u8; 4]> = drawing.layers.iter().map(|layer| layer.color).collect();
            fills.sort_unstable();
            let mut wanted: Vec<[u8; 4]> =
                cells.iter().filter(|cell| cell[3] > 0).copied().collect();
            wanted.sort_unstable();
            wanted.dedup();
            assert_eq!(fills, wanted, "round {round}");
        }
    }
}

/// Equal neighbours are one outline of corners only, a hole its own, and
/// squares that touch at a corner two.
#[test]
fn equal_pixels_are_joined() {
    let path = |picture: &Image| {
        let drawing = tracer(picture).trace(&PIXELS).expect("traces");
        String::from_utf8(written(&drawing)).expect("text")
    };
    let (ink, clear) = ([9, 9, 9, 255], [0; 4]);
    let ring = painted(4, 3, |column, row| {
        let is_hole = row == 1 && (column == 1 || column == 2);
        if is_hole { clear } else { ink }
    });
    let ring = path(&ring);
    assert!(
        ring.contains(r#"viewBox="0 0 4 3" shape-rendering="crispEdges""#),
        "{ring}"
    );
    assert!(
        ring.contains(r##"<path fill="#090909" d="m0 0h4v3H0zm1 2h2V1H1z"/>"##),
        "{ring}"
    );
    let apart = painted(16, 16, |column, row| {
        if (column < 8) == (row < 8) {
            ink
        } else {
            clear
        }
    });
    let apart = path(&apart);
    assert!(
        apart.contains(r#"width="16" height="16" viewBox="0 0 2 2""#),
        "{apart}"
    );
    assert!(apart.contains(r#"d="m0 0h1v1H0zm1 1h1v1H1z""#), "{apart}");
}

/// Saved as a JPEG, the pixels are found by their grid and are in as many
/// colours as before.
#[test]
fn enlarged_pixels_survive_a_jpeg() {
    let small = painted(20, 15, |column, row| {
        let away = (i64::from(column) - 9).pow(2) + (i64::from(row) - 7).pow(2);
        match away {
            0..5 => [250, 220, 60, 255],
            5..30 => [200, 40, 50, 255],
            _ if (column + row) % 5 == 0 => [30, 40, 110, 255],
            _ => [235, 240, 250, 255],
        }
    });
    for quality in [60, 90] {
        let options = ConvertOptions {
            quality: Some(quality),
            ..ConvertOptions::default()
        };
        let mut png = Vec::new();
        let large = enlarged(&small, 10);
        let mut told = Told::default();
        let mut context = Context::new(&mut told, &options);
        let (format, _) = image::writer_for("jpeg").expect("a writer");
        image::encode_pixels(
            &large.pixels,
            large.width,
            large.height,
            ColorType::Rgba,
            format,
            &mut png,
            &mut context,
        )
        .expect("encodes");
        let mut traced = ConvertOptions::default();
        traced.trace.shapes = Outline::Pixels;
        let (svg, told) = convert(&png, "jpeg", "svg", &traced);
        assert!(
            told.warnings[0].contains("enlarged 10 times"),
            "{:?}",
            told.warnings
        );
        let back = drawn(&svg, 20);
        assert_eq!((back.width, back.height), (20, 15));
        let off = back.pixels.iter().zip(&small.pixels);
        let off = off.map(|(one, other)| one.abs_diff(*other)).max();
        assert!(off <= Some(12), "{off:?} at quality {quality}");
        assert_eq!(String::from_utf8_lossy(&svg).matches("<path").count(), 4);
    }
}

/// A picture whose pixels are too many shapes is refused, one of many
/// pixels but few shapes drawn, though it is large and busy.
#[test]
fn pixels_past_the_limit_are_refused() {
    let noise = painted(700, 700, |column, row| {
        let mixed = (column * 7919 + row * 104_729).wrapping_mul(2_654_435_761);
        [
            (mixed >> 24) as u8,
            (mixed >> 16) as u8,
            (mixed >> 8) as u8,
            255,
        ]
    });
    let refused = tracer(&noise).trace(&PIXELS).expect_err("refuses");
    assert!(refused.to_string().contains("too much detail"));
    let checked = painted(300, 300, |column, row| {
        let is_dark = (column * 31 + row * 17) % 7 < 3;
        if is_dark {
            [10, 20, 30, 255]
        } else {
            [240, 230, 200, 255]
        }
    });
    let large = enlarged(&checked, 5);
    let drawing = tracer(&large).trace(&PIXELS).expect("traces");
    assert_eq!(drawing.pixel_size, Some(5));
    assert_eq!(drawn(&written(&drawing), 1500).pixels, large.pixels);
}

/// The pixels take no other option of the tracing.
#[test]
fn pixels_go_with_no_other_option() {
    for (name, value) in [("colors", "4"), ("smoothing", "20"), ("despeckle", "0")] {
        let mut options = TraceOptions::default();
        assert!(options.set("shapes", "pixels").is_some());
        assert_eq!(options.conflict(), None);
        assert!(options.set(name, value).is_some());
        assert!(
            options
                .conflict()
                .is_some_and(|why| why.contains("--shapes pixels"))
        );
    }
    assert!(TraceOptions::default().set("shapes", "squares").is_none());
}

/// A page of 480 by 360 with pen lines three pixels wide, a solid black
/// square and a ring, its paper grained, under `light`; and its ink.
fn page(light: impl Fn(f32, f32) -> f32) -> (Image, Vec<bool>) {
    let is_ink = |column: u32, row: u32| {
        let line = 40 + (column / 7 % 5) * 2;
        let is_line = row < 160 && (row + 100 - line) % 40 < 3 && (30..450).contains(&column);
        let is_square = (40..180).contains(&column) && (190..330).contains(&row);
        let away = (column as f32 - 330.0).hypot(row as f32 - 260.0);
        is_line || is_square || (50.0..70.0).contains(&away)
    };
    let mut state = 5u32;
    let mut pixels = Vec::new();
    let mut ink = Vec::new();
    for row in 0..360u32 {
        for column in 0..480u32 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let grain = 1.0 + 0.06 * ((state >> 16) as f32 / 65_536.0 - 0.5);
            let is_dark = is_ink(column, row);
            let paper = if is_dark { 0.17 } else { 0.93 };
            let light = light(column as f32 / 480.0, row as f32 / 360.0);
            pixels.push((255.0 * paper * grain * light) as u8);
            ink.push(is_dark);
        }
    }
    let image = Image {
        width: 480,
        height: 360,
        color: ColorType::Gray,
        pixels,
    };
    (image, ink)
}

/// How many pixels are not as `ink` says, but for those beside an edge.
fn wrong(drawing: &Drawing, ink: &[bool]) -> usize {
    let made = drawn(&written(drawing), 480);
    let is_plain = |at: usize| {
        let near = [
            at - 481,
            at - 480,
            at - 479,
            at - 1,
            at + 1,
            at + 479,
            at + 480,
            at + 481,
        ];
        near.iter().all(|other| ink[*other] == ink[at])
    };
    let inside = (0..ink.len()).filter(|at| (1..359).contains(&(at / 480)) && at % 480 > 0);
    let wrong = inside.filter(|at| (made.pixels[4 * at] < 128) != ink[*at] && is_plain(*at));
    wrong.count()
}

/// A shadow, soft or hard, a fall of the light, or both, take nothing from
/// a page and add nothing: its lines are there, its solid shapes are solid,
/// and its paper is clean. One threshold drew the shadow black.
#[test]
fn a_page_in_shadow_is_ink_and_paper() {
    let soft = |across: f32, down: f32| {
        let into = ((across + 0.3 * down - 0.6) / 0.08).clamp(0.0, 1.0);
        1.0 - 0.52 * into
    };
    let hard = |across: f32, down: f32| if across + 0.3 * down > 0.6 { 0.48 } else { 1.0 };
    let falling = |across: f32, _: f32| 1.0 - 0.5 * across;
    let both = |across: f32, down: f32| soft(across, down) * falling(across, down);
    let lights: [&dyn Fn(f32, f32) -> f32; 4] = [&soft, &hard, &falling, &both];
    for (place, light) in lights.iter().enumerate() {
        let (image, ink) = page(light);
        let mut tracer = tracer(&image);
        for threshold in [Threshold::Auto, Threshold::Local] {
            let drawing = tracer
                .trace(&TraceOptions {
                    colors: Colors::BlackAndWhite,
                    threshold,
                    ..TraceOptions::default()
                })
                .expect("traces");
            let wrong = wrong(&drawing, &ink);
            assert!(wrong < 20, "light {place}, {threshold:?}: {wrong}");
            let outlines = drawing.layers.iter().flat_map(|layer| &layer.path.segments);
            let outlines = outlines.filter(|segment| matches!(segment, Segment::Move(_)));
            // Thirteen strokes in each of four lines, the square and the ring.
            let count = outlines.count();
            assert!(count < 65, "light {place}, {threshold:?}: {count}");
        }
    }
}
