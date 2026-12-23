//! Pages -> Markdown. Reads the document model out of the package and
//! projects it into the Markdown event stream, which the writer renders.

use std::io::{Read, Write};

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Tier};
use crate::converters::pages_to_json::package_error;
use crate::document::left_out::{Target, report};
use crate::document::markdown::emit_events;
use crate::event::Context;
use crate::format::formats;
use crate::io::markdown::MarkdownWriter;
use crate::io::pages::{Package, Scope, read_document};

const NAME: &str = "pages-to-markdown";
const FIDELITY_NOTE: &str = "page layout, headers and footers, fonts, sizes, and colors are dropped, and so are pictures (their names are kept), text deleted under tracked changes, and hidden text; comments become footnotes, and text boxes follow the body";

pub struct PagesToMarkdown;

impl Converter for PagesToMarkdown {
    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let package = Package::read_scope(&bytes, Scope::Document).map_err(package_error)?;
        let document = read_document(&package);
        let mut writer = MarkdownWriter::streaming(output);
        report(&document, Target::Markdown, NAME, context);
        emit_events(&document, &mut writer);
        writer.finish()?;
        output.flush()?;
        Ok(())
    }

    /// Straight to a workbook, the tables read one at a time. Not in
    /// the WebAssembly module, which holds its input whole whatever the
    /// converter does and has no room for a second reader.
    #[cfg(not(target_arch = "wasm32"))]
    fn joined_with(&self, next: &'static Entry) -> Option<&'static dyn Converter> {
        let workbook = crate::converters::rows_document::MARKDOWN_TO_XLSX.entry();
        (next.name == workbook.name)
            .then_some(&crate::converters::pages_to_xlsx::PAGES_TO_XLSX as &'static dyn Converter)
    }
}

impl PagesToMarkdown {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: NAME,
            from: &formats::PAGES,
            to: &formats::MARKDOWN,
            fidelity: Fidelity::Lossy(FIDELITY_NOTE),
            tier: Tier::Native,
            converter: self,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declares_contract() {
        assert_eq!(PagesToMarkdown.entry().name, "pages-to-markdown");
        assert_eq!(PagesToMarkdown.entry().from.id, "pages");
        assert_eq!(PagesToMarkdown.entry().to.id, "markdown");
        assert_eq!(
            PagesToMarkdown.entry().fidelity,
            Fidelity::Lossy(FIDELITY_NOTE)
        );
    }
}
