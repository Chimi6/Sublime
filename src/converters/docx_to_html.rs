//! Word -> Html. Reads the document model out of the package and
//! projects it into the Markdown event stream, which the HTML writer renders.

use std::io::{Read, Write};

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Location, Tier};
use crate::document::left_out::{Target, report};
use crate::document::markdown::{Pictures, emit_with_pictures};
use crate::event::Context;
use crate::format::formats;
use crate::io::docx::read_docx;
use crate::io::html::HtmlWriter;

const NAME: &str = "docx-to-html";
const FIDELITY_NOTE: &str = "page layout, headers and footers, fonts, sizes, and colors are dropped, and so are text deleted under tracked changes and hidden text; pictures browsers show go in as data URIs (others, and with --images names all, by name), comments become footnotes, and text boxes follow the body";

pub struct DocxToHtml;

impl Converter for DocxToHtml {
    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let document = read_docx(&bytes).map_err(|error| ConvertError::Malformed {
            location: Location { line: 0, column: 0 },
            message: error.to_string(),
        })?;
        let mut writer = HtmlWriter::streaming(output);
        let pictures = Pictures::asked(context.options, Pictures::Embedded);
        report(&document, Target::Html(pictures), NAME, context);
        emit_with_pictures(&document, &mut writer, pictures, NAME, context);
        writer.finish()?;
        output.flush()?;
        Ok(())
    }
}

impl DocxToHtml {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: NAME,
            from: &formats::DOCX,
            to: &formats::HTML,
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
        assert_eq!(DocxToHtml.entry().name, "docx-to-html");
        assert_eq!(DocxToHtml.entry().from.id, "docx");
        assert_eq!(DocxToHtml.entry().to.id, "html");
        assert_eq!(DocxToHtml.entry().fidelity, Fidelity::Lossy(FIDELITY_NOTE));
    }
}
