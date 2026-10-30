//! SVG drawn into pixels. The file is parsed into elements with their
//! CSS cascaded (`document`), walked into a display list of anti-aliased
//! fills, pictures, and composited groups in device space (`scene`), and
//! drawn a band of rows at a time into a row sink (`compose`).
//!
//! What is drawn: paths and the basic shapes; fills and strokes (width,
//! caps, joins, miter limit, dashes) with the nonzero and even-odd rules;
//! solid colours, `currentColor`, and linear and radial gradients (focal
//! point, spread, units, transforms, `href` templates); opacity on
//! elements, fills, and strokes; clip paths and masks (luminance and
//! alpha, either units); `use`, `symbol`, nested `svg` and its view box;
//! `switch`; embedded raster pictures (`data:` URLs); the `<style>`
//! sheet and `style` attributes. What is not: text, filters, patterns,
//! markers, and pictures by external reference; each is counted in the
//! notes so the conversion can say so.

pub mod blend;
pub mod compose;
pub mod css;
pub mod document;
pub mod geom;
pub mod paint;
pub mod raster;
pub mod scene;
pub mod shape;
pub mod stroke;
pub mod values;

use std::io::Read;

use crate::image::Image;
use crate::io::png::{PngError, RowSink, RowsError};

pub use scene::Notes as SvgNotes;

/// What the drawing needs besides the file: the width to draw it at
/// (its own size when `None`) and a decoder for embedded pictures.
pub struct SvgOptions<'a> {
    pub width: Option<u32>,
    pub decode: &'a dyn Fn(&[u8]) -> Option<Image>,
    /// The folder the SVG is in: pictures it names by file are read from
    /// there or below. `None` reads none (standard input, the browser).
    pub base: Option<&'a std::path::Path>,
}

fn fail<T>(message: impl Into<String>) -> Result<T, RowsError> {
    Err(RowsError::Png(PngError(message.into())))
}

/// Draws the SVG (or gzip-compressed SVGZ) read from `input` into `sink`
/// as RGBA rows, and says what it could not draw.
pub fn read_svg_rows(
    input: &mut dyn Read,
    sink: &mut dyn RowSink,
    options: &SvgOptions<'_>,
) -> Result<SvgNotes, RowsError> {
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes).map_err(RowsError::Io)?;
    if bytes.starts_with(&[0x1f, 0x8b]) {
        bytes = match gunzip(&bytes) {
            Some(inflated) => inflated,
            None => return fail("the SVGZ file's compressed data is damaged"),
        };
    }
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => std::borrow::Cow::Borrowed(text),
        Err(_) => String::from_utf8_lossy(&bytes),
    };
    let text = text.trim_start_matches('\u{feff}');
    let Some(document) = document::Document::parse(text) else {
        return fail("not an SVG image: there is no <svg> root element");
    };
    let sources = scene::Sources {
        decode: options.decode,
        base: options.base,
        depth: 0,
    };
    let scene = match scene::build(&document, options.width, sources) {
        Ok(scene) => scene,
        Err(scene::SceneError::Size(message)) => return fail(message),
    };
    compose::render(&scene, sink).map_err(RowsError::Io)?;
    Ok(scene.notes)
}

/// The data of a gzip member (RFC 1952): its header skipped, its deflate
/// stream inflated.
pub(crate) fn gunzip(bytes: &[u8]) -> Option<Vec<u8>> {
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
    // An SVG of more than 256 MB is refused rather than inflated.
    crate::io::deflate::inflate::inflate(bytes.get(at..)?, &mut out, 256 << 20).ok()?;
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

    fn draw(svg: &str, width: Option<u32>) -> Pixels {
        let mut sink = Pixels {
            width: 0,
            color: ColorType::Gray,
            rows: Vec::new(),
        };
        let decode = |_: &[u8]| None;
        let options = SvgOptions {
            width,
            decode: &decode,
            base: None,
        };
        read_svg_rows(&mut svg.as_bytes(), &mut sink, &options).expect("draws");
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

    #[test]
    fn a_page_that_is_not_svg_is_refused() {
        let mut sink = Pixels {
            width: 0,
            color: ColorType::Gray,
            rows: Vec::new(),
        };
        let decode = |_: &[u8]| None;
        let options = SvgOptions {
            width: None,
            decode: &decode,
            base: None,
        };
        assert!(read_svg_rows(&mut "<html></html>".as_bytes(), &mut sink, &options).is_err());
    }
}
