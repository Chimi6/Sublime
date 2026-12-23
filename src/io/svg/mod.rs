//! SVG drawn into pixels. The file is parsed into elements with their CSS
//! cascaded (`document`, `css`), walked into a display list in device
//! space (`scene`, with `shapes`, `text`, `servers`, `filter` and
//! `picture` for what the elements are), and drawn a band of rows at a
//! time into a row sink by `crate::draw`, which knows nothing of SVG.
//!
//! Nothing a file names is opened or fetched: pictures and fonts count
//! only when the file holds them (`data:` URLs), and scripts do not run.
//! What is left out or drawn otherwise is counted in the notes by name
//! (`DOCS/formats/svg.md` lists it all).

pub mod css;
pub mod document;
pub mod filter;
pub mod fonts;
pub mod picture;
pub mod scene;
pub mod servers;
pub mod shapes;
pub mod style;
pub mod text;
pub mod values;
pub mod write;

use std::borrow::Cow;
use std::cell::RefCell;
use std::io::Read;
use std::sync::Arc;

use crate::draw::compose::{self, DrawError};
use crate::image::size::ResizeOptions;
use crate::io::font::Font;
use crate::io::png::{PngError, RowSink, RowsError};

pub use scene::Notes as SvgNotes;

/// The largest SVG read, once inflated.
const MAX_TEXT: usize = 256 << 20;

/// What the drawing needs besides the file.
pub struct SvgOptions<'a> {
    /// The size to draw at; its own when nothing is asked.
    pub resize: &'a ResizeOptions,
    /// Reads a raster picture of at most so many pixels.
    pub decode: scene::Decoder<'a>,
    /// Fonts to set text in, before the machine's.
    pub fonts: Vec<Arc<Font>>,
    /// Whether the machine's fonts are looked through too.
    pub installed_fonts: bool,
}

fn fail<T>(message: impl Into<String>) -> Result<T, RowsError> {
    Err(RowsError::Png(PngError(message.into())))
}

