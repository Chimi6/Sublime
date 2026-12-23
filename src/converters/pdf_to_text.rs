//! PDF -> Text. Runs each page's content for its text and writes it as
//! pdftotext does without `-layout`: a line per line of the page, a blank
//! line between blocks, a form feed after each page.

use std::io::{Read, Write};

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::event::Context;
use crate::format::formats;
use crate::format::{Format, Setting};
use crate::io::pdf::text::{TextNotes, write_pdf_text};

const NAME: &str = "pdf-to-text";
const FIDELITY_NOTE: &str = "fonts, layout, images, and drawings are dropped; reading order is the order the page draws its text in; text in pages that are pictures (scans) is not read";

pub struct PdfToText;

impl Converter for PdfToText {
    /// The PDF reader does not find tables: their cells come out as text.
    fn drops_tables(&self) -> bool {
        true
    }

    /// The text of pages, not pictures of them.
    fn options(&self, from: &'static Format, to: &'static Format) -> Vec<Setting> {
        let read = from
            .read_options
            .iter()
            .filter(|option| **option == Setting::Page);
        read.chain(to.write_options).copied().collect()
    }

    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let notes = write_pdf_text(&bytes, context.options.page, output).map_err(|failure| {
            ConvertError::Malformed {
                location: Location::default(),
                message: failure.0,
            }
        })?;
        report_text_notes(NAME, &notes, context.options.page, context)?;
        output.flush()?;
        Ok(())
    }
}

impl PdfToText {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: NAME,
            from: &formats::PDF,
            to: &formats::TEXT,
            fidelity: Fidelity::Lossy(FIDELITY_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }
}

/// Losses and warnings for what the text left out, and a failure when it left out
/// everything: a PDF whose pages are pictures or drawings (a scan, an
/// image set on a page) has nothing for a document to hold, and an empty
/// one would pass for a conversion. Blank pages alone are an empty
/// document, which converts to one.
pub(crate) fn report_text_notes(
    converter: &'static str,
    notes: &TextNotes,
    page: Option<u32>,
    context: &mut Context<'_>,
) -> Result<(), ConvertError> {
    let pages_read = match page {
        Some(_) => notes.pages.min(1),
        None => notes.pages,
    };
    let no_page_has_text = notes.pages_without_text >= pages_read;
    let some_page_has_content = notes.blank_pages < pages_read;
    if no_page_has_text && some_page_has_content {
        let message = match (page, notes.pages) {
            (Some(number), _) => format!(
                "page {number} of the PDF has no text to convert (a scanned page is a picture; its text is not read)"
            ),
            (None, 1) => {
                "the PDF has no text to convert (a scanned page is a picture; its text is not read)"
                    .to_string()
            }
            (None, pages) => format!(
                "none of the PDF's {pages} pages has text to convert (scanned pages are pictures; their text is not read)"
            ),
        };
        return Err(ConvertError::Unsupported(message));
    }
    notes.left_out.report(converter, context);
    if notes.pages_without_text > 0 {
        context.warning(format!(
            "{} of {} pages drew no text (scanned pages are pictures; their text is not read)",
            notes.pages_without_text, notes.pages
        ));
    }
    if notes.rotated_glyphs > 0 {
        context.warning(format!(
            "{} glyphs are set rotated or vertically and read in drawing order",
            notes.rotated_glyphs
        ));
    }
    Ok(())
}
