//! Text -> Markdown. Reads plain text into the Markdown event stream (a
//! paragraph per run of lines) and writes it as Markdown, escaping what
//! would otherwise read as markup.

use std::io::Write;

use crate::converter::{ConvertError, Converter, Entry, Fidelity, Input, Tier};
use crate::converters::input::read_plain_text;
use crate::event::Context;
use crate::format::formats;
use crate::io::markdown::MarkdownWriter;

const NAME: &str = "text-to-markdown";
const FIDELITY_NOTE: &str = "paragraphs are runs of lines separated by blank lines; text that looks like Markdown is escaped so it reads as written";

pub struct TextToMarkdown;

impl Converter for TextToMarkdown {
    fn convert(
        &self,
        mut input: Input<'_>,
        output: &mut dyn Write,
        _context: &mut Context<'_>,
    ) -> Result<(), ConvertError> {
        let mut writer = MarkdownWriter::streaming(output);
        read_plain_text(&mut input, &mut writer)?;
        writer.finish()?;
        output.flush()?;
        Ok(())
    }
}

impl TextToMarkdown {
    pub const fn entry(&'static self) -> Entry {
        Entry {
            name: NAME,
            from: &formats::TEXT,
            to: &formats::MARKDOWN,
            fidelity: Fidelity::Conditional(FIDELITY_NOTE),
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
        assert_eq!(TextToMarkdown.entry().name, "text-to-markdown");
        assert_eq!(TextToMarkdown.entry().from.id, "text");
        assert_eq!(TextToMarkdown.entry().to.id, "markdown");
        assert_eq!(
            TextToMarkdown.entry().fidelity,
            Fidelity::Conditional(FIDELITY_NOTE)
        );
    }
}
