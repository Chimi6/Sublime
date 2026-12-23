//! PDF pages to pictures: which pages, at what size, a picture each.

use std::io::Write;
use std::sync::Arc;

use super::{ImageFormat, report_pdf_notes, rows_error, write_rows};
use crate::converter::{ConvertError, Location, Parts};
use crate::event::Context;
use crate::image::checked::Checked;
use crate::image::resample::Resized;
use crate::image::size::{Fit, ResizeOptions};
use crate::io::font::Font;
use crate::io::pdf::PdfError;
use crate::io::pdf::render::{Notes, OpenPdf, PageSize};
use crate::io::png::{PngError, RowsError};

/// Knows whether anything was written.
struct Counted<'o> {
    output: &'o mut dyn Write,
    written: bool,
}

impl Write for Counted<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.written |= !bytes.is_empty();
        self.output.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.output.flush()
    }
}

fn malformed(error: PdfError) -> ConvertError {
    if error.0.contains("not supported") {
        return ConvertError::Unsupported(error.0);
    }
    ConvertError::Malformed {
        location: Location::default(),
        message: error.0,
    }
}

fn open<'b>(bytes: &'b [u8], context: &Context<'_>) -> Result<OpenPdf<&'b [u8]>, ConvertError> {
    let mut fonts = Vec::new();
    if let Some(font) = &context.options.font {
        let font = Font::parse(Arc::clone(font), 0)
            .map_err(|error| ConvertError::Unsupported(format!("the font given: {error}")))?;
        fonts.push(Arc::new(font));
    }
    fonts.extend(context.options.fonts.iter().cloned());
    OpenPdf::open(bytes, fonts, cfg!(not(target_arch = "wasm32"))).map_err(malformed)
}

/// Every page asked for, each a part named after it.
pub fn convert(
    bytes: &[u8],
    write: ImageFormat,
    parts: &mut dyn Parts,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let mut pdf = open(bytes, context)?;
    let count = pdf.page_count();
    let options = context.options;
    let pages = match &options.pages {
        Some(ranges) => ranges.of(count).map_err(|page| {
            malformed(PdfError(format!(
                "the PDF has {count} pages; there is no page {page}"
            )))
        })?,
        None => vec![first(count, name, context)],
    };
    let digits = pages.iter().max().map_or(1, |page| page.to_string().len());
    let mut losses = Notes::default();
    for page in &pages {
        let output = parts.part(&format!("page-{page:0digits$}"))?;
        page_to(&mut pdf, *page, write, output, name, context, &mut losses)?;
    }
    report(losses, name, context);
    Ok(())
}

/// The one page asked for.
pub fn convert_one(
    bytes: &[u8],
    write: ImageFormat,
    output: &mut dyn Write,
    name: &'static str,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let mut pdf = open(bytes, context)?;
    let page = first(pdf.page_count(), name, context);
    let mut losses = Notes::default();
    page_to(&mut pdf, page, write, output, name, context, &mut losses)?;
    report(losses, name, context);
    Ok(())
}

/// The page `--page` names, or the first: what is on the others is then
/// left out, and nobody asked for that.
fn first(count: usize, name: &'static str, context: &mut Context<'_>) -> usize {
    if count > 1 && context.options.page.is_none() {
        let what = format!(
            "page 1 of {count} is drawn and the rest are left out (choose with --page or --pages)"
        );
        context.loss(name, Location::default(), what);
    }
    context.options.page.unwrap_or(1) as usize
}

fn report(losses: Notes, name: &'static str, context: &mut Context<'_>) {
    for (what, count) in losses.0 {
        let what = match count {
            1 => what,
            _ => format!("{what} ({count} times)"),
        };
        context.loss(name, Location::default(), what);
    }
}

fn page_to(
    pdf: &mut OpenPdf<&[u8]>,
    page: usize,
    write: ImageFormat,
    output: &mut dyn Write,
    name: &'static str,
    context: &mut Context<'_>,
    losses: &mut Notes,
) -> Result<(), ConvertError> {
    let options = context.options;
    let mut size = PageSize {
        dpi: options.dpi,
        resize: options.resize.clone(),
    };
    if options.dpi.is_none() {
        // A page that is one picture gives it as it is, or resized from
        // its own pixels.
        let resizes = options.resize.resizes();
        if let Some(picture) = pdf.only_picture(page) {
            if write == ImageFormat::Jpeg
                && !resizes
                && let Some(jpeg) = pdf.picture_jpeg(&picture)
            {
                output.write_all(&jpeg)?;
                return Ok(());
            }
            let mut counted = Counted {
                output,
                written: false,
            };
            let given = write_rows(write, &mut counted, context, &mut |sink, context| {
                if !resizes {
                    let mut checked = Checked::new(sink);
                    let read = pdf.picture_rows(&picture, &mut checked);
                    report_pdf_notes(read.map_err(rows_error)?, name, context);
                    return Ok(());
                }
                let mut resized = Resized::new(sink, &options.resize);
                let mut checked = Checked::new(&mut resized);
                let read = pdf.picture_rows(&picture, &mut checked);
                report_pdf_notes(read.map_err(rows_error)?, name, context);
                if let Some(note) = resized.note() {
                    context.loss(name, Location::default(), note.to_string());
                }
                Ok(())
            });
            match given {
                Ok(()) => return Ok(()),
                Err(error) if counted.written => return Err(error),
                // Its coding is one only drawing knows: at its own size, or
                // the one asked for from that.
                Err(_) => {
                    let geometry = options.resize.geometry(picture.width, picture.height);
                    let geometry = geometry.map_err(|error| malformed(PdfError(error)))?;
                    let whole = [
                        0.0,
                        0.0,
                        f64::from(picture.width),
                        f64::from(picture.height),
                    ];
                    let (width, height) = match geometry {
                        // Cropped: the page's own shape says of what.
                        Some(geometry) if geometry.window != whole => (None, None),
                        Some(geometry) => (Some(geometry.width), Some(geometry.height)),
                        None => (Some(picture.width), Some(picture.height)),
                    };
                    if width.is_some() {
                        size.resize = ResizeOptions {
                            width,
                            height,
                            fit: Some(Fit::Fill),
                            ..ResizeOptions::default()
                        };
                    }
                }
            }
        } else if write == ImageFormat::Ico && !resizes {
            // An icon is scaled down from its largest size.
            let sizes = options.resize.sizes.as_ref();
            let side = sizes.and_then(|sizes| sizes.last()).copied().unwrap_or(256);
            size.resize = ResizeOptions {
                width: Some(side),
                height: Some(side),
                ..ResizeOptions::default()
            };
        }
    }
    let mut drawing = Some(pdf.draw(page, &size).map_err(malformed)?);
    write_rows(write, output, context, &mut |sink, _| {
        let Some(drawing) = drawing.take() else {
            return Ok(());
        };
        let mut checked = Checked::new(sink);
        let notes = drawing.finish(&mut checked).map_err(|error| {
            if error.kind() == std::io::ErrorKind::InvalidData {
                rows_error(RowsError::Png(PngError(error.to_string())))
            } else {
                error.into()
            }
        })?;
        for (what, count) in notes.0 {
            losses.count(&what, count);
        }
        Ok(())
    })
}
