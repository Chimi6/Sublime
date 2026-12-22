//! SVG -> PNG against the `resvg` crate (its own `tiny-skia` rasterizer
//! and PNG encoder), with the machine's fonts for both. The inputs are
//! generated here: a dense drawing of curves, and a page of cards with
//! shadows and text.

use std::fs;
use std::io::Write;

pub fn run(mode: &str, args: &[String]) -> Result<(), String> {
    match (mode, args) {
        ("crates", [input, output]) => render_with_resvg(input, output),
        ("crates-list", [list, output_dir]) => render_list(list, output_dir),
        ("gen-dense", [shapes, output]) => generate_dense(shapes, output),
        ("gen-cards", [cards, output]) => generate_cards(cards, output),
        _ => Err("svg-png modes: crates <in.svg> <out.png>, crates-list <list> <out-dir>, gen-dense <shapes> <out.svg>, gen-cards <cards> <out.svg>".to_string()),
    }
}

fn render_with_resvg(input: &str, output: &str) -> Result<(), String> {
    let data = fs::read(input).map_err(|error| error.to_string())?;
    let mut options = resvg::usvg::Options::default();
    // As ours does, look for fonts only when there is text to set.
    if data.windows(5).any(|window| window == b"<text") {
        options.fontdb_mut().load_system_fonts();
    }
    let tree = resvg::usvg::Tree::from_data(&data, &options).map_err(|error| error.to_string())?;
    let size = tree.size().to_int_size();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size.width(), size.height())
        .ok_or_else(|| "empty image".to_string())?;
    resvg::render(&tree, resvg::tiny_skia::Transform::default(), &mut pixmap.as_mut());
    let png = pixmap.encode_png().map_err(|error| error.to_string())?;
    fs::write(output, png).map_err(|error| error.to_string())
}

/// Every file named in `list` (one path a line), one after another in
/// this process, each written to `output_dir` as `<index>.png`.
fn render_list(list: &str, output_dir: &str) -> Result<(), String> {
    let text = fs::read_to_string(list).map_err(|error| error.to_string())?;
    for (index, path) in text.lines().filter(|line| !line.is_empty()).enumerate() {
        let output = format!("{output_dir}/{index}.png");
        render_with_resvg(path, &output).map_err(|error| format!("{path}: {error}"))?;
    }
    Ok(())
}

/// A deterministic drawing of `shapes` curved shapes over 2000 by 2000:
/// fills of colour and of linear and radial gradients, strokes of several
/// widths, joins, and dashes, and every twentieth shape in a group with an
/// opacity or a clip, the mix of a busy illustration or map.
fn generate_dense(shapes: &str, output: &str) -> Result<(), String> {
    let count: usize = shapes.parse().map_err(|_| "shapes must be a number".to_string())?;
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = move || -> f64 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut svg = String::with_capacity(count * 220);
    svg.push_str(r#"<svg xmlns="http://www.w3.org/2000/svg" width="2000" height="2000" viewBox="0 0 1000 1000"><defs>"#);
    for index in 0..16 {
        let hue = index * 22;
        svg.push_str(&format!(
            r#"<linearGradient id="l{index}" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="hsl({hue},70%,45%)"/><stop offset="1" stop-color="hsl({},70%,65%)" stop-opacity="0.8"/></linearGradient>"#,
            (hue + 120) % 360
        ));
        svg.push_str(&format!(
            r#"<radialGradient id="r{index}" cx="0.4" cy="0.4" r="0.6"><stop offset="0" stop-color="hsl({hue},80%,70%)"/><stop offset="1" stop-color="hsl({},60%,30%)"/></radialGradient>"#,
            (hue + 60) % 360
        ));
    }
    svg.push_str(r#"<clipPath id="c"><circle cx="500" cy="500" r="420"/></clipPath></defs>"#);
    for index in 0..count {
        let x = next() * 1000.0;
        let y = next() * 1000.0;
        let size = 8.0 + next() * 60.0;
        let mut d = format!("M{x:.1} {y:.1}");
        for _ in 0..4 {
            let control = |next: &mut dyn FnMut() -> f64, base: f64| base + (next() - 0.5) * size * 2.0;
            let (c1x, c1y) = (control(&mut next, x), control(&mut next, y));
            let (c2x, c2y) = (control(&mut next, x), control(&mut next, y));
            let (ex, ey) = (control(&mut next, x), control(&mut next, y));
            d.push_str(&format!(" C{c1x:.1} {c1y:.1} {c2x:.1} {c2y:.1} {ex:.1} {ey:.1}"));
        }
        d.push('Z');
        let fill = match index % 3 {
            0 => format!("hsl({},65%,55%)", (index * 37) % 360),
            1 => format!("url(#l{})", index % 16),
            _ => format!("url(#r{})", index % 16),
        };
        let stroke = match index % 4 {
            0 => String::new(),
            1 => format!(r##" stroke="#203040" stroke-width="{:.1}""##, 0.5 + next() * 3.0),
            2 => format!(r##" stroke="#304060" stroke-width="{:.1}" stroke-linejoin="round""##, 1.0 + next() * 4.0),
            _ => r##" stroke="#506070" stroke-width="1.5" stroke-dasharray="6 3""##.to_string(),
        };
        let shape = format!(r#"<path d="{d}" fill="{fill}"{stroke} fill-rule="evenodd"/>"#);
        match index % 40 {
            0 => svg.push_str(&format!(r#"<g opacity="0.6">{shape}</g>"#)),
            20 => svg.push_str(&format!(r#"<g clip-path="url(#c)">{shape}</g>"#)),
            _ => svg.push_str(&shape),
        }
    }
    svg.push_str("</svg>\n");
    let mut file = fs::File::create(output).map_err(|error| error.to_string())?;
    file.write_all(svg.as_bytes()).map_err(|error| error.to_string())
}

/// A page of `cards`, forty to a screen of 1600 by 1200: each a rounded
/// rectangle with a blurred shadow, a gradient band, and three lines of
/// text, what a design tool exports.
fn generate_cards(cards: &str, output: &str) -> Result<(), String> {
    let count: usize = cards.parse().map_err(|_| "cards must be a number".to_string())?;
    let rows = count.div_ceil(8);
    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="1600" height="{}"><defs><filter id="s" x="-20%" y="-20%" width="140%" height="150%"><feDropShadow dx="0" dy="6" stdDeviation="8" flood-opacity="0.35"/></filter><linearGradient id="g"><stop stop-color="#4060ff"/><stop offset="1" stop-color="#a040ff"/></linearGradient></defs><rect width="100%" height="100%" fill="#f4f5f8"/>"##,
        rows * 240
    );
    for index in 0..count {
        let (x, y) = (index % 8 * 200 + 15, index / 8 * 240 + 15);
        svg.push_str(&format!(
            r##"<g transform="translate({x} {y})"><rect width="170" height="205" rx="12" fill="#fff" filter="url(#s)"/><path d="M0 12a12 12 0 0 1 12-12h146a12 12 0 0 1 12 12v58H0z" fill="url(#g)"/><g font-family="sans-serif"><text x="12" y="100" font-size="17" font-weight="bold">Card {index}</text><text x="12" y="126" font-size="12" fill="#667">Total of {} orders</text><text x="158" y="186" font-size="22" text-anchor="end">{}%</text></g></g>"##,
            index * 37 % 991,
            index * 13 % 101,
        ));
    }
    svg.push_str("</svg>\n");
    fs::write(output, svg).map_err(|error| error.to_string())
}
