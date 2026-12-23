//! The HTML inside Markdown, read rather than dropped: a block of raw HTML
//! becomes the events its markup means, so that a picture, a table or a
//! heading written in tags reaches a format that has no raw HTML. Tags in
//! the line keep the text around them as it is; of the tags themselves a
//! line break and a picture have a form.

use crate::document::left_out::{Item, LeftOut};
use crate::io::markdown::{Event, EventSink, Options, Tag, TagEnd};
use crate::io::scan::find_byte;

/// Parses Markdown into `sink`, with the raw HTML in it read as HTML;
/// returns what of that HTML was left out.
#[must_use = "what was left out is to be reported"]
pub fn parse_markdown_into<'a>(
    text: &'a str,
    options: Options,
    sink: &mut dyn EventSink<'a>,
) -> LeftOut {
    // Without a `<` there is no HTML to look for.
    if find_byte(text.as_bytes(), b'<').is_none() {
        crate::io::markdown::parse_into(text, options, sink);
        return LeftOut::default();
    }
    let mut reading = ReadingHtml {
        sink,
        block: None,
        left_out: LeftOut::default(),
    };
    crate::io::markdown::parse_into(text, options, &mut reading);
    reading.left_out
}

/// Passes events on, and the raw HTML among them as what it means.
struct ReadingHtml<'s, 'a> {
    sink: &'s mut dyn EventSink<'a>,
    /// The lines of the HTML block being read.
    block: Option<String>,
    left_out: LeftOut,
}

impl ReadingHtml<'_, '_> {
    /// Takes an event of raw HTML; false when it is none.
    fn html(&mut self, event: &Event<'_>) -> bool {
        match event {
            Event::Start(Tag::HtmlBlock) => self.block = Some(String::new()),
            Event::Html(line) => {
                if let Some(block) = &mut self.block {
                    block.push_str(line);
                }
            }
            Event::End(TagEnd::HtmlBlock) => {
                let block = self.block.take().unwrap_or_default();
                let mut fragment = Fragment {
                    sink: &mut *self.sink,
                    inline: false,
                };
                let left_out = super::reader::parse_into(&block, &mut fragment);
                self.left_out.add_all(&left_out);
            }
            Event::InlineHtml(tag) => self.inline(tag),
            _ => return false,
        }
        true
    }

    fn inline(&mut self, tag: &str) {
        let name = tag
            .trim_start_matches('<')
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .next()
            .unwrap_or("");
        if name.eq_ignore_ascii_case("br") {
            self.sink.transient(Event::HardBreak);
        } else if name.eq_ignore_ascii_case("img") || tag.starts_with("<!--") {
            let mut fragment = Fragment {
                sink: &mut *self.sink,
                inline: true,
            };
            let left_out = super::reader::parse_into(tag, &mut fragment);
            self.left_out.add_all(&left_out);
        } else if !tag.starts_with("</") {
            self.left_out.add(Item::Tag);
        }
    }
}

impl<'a> EventSink<'a> for ReadingHtml<'_, 'a> {
    fn event(&mut self, event: Event<'a>) {
        if !self.html(&event) {
            self.sink.event(event);
        }
    }

    fn transient(&mut self, event: Event<'_>) {
        if !self.html(&event) {
            self.sink.transient(event);
        }
    }
}

/// Events of HTML that lives only for the call, handed on as such.
struct Fragment<'s, 'a> {
    sink: &'s mut dyn EventSink<'a>,
    /// Within a paragraph, which the fragment must not open again.
    inline: bool,
}

impl<'f> EventSink<'f> for Fragment<'_, '_> {
    fn event(&mut self, event: Event<'f>) {
        self.transient(event);
    }

    fn transient(&mut self, event: Event<'_>) {
        let is_paragraph = matches!(
            event,
            Event::Start(Tag::Paragraph) | Event::End(TagEnd::Paragraph)
        );
        if !(self.inline && is_paragraph) {
            self.sink.transient(event);
        }
    }
}
