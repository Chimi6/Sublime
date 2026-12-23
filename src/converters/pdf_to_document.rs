//! PDF -> Markdown, HTML, and Word. Reads the PDF's text into the
//! Markdown event stream (headings from size and weight, list items from
//! their markers, paragraphs from blocks) and hands it to each writer.

use std::io::{Read, Write};

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::converters::pdf_to_text::report_text_notes;
use crate::document::from_events::DocumentBuilder;
use crate::event::Context;
use crate::format::formats;
use crate::format::{Format, Setting};
use crate::io::docx::DocxStream;
use crate::io::html::HtmlWriter;
use crate::io::markdown::{EventSink, MarkdownWriter};
use crate::io::pdf::markdown::pdf_events;

const FIDELITY_NOTE: &str = "headings are read from type size and weight and list items from their markers; fonts, layout, tables, images, and drawings are dropped; reading order is the order the page draws its text in; text in pages that are pictures (scans) is not read";

/// Which writer the events go to.
#[derive(Clone, Copy)]
enum Target {
    Markdown,
    Html,
    Docx,
    Odt,
    Epub,
}

pub struct PdfToDocument {
    name: &'static str,
    to: &'static Format,
    target: Target,
}

pub static PDF_TO_MARKDOWN: PdfToDocument = PdfToDocument {
    name: "pdf-to-markdown",
    to: &formats::MARKDOWN,
    target: Target::Markdown,
};

pub static PDF_TO_HTML: PdfToDocument = PdfToDocument {
    name: "pdf-to-html",
    to: &formats::HTML,
    target: Target::Html,
};

pub static PDF_TO_DOCX: PdfToDocument = PdfToDocument {
    name: "pdf-to-docx",
    to: &formats::DOCX,
    target: Target::Docx,
};

pub static PDF_TO_EPUB: PdfToDocument = PdfToDocument {
    name: "pdf-to-epub",
    to: &formats::EPUB,
    target: Target::Epub,
};

pub static PDF_TO_ODT: PdfToDocument = PdfToDocument {
    name: "pdf-to-odt",
    to: &formats::ODT,
    target: Target::Odt,
};

impl Converter for PdfToDocument {
    /// The PDF reader does not find tables: their cells come out as
    /// paragraphs. When it does, this goes, and PDF reaches the table
    /// formats again.
    fn drops_tables(&self) -> bool {
        true
    }

    /// The text of pages, not pictures of them; and the PDF's pictures are
    /// left out, so `--images` means nothing here.
    fn options(&self, from: &'static Format, to: &'static Format) -> Vec<Setting> {
        let read = from
            .read_options
            .iter()
            .filter(|option| **option == Setting::Page);
        let written = to
            .write_options
            .iter()
            .filter(|option| **option != Setting::Images);
        read.chain(written).copied().collect()
    }

    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let page = context.options.page;
        let malformed = |failure: crate::io::pdf::PdfError| ConvertError::Malformed {
            location: Location::default(),
            message: failure.0,
        };
        let notes = match self.target {
            Target::Markdown => {
                let mut writer = MarkdownWriter::streaming(&mut *output);
                let notes = pdf_events(&bytes, page, &mut writer as &mut dyn EventSink<'_>)
                    .map_err(malformed)?;
                writer.finish()?;
                notes
            }
            Target::Html => {
                let mut writer = HtmlWriter::streaming(&mut *output);
                let notes = pdf_events(&bytes, page, &mut writer as &mut dyn EventSink<'_>)
                    .map_err(malformed)?;
                writer.finish()?;
                notes
            }
            Target::Docx => {
                let mut stream =
                    DocxStream::new(&mut *output, context.options.effort.unwrap_or_default())?;
                let mut builder = DocumentBuilder::streaming(&mut stream);
                let notes = pdf_events(&bytes, page, &mut builder as &mut dyn EventSink<'_>)
                    .map_err(malformed)?;
                let document = builder.finish_streaming()?;
                stream.finish(&document)?;
                notes
            }
            Target::Odt => {
                let mut builder = DocumentBuilder::new();
                let notes = pdf_events(&bytes, page, &mut builder as &mut dyn EventSink<'_>)
                    .map_err(malformed)?;
                let document = builder.finish();
                crate::io::odt::write_odt(
                    &document,
                    &mut *output,
                    context.options.effort.unwrap_or_default(),
                )?;
                notes
            }
            Target::Epub => {
                let mut builder = DocumentBuilder::new();
                let notes = pdf_events(&bytes, page, &mut builder as &mut dyn EventSink<'_>)
                    .map_err(malformed)?;
                let document = builder.finish();
                crate::io::epub::write_epub(
                    &document,
                    &mut *output,
                    context.options.effort.unwrap_or_default(),
                )?;
                notes
            }
        };
        report_text_notes(self.name, &notes, page, context)?;
        output.flush()?;
        Ok(())
    }
}

impl PdfToDocument {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: self.name,
            from: &formats::PDF,
            to: self.to,
            fidelity: Fidelity::Lossy(FIDELITY_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }
}