/// Draws the SVG (or gzip-compressed SVGZ) read from `input` into `sink`
/// as RGBA rows, and says what it could not draw.
pub fn read_svg_rows(
    input: &mut dyn Read,
    sink: &mut dyn RowSink,
    options: SvgOptions<'_>,
) -> Result<SvgNotes, RowsError> {
    let mut bytes = Vec::new();
    input
        .take(MAX_TEXT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(RowsError::Io)?;
    if bytes.len() > MAX_TEXT {
        return fail("the SVG is larger than the 256 MB read");
    }
    match draw(&bytes, sink, options) {
        Ok(notes) => Ok(notes),
        Err(Failure::Drawing(message)) => fail(message),
        Err(Failure::Io(error)) => Err(RowsError::Io(error)),
    }
}

enum Failure {
    Drawing(String),
    Io(std::io::Error),
}

impl From<String> for Failure {
    fn from(message: String) -> Failure {
        Failure::Drawing(message)
    }
}

fn draw(
    bytes: &[u8],
    sink: &mut dyn RowSink,
    options: SvgOptions<'_>,
) -> Result<SvgNotes, Failure> {
    let bytes = inflated(bytes)?;
    let (text, is_guess) = decoded(&bytes);
    let text = document::expand_entities(&text).map_err(|error| error.0.to_string())?;
    let document = document::Document::parse(&text).map_err(|error| error.0.to_string())?;
    let mut book = fonts::FontBook::new(options.fonts, options.installed_fonts);
    let unused = book.embed(&document.font_faces);
    let ledger = RefCell::new(scene::Ledger::new(scene::own_work(&document)));
    let sources = scene::Sources {
        ledger: &ledger,
        decode: options.decode,
        fonts: &RefCell::new(book),
        depth: 0,
    };
    let mut scene = scene::build(&document, options.resize, sources)?;
    if is_guess {
        scene
            .notes
            .add("text in the encoding the file declares is read as Latin-1");
    }
    if unused > 0 {
        scene
            .notes
            .add("a font the file links to, or embeds as WOFF2, is not read");
    }
    let (budget, floats) = (ledger.borrow().draw, ledger.borrow().floats());
    compose::render(
        &scene.items,
        (scene.width, scene.height),
        budget,
        floats,
        sink,
    )
    .map_err(|error| match error {
        DrawError::Io(error) => Failure::Io(error),
        DrawError::TooMuch => Failure::Drawing(scene::TOO_MUCH.to_string()),
    })?;
    Ok(scene.notes)
}

/// The file's text: UTF-8, UTF-16 with its mark, or, in a file that
/// declares another encoding, Latin-1; and whether that is only a guess.
fn decoded(bytes: &[u8]) -> (Cow<'_, str>, bool) {
    let wide = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units = rest.chunks_exact(2).map(|pair| unit([pair[0], pair[1]]));
        let text = char::decode_utf16(units)
            .map(|char| char.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect::<String>();
        (Cow::Owned(text), false)
    };
    if let Some(rest) = bytes.strip_prefix(b"\xFF\xFE") {
        return wide(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(b"\xFE\xFF") {
        return wide(rest, u16::from_be_bytes);
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    if let Ok(text) = std::str::from_utf8(bytes) {
        return (Cow::Borrowed(text), false);
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(200)]);
    let declaration = head.split("?>").next().unwrap_or("").to_ascii_lowercase();
    if declaration.contains("utf-8") || !declaration.contains("encoding") {
        return (String::from_utf8_lossy(bytes), false);
    }
    let is_latin = declaration.contains("8859-1\"") || declaration.contains("8859-1'");
    let text = bytes.iter().map(|byte| char::from(*byte)).collect();
    (Cow::Owned(text), !is_latin)
}

/// The bytes, inflated when they are gzip's (an SVGZ).
fn inflated(bytes: &[u8]) -> Result<Cow<'_, [u8]>, String> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return Ok(Cow::Borrowed(bytes));
    }
    gunzip(bytes)
        .map(Cow::Owned)
        .ok_or_else(|| "the SVGZ file's compressed data is damaged or too large".to_string())
}

/// The data of a gzip member (RFC 1952): its header skipped, its deflate
/// stream inflated.
fn gunzip(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 18 || bytes[2] != 8 {
        return None;
    }
    let flags = bytes[3];
    let mut at = 10;
    if flags & 0x04 != 0 {
        let extra = usize::from(u16::from_le_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]));
        at += 2 + extra;
    }
    for flag in [0x08, 0x10] {
        if flags & flag != 0 {
            let end = bytes.get(at..)?.iter().position(|byte| *byte == 0)?;
            at += end + 1;
        }
    }
    if flags & 0x02 != 0 {
        at += 2;
    }
    let mut out = Vec::new();
    crate::io::deflate::inflate::inflate(bytes.get(at..)?, &mut out, MAX_TEXT).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::ColorType;

    struct Pixels {
        width: u32,
        color: ColorType,
        rows: Vec<Vec<u8>>,
    }

    impl RowSink for Pixels {
        fn start(&mut self, width: u32, _height: u32, color: ColorType) -> std::io::Result<()> {
            self.width = width;
            self.color = color;
            Ok(())
        }
        fn row(&mut self, pixels: &[u8]) -> std::io::Result<()> {
            self.rows.push(pixels.to_vec());
            Ok(())
        }
    }

    fn options(resize: &ResizeOptions) -> SvgOptions<'_> {
        SvgOptions {
            resize,
            decode: &|_, _| Ok(None),
            fonts: Vec::new(),
            installed_fonts: false,
        }
    }

    fn draw(svg: &str, width: Option<u32>) -> Pixels {
        let resize = ResizeOptions {
            width,
            ..Default::default()
        };
        let mut sink = Pixels {
            width: 0,
            color: ColorType::Gray,
            rows: Vec::new(),
        };
        read_svg_rows(&mut svg.as_bytes(), &mut sink, options(&resize)).expect("draws");
        sink
    }

    fn pixel(pixels: &Pixels, x: usize, y: usize) -> [u8; 4] {
        let row = &pixels.rows[y];
        [row[x * 4], row[x * 4 + 1], row[x * 4 + 2], row[x * 4 + 3]]
    }

    #[test]
    fn a_rectangle_fills_its_pixels_and_leaves_the_rest_clear() {
        let pixels = draw(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect x="2" y="2" width="4" height="4" fill="#ff0000"/></svg>"##,
            None,
        );
        assert_eq!(pixels.width, 10);
        assert_eq!(pixels.rows.len(), 10);
        assert_eq!(pixels.color, ColorType::Rgba);
        assert_eq!(pixel(&pixels, 3, 3), [255, 0, 0, 255]);
        assert_eq!(pixel(&pixels, 0, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(&pixels, 6, 6), [0, 0, 0, 0]);
    }

    #[test]
    fn the_view_box_scales_to_the_requested_width() {
        let pixels = draw(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 5"><rect width="5" height="5" fill="blue"/></svg>"##,
            Some(100),
        );
        assert_eq!(pixels.width, 100);
        assert_eq!(pixels.rows.len(), 50);
        assert_eq!(pixel(&pixels, 25, 25), [0, 0, 255, 255]);
        assert_eq!(pixel(&pixels, 75, 25)[3], 0);
    }

    #[test]
    fn clip_paths_cut_and_opacity_fades() {
        let pixels = draw(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
              <clipPath id="c"><rect width="5" height="10"/></clipPath>
              <rect width="10" height="10" fill="#000" clip-path="url(#c)" opacity="0.5"/></svg>"##,
            None,
        );
        assert_eq!(pixel(&pixels, 2, 5), [0, 0, 0, 128]);
        assert_eq!(pixel(&pixels, 7, 5), [0, 0, 0, 0]);
    }

    #[test]
    fn a_stroke_straddles_its_line() {
        let pixels = draw(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><line x1="0" y1="5" x2="10" y2="5" stroke="lime" stroke-width="2"/></svg>"##,
            None,
        );
        assert_eq!(pixel(&pixels, 5, 4), [0, 255, 0, 255]);
        assert_eq!(pixel(&pixels, 5, 5), [0, 255, 0, 255]);
        assert_eq!(pixel(&pixels, 5, 3)[3], 0);
        assert_eq!(pixel(&pixels, 5, 6)[3], 0);
    }

    #[test]
    fn use_and_css_classes_are_followed() {
        let pixels = draw(
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="10" height="10">
              <style>.a{fill:#00f}</style><defs><rect id="r" class="a" width="2" height="2"/></defs>
              <use xlink:href="#r" x="4" y="4"/></svg>"##,
            None,
        );
        assert_eq!(pixel(&pixels, 5, 5), [0, 0, 255, 255]);
        assert_eq!(pixel(&pixels, 1, 1)[3], 0);
    }

    /// Why a 1024 by 1024 drawing of `content` is refused.
    fn refusal(content: &str) -> String {
        let mut sink = Pixels {
            width: 0,
            color: ColorType::Gray,
            rows: Vec::new(),
        };
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024">{content}</svg>"##
        );
        let resize = ResizeOptions::default();
        match read_svg_rows(&mut svg.as_bytes(), &mut sink, options(&resize)) {
            Err(RowsError::Png(error)) => error.0,
            Err(RowsError::Io(error)) => error.to_string(),
            Ok(_) => "drawn".to_string(),
        }
    }

    #[test]
    fn work_without_end_is_an_error_and_not_half_a_drawing() {
        // Refused before any of it is worked out.
        let blurs = r##"<feGaussianBlur stdDeviation="9"/>"##.repeat(250);
        let filter = format!(
            r##"<filter id="f">{blurs}</filter><rect width="1024" height="1024" filter="url(#f)"/>"##
        );
        assert_eq!(refusal(&filter), scene::TOO_MUCH);
        let elements = "<g/>".repeat(crate::limits::DRAW_ELEMENTS);
        assert!(refusal(&elements).contains("250,000 elements"));
    }

    #[test]
    fn a_filter_result_nothing_reads_costs_nothing() {
        let unread = r##"<feTurbulence baseFrequency=".3" numOctaves="9"/>"##.repeat(200);
        let filter = format!(r##"<filter id="f">{unread}<feFlood/></filter>"##);
        let rect = r##"<rect width="512" height="512" filter="url(#f)"/>"##;
        assert_eq!(refusal(&format!("{filter}{rect}")), "drawn");
    }

    /// Rows of a drawing 600 wide, on canvases high enough to need parts.
    fn drawn(content: &str, height: usize) -> Vec<Vec<u8>> {
        let mut sink = Pixels {
            width: 0,
            color: ColorType::Gray,
            rows: Vec::new(),
        };
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="600" height="{height}">{content}</svg>"##
        );
        let resize = ResizeOptions::default();
        read_svg_rows(&mut svg.as_bytes(), &mut sink, options(&resize)).expect("draws");
        sink.rows
    }

    #[test]
    fn a_filter_worked_out_in_parts_has_no_seams() {
        // Too tall to hold whole; what repeats down it must repeat.
        let filter = r##"<filter id="f" x="0" y="0" width="1" height="1"><feDropShadow dx="3" dy="4" stdDeviation="3"/></filter>"##;
        let bars: String = (0..80)
            .map(|at| {
                format!(
                    r##"<rect x="20" y="{}" width="500" height="40" fill="red"/>"##,
                    at * 100 + 30
                )
            })
            .collect();
        let rows = drawn(
            &format!(r##"{filter}<g filter="url(#f)">{bars}</g>"##),
            8000,
        );
        for (at, row) in rows.iter().enumerate().take(7900).skip(100) {
            let first = &rows[100 + at % 100];
            let is_same = row.iter().zip(first).all(|(a, b)| a.abs_diff(*b) <= 1);
            assert!(is_same, "row {at}");
        }
    }

    #[test]
    fn a_page_that_is_not_svg_is_refused() {
        let mut sink = Pixels {
            width: 0,
            color: ColorType::Gray,
            rows: Vec::new(),
        };
        let resize = ResizeOptions::default();
        let page = &mut "<html></html>".as_bytes();
        assert!(read_svg_rows(page, &mut sink, options(&resize)).is_err());
    }
}
