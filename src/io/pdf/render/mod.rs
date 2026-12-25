//! Pages drawn as pictures. A page's content is run into a display list
//! (`interpret`, with `pattern`, `shading`, `picture` and `annotation`
//! for what it holds), in the outlines of its fonts (`glyphs`,
//! `stand_in`) and in sRGB (`color`, `icc`, `function`), and drawn a band
//! of rows at a time by `crate::draw`, the same that draws SVG.
//!
//! `OpenPdf` keeps a file open, so that pages can be drawn one after
//! another, or one again at another size, without reading it anew;
//! `PageDrawing` is one page under way, which can be dropped at any band.
//! What is left out or drawn otherwise is named in the notes
//! (`DOCS/formats/pdf.md` lists it all).

pub mod annotation;
pub mod color;
pub mod function;
pub mod glyphs;
pub mod icc;
pub mod interpret;
pub mod layers;
pub mod pattern;
pub mod picture;
pub mod scale;
pub mod shading;
mod sole;
pub mod stand_in;

use std::io;
use std::sync::Arc;

use crate::draw::compose::{Bands, DrawError};
use crate::draw::geom::{Rect, Transform};
use crate::draw::list::Item;
use crate::image::ColorType;
use crate::image::size::ResizeOptions;
use crate::io::font::Font;
use crate::io::orient::Oriented;
use crate::io::pdf::PdfError;
use crate::io::pdf::document::{Document, Index, Page};
use crate::io::pdf::filter;
use crate::io::pdf::object::Object;
use crate::io::pdf::reader::PdfNotes;
use crate::io::png::{PngError, RowSink, RowsError};
use crate::limits::{self, Dimensions};
use function::numbers;
use interpret::{Painter, Resources, Sources, State};
use layers::Layers;
use stand_in::StandIns;

pub use interpret::Notes;
pub use sole::OnlyPicture;

/// The dots an inch a page is drawn at when nothing else is asked.
pub const DEFAULT_DPI: f64 = 150.0;

/// The most pixels a page is drawn at.
const MOST_PIXELS: u64 = 400_000_000;

fn fail(message: impl Into<String>) -> PdfError {
    PdfError(message.into())
}

/// How large a page is drawn.
#[derive(Debug, Clone, Default)]
pub struct PageSize {
    /// Dots an inch; 150 when neither this nor a size is asked.
    pub dpi: Option<f64>,
    /// A size in pixels, or a factor on the size the dots an inch give.
    pub resize: ResizeOptions,
}

/// An open PDF: read once, its pages drawn as they are asked for.
pub struct OpenPdf<B> {
    bytes: B,
    /// Its cross-references, put down between calls.
    index: Option<Index>,
    pages: Vec<Page>,
    sources: Sources,
    layers: Layers,
}

/// A page's box and turn, as it is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Sheet {
    area: Rect,
    /// Quarter turns clockwise.
    turns: u8,
    /// How many points one of its units is.
    unit: f64,
}

impl Sheet {
    /// Its width and height in points, turned.
    fn size(&self) -> (f64, f64) {
        let (wide, high) = (
            self.area.width() * self.unit,
            self.area.height() * self.unit,
        );
        if self.turns % 2 == 1 {
            (high, wide)
        } else {
            (wide, high)
        }
    }

    /// From the page's space to a device of `width` by `height` pixels.
    fn to_device(self, width: f64, height: f64) -> Transform {
        let area = self.area;
        let (wide, high) = (area.width(), area.height());
        let from_corner = Transform::translate(-area.left, -area.top);
        // The unit square, y up, onto the device, y down, turned.
        let (w, h) = (width, height);
        let turned = match self.turns {
            1 => Transform::new(0.0, h, w, 0.0, 0.0, 0.0),
            2 => Transform::new(-w, 0.0, 0.0, h, w, 0.0),
            3 => Transform::new(0.0, -h, -w, 0.0, w, h),
            _ => Transform::new(w, 0.0, 0.0, -h, 0.0, h),
        };
        turned
            .then(&Transform::scale(1.0 / wide, 1.0 / high))
            .then(&from_corner)
    }
}

/// A box of four numbers, whichever corners they are.
fn box_of(document: &Document<'_>, object: Option<&Object>) -> Option<Rect> {
    let [x0, y0, x1, y1] = numbers(document, object)[..] else {
        return None;
    };
    let area = Rect::new(x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs());
    (area.is_finite() && area.width() > 0.0 && area.height() > 0.0).then_some(area)
}

