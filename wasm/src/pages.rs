//! PDF files kept open to draw pages from (`sublime::io::pdf::render`):
//! the host opens a file, asks for a page at a size, and steps the
//! drawing to its end or drops it between two steps. A drawing holds
//! nothing of its file, so several may be under way, and a file may be
//! closed while its pages are still being drawn.

use std::cell::RefCell;
use std::sync::Arc;

use sublime::converter::ConvertOptions;
use sublime::image::ColorType;
use sublime::io::font::Font;
use sublime::io::pdf::render::{DEFAULT_DPI, OpenPdf, PageDrawing, PageSize};
use sublime::io::png::RowSink;

/// The most files open at once, and the most drawings under way: a guard
/// against a page that never closes them.
const MAX_OPEN: usize = 64;

struct Open {
    pdf: OpenPdf<Vec<u8>>,
    /// How many fonts the module held when it was last drawn from.
    fonts: usize,
}

/// A page under way and the rows of it there are, RGBA.
struct Drawing {
    page: PageDrawing,
    pixels: Pixels,
}

struct Pixels(Vec<u8>);

impl RowSink for Pixels {
    fn start(&mut self, _: u32, _: u32, _: ColorType) -> std::io::Result<()> {
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> std::io::Result<()> {
        self.0.extend_from_slice(pixels);
        Ok(())
    }
}

thread_local! {
    static OPEN: RefCell<Vec<Option<Open>>> = const { RefCell::new(Vec::new()) };
    static DRAWINGS: RefCell<Vec<Option<Drawing>>> = const { RefCell::new(Vec::new()) };
}

/// Puts `value` in the first free place; its number.
fn keep<T>(places: &mut Vec<Option<T>>, value: T, what: &str) -> Result<usize, String> {
    if let Some(index) = places.iter().position(Option::is_none) {
        places[index] = Some(value);
        return Ok(index);
    }
    if places.len() >= MAX_OPEN {
        return Err(format!("{MAX_OPEN} {what} are open already: close some"));
    }
    places.push(Some(value));
    Ok(places.len() - 1)
}

/// Opens a file; its handle, or why not.
pub fn open(bytes: Vec<u8>, fonts: Vec<Arc<Font>>) -> Result<usize, String> {
    let count = fonts.len();
    let pdf = OpenPdf::open(bytes, fonts, false).map_err(|error| error.0)?;
    let open = Open { pdf, fonts: count };
    OPEN.with(|files| keep(&mut files.borrow_mut(), open, "PDFs"))
}

/// Runs `work` on the file of `handle`.
fn with<T>(
    handle: usize,
    work: impl FnOnce(&mut Open) -> Result<T, String>,
) -> Result<T, String> {
    OPEN.with(|files| {
        let mut files = files.borrow_mut();
        match files.get_mut(handle).and_then(Option::as_mut) {
            Some(open) => work(open),
            None => Err("the PDF was closed".to_string()),
        }
    })
}

pub fn count(handle: usize) -> usize {
    with(handle, |open| Ok(open.pdf.page_count())).unwrap_or(0)
}

/// A page's width and height in points, as it is shown.
pub fn size(handle: usize, page: usize) -> Result<(f64, f64), String> {
    with(handle, |open| {
        open.pdf.page_size(page).map_err(|error| error.0)
    })
}

/// Starts drawing a page; the drawing's handle, width and height.
pub fn draw(
    handle: usize,
    page: usize,
    options: &ConvertOptions,
    fonts: Vec<Arc<Font>>,
) -> Result<(usize, u32, u32), String> {
    let page = with(handle, |open| {
        if fonts.len() != open.fonts {
            open.fonts = fonts.len();
            open.pdf.set_fonts(fonts);
        }
        let size = PageSize {
            dpi: options.dpi.or(Some(DEFAULT_DPI)),
            resize: options.resize.clone(),
        };
        open.pdf.draw(page, &size).map_err(|error| error.0)
    })?;
    let (width, height) = (page.width, page.height);
    let drawing = Drawing {
        page,
        pixels: Pixels(Vec::with_capacity(width as usize * height as usize * 4)),
    };
    let handle = DRAWINGS.with(|all| keep(&mut all.borrow_mut(), drawing, "drawings"))?;
    Ok((handle, width, height))
}

/// Draws the next rows; whether there are more.
pub fn step(handle: usize) -> Result<bool, String> {
    DRAWINGS.with(|all| {
        let mut all = all.borrow_mut();
        let Some(drawing) = all.get_mut(handle).and_then(Option::as_mut) else {
            return Err("the drawing was dropped".to_string());
        };
        let more = drawing.page.next(&mut drawing.pixels);
        more.map_err(|error| error.to_string())
    })
}

/// A finished drawing's pixels and what was not drawn, by name; the
/// drawing is over.
pub fn take(handle: usize) -> Option<(Vec<u8>, Vec<String>)> {
    let drawing = DRAWINGS.with(|all| all.borrow_mut().get_mut(handle)?.take())?;
    let named = drawing.page.notes.0.into_iter();
    let losses = named
        .map(|(what, count)| match count {
            1 => what,
            _ => format!("{what} ({count} times)"),
        })
        .collect();
    Some((drawing.pixels.0, losses))
}

pub fn stop(handle: usize) {
    DRAWINGS.with(|all| {
        if let Some(place) = all.borrow_mut().get_mut(handle) {
            *place = None;
        }
    });
}

pub fn close(handle: usize) {
    OPEN.with(|files| {
        if let Some(place) = files.borrow_mut().get_mut(handle) {
            *place = None;
        }
    });
}