fn sheet(document: &Document<'_>, page: &Page) -> Sheet {
    // US Letter, for a page that does not say.
    let letter = Rect::new(0.0, 0.0, 612.0, 792.0);
    let media = box_of(document, page.media_box.as_ref()).unwrap_or(letter);
    let area = box_of(document, page.crop_box.as_ref())
        .map(|crop| crop.intersect(&media))
        .filter(|area| area.width() > 0.0 && area.height() > 0.0)
        .unwrap_or(media);
    let rotate = page.rotate.as_ref().and_then(Object::as_number);
    let turns = (rotate.unwrap_or(0.0) / 90.0).round() as i64;
    let unit = page
        .dictionary
        .get(b"UserUnit")
        .and_then(|unit| document.resolve(unit).ok())
        .and_then(|unit| unit.as_number())
        .filter(|unit| (0.001..=100_000.0).contains(unit));
    Sheet {
        area,
        turns: turns.rem_euclid(4) as u8,
        unit: unit.unwrap_or(1.0),
    }
}

impl<B: AsRef<[u8]>> OpenPdf<B> {
    /// Opens a file. `fonts` set text whose own fonts are not in it, before
    /// the machine's own when `installed`.
    pub fn open(bytes: B, fonts: Vec<Arc<Font>>, installed: bool) -> Result<OpenPdf<B>, PdfError> {
        let document = Document::open(bytes.as_ref())?;
        let pages = document.pages()?;
        if pages.is_empty() {
            return Err(fail("the PDF has no pages"));
        }
        let layers = Layers::read(&document);
        let index = document.into_index();
        Ok(OpenPdf {
            bytes,
            index: Some(index),
            pages,
            sources: Sources {
                spaces: Default::default(),
                fonts: Default::default(),
                stand_ins: StandIns::new(fonts, installed),
                pictures: Vec::new(),
            },
            layers,
        })
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Fonts given since the file was opened, for text whose own are not
    /// in it.
    pub fn set_fonts(&mut self, fonts: Vec<Arc<Font>>) {
        self.sources.stand_ins.give(fonts);
        self.sources.fonts.clear();
    }

    /// Runs `work` on the document, which is taken up for it.
    fn with<T>(
        &mut self,
        work: impl FnOnce(&Document<'_>, &mut Sources, &[Page], &Layers) -> T,
    ) -> Result<T, PdfError> {
        let index = self
            .index
            .take()
            .ok_or_else(|| fail("the PDF was given up"))?;
        let document = Document::resume(self.bytes.as_ref(), index);
        let made = work(&document, &mut self.sources, &self.pages, &self.layers);
        self.index = Some(document.into_index());
        Ok(made)
    }

    /// A page's width and height in points (1/72 inch), as it is shown:
    /// cropped, and turned. Pages count from 1.
    pub fn page_size(&mut self, page: usize) -> Result<(f64, f64), PdfError> {
        self.with(|document, _, pages, _| {
            let page = chosen(pages, page)?;
            Ok(sheet(document, page).size())
        })?
    }

    /// The picture that is all a page shows, when it is one picture set
    /// over the whole of it (a scan, or an image made a PDF), upright or
    /// turned by quarters, with at most unseen text: its dictionary, where
    /// its data lies and how it is turned.
    pub fn only_picture(&mut self, page: usize) -> Option<OnlyPicture> {
        self.with(|document, _, pages, _| {
            let page = chosen(pages, page).ok()?;
            sole::picture(document, page, &sheet(document, page))
        })
        .ok()?
    }

    /// Hands on the pixels of such a picture, upright: as the file has them,
    /// moved to where the page shows them.
    pub fn picture_rows(
        &mut self,
        picture: &OnlyPicture,
        sink: &mut dyn RowSink,
    ) -> Result<PdfNotes, RowsError> {
        let turned = Some(picture.orientation).filter(|orientation| *orientation != 1);
        let mut upright = Oriented::new(sink, turned);
        let rows = self.with(|document, _, _, _| {
            crate::io::pdf::reader::picture_rows(
                document,
                &picture.dictionary,
                picture.range.clone(),
                &mut upright,
            )
        });
        rows.map_err(|error| RowsError::Png(PngError(error.0)))?
    }

    /// Such a picture's own JPEG, when it is a plain one and upright.
    pub fn picture_jpeg(&mut self, picture: &OnlyPicture) -> Option<Vec<u8>> {
        let dictionary = &picture.dictionary;
        let is_plain = picture.orientation == 1
            && filter::filters(dictionary).len() == 1
            && filter::ends_in_dct(dictionary)
            && dictionary.get(b"SMask").is_none()
            && dictionary.get(b"Mask").is_none()
            && dictionary.get(b"Decode").is_none();
        let raw = self
            .with(|document, _, _, _| document.raw(dictionary, picture.range.clone()).into_owned());
        raw.ok().filter(|_| is_plain)
    }

    /// Runs a page's content: what is left is to draw it, band by band.
    pub fn draw(&mut self, page: usize, size: &PageSize) -> Result<PageDrawing, PdfError> {
        self.with(|document, sources, pages, layers| {
            let page = chosen(pages, page)?;
            let sheet = sheet(document, page);
            let (canvas, placed) = placement(&sheet, size)?;
            let mut painter = Painter::new(document, sources, layers, canvas);
            let (width, height) = canvas;
            painter.base = placed;
            let area = sheet.area.transformed(&placed);
            let state = State::new(placed, interpret::whole_pixels(&area));
            painter.resources = page.resources.clone().map(Resources::new);
            let content = page_content(document, page);
            painter.stream(&content, state.clone());
            painter.annotations(page, &state);
            let (items, notes, budget, failed) = painter.finish();
            if let Some(why) = failed {
                return Err(fail(why));
            }
            Ok(PageDrawing {
                width,
                height,
                items,
                bands: Bands::new(canvas, budget, limits::DRAW_HELD).on_paper(),
                notes,
            })
        })?
    }
}

fn chosen(pages: &[Page], page: usize) -> Result<&Page, PdfError> {
    let found = page.checked_sub(1).and_then(|index| pages.get(index));
    found.ok_or_else(|| {
        fail(format!(
            "the PDF has {} pages; there is no page {page}",
            pages.len()
        ))
    })
}

/// A page's content streams one after another, as much of each as there is.
fn page_content(document: &Document<'_>, page: &Page) -> Vec<u8> {
    let contents = page.dictionary.get(b"Contents");
    let streams = match contents.map(|contents| document.resolve(contents)) {
        Some(Ok(Object::Array(items))) => items,
        _ => contents.cloned().into_iter().collect(),
    };
    let mut out = Vec::new();
    for stream in &streams {
        if let Some(data) = document.whole_stream(stream) {
            out.extend_from_slice(&data);
            out.push(b'\n');
        }
    }
    out
}

/// The canvas a page is drawn on at a size, and its place there.
fn placement(sheet: &Sheet, size: &PageSize) -> Result<((u32, u32), Transform), PdfError> {
    let dpi = size.dpi.unwrap_or(DEFAULT_DPI);
    let (wide, high) = sheet.size();
    let pixels = |points: f64| (points * dpi / 72.0 - 1e-6).ceil().max(1.0);
    let (wide, high) = (pixels(wide), pixels(high));
    let side = f64::from(limits::SIDE);
    if !(wide <= side && high <= side) {
        return Err(fail("the page is too large to draw at that size"));
    }
    let own = (wide as u32, high as u32);
    let geometry = size.resize.geometry(own.0, own.1).map_err(fail)?;
    let ((width, height), window) = match geometry {
        Some(geometry) => ((geometry.width, geometry.height), geometry.window),
        None => (own, [0.0, 0.0, wide, high]),
    };
    let is_drawable = Dimensions::new(width, height, 32).is_ok()
        && u64::from(width) * u64::from(height) <= MOST_PIXELS;
    if !is_drawable {
        return Err(fail("the page is too large to draw at that size"));
    }
    // What of the page's own size fills the canvas, scaled to it.
    let [left, top, across, down] = window;
    let fitted = Transform::scale(f64::from(width) / across, f64::from(height) / down)
        .then(&Transform::translate(-left, -top));
    Ok(((width, height), fitted.then(&sheet.to_device(wide, high))))
}

/// A page run and ready to be drawn. Nothing of the file is held.
pub struct PageDrawing {
    pub width: u32,
    pub height: u32,
    items: Vec<Item>,
    bands: Bands,
    pub notes: Notes,
}

impl PageDrawing {
    /// Draws the next rows into `sink` (RGBA, opaque); false once all are.
    pub fn next(&mut self, sink: &mut dyn RowSink) -> io::Result<bool> {
        self.bands
            .next(&self.items, sink)
            .map_err(|error| match error {
                DrawError::Io(error) => error,
                DrawError::TooMuch => {
                    io::Error::new(io::ErrorKind::InvalidData, interpret::TOO_MUCH)
                }
            })
    }

    /// Draws the whole page into `sink`, as RGB rows: paper is opaque.
    pub fn finish(mut self, sink: &mut dyn RowSink) -> io::Result<Notes> {
        sink.start(self.width, self.height, ColorType::Rgb)?;
        let mut opaque = Opaque {
            sink,
            row: Vec::with_capacity(self.width as usize * 3),
        };
        while self.next(&mut opaque)? {}
        Ok(self.notes)
    }
}

/// Takes the alpha off opaque rows.
struct Opaque<'s> {
    sink: &'s mut dyn RowSink,
    row: Vec<u8>,
}

impl RowSink for Opaque<'_> {
    fn start(&mut self, _: u32, _: u32, _: ColorType) -> io::Result<()> {
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> io::Result<()> {
        self.row.clear();
        for pixel in pixels.chunks_exact(4) {
            self.row.extend_from_slice(&pixel[..3]);
        }
        self.sink.row(&self.row)
    }
}
