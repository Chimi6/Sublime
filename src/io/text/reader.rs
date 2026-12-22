//! Reads plain text into the Markdown event stream: a paragraph per run
//! of non-blank lines, the lines inside a paragraph joined by soft
//! breaks. Nothing in the text is markup; the writers escape whatever
//! would read as Markdown, so the text comes out as it went in.
//!
//! `parse_into` reads text held whole, and its events borrow from it.
//! `parse_reader` reads UTF-8 a piece at a time and hands each line over
//! as a transient event, so a sink that renders as it goes holds a piece
//! of the input and never the whole of it.

use std::borrow::Cow;
use std::io::{self, Read};

use crate::io::markdown::{Event, EventSink, Tag, TagEnd};

/// The bytes `parse_reader` asks its source for at a time. A line longer
/// than this grows the buffer to hold it.
const PIECE_BYTES: usize = 256 * 1024;

/// Parses `text` and pushes every event into `sink`.
pub fn parse_into<'a>(text: &'a str, sink: &mut dyn EventSink<'a>) {
    let mut paragraph_open = false;
    for line in text.split('\n') {
        push_line(line, &mut paragraph_open, &mut |event| sink.event(event));
    }
    if paragraph_open {
        sink.event(Event::End(TagEnd::Paragraph));
    }
}

/// As `parse_into`, each event transient: for a sink the text does not
/// outlive.
pub fn parse_transient(text: &str, sink: &mut dyn EventSink<'_>) {
    let mut paragraph_open = false;
    push_transient(text, &mut paragraph_open, sink);
    if paragraph_open {
        sink.event(Event::End(TagEnd::Paragraph));
    }
}

/// The events of `text`'s lines, each transient.
fn push_transient(text: &str, paragraph_open: &mut bool, sink: &mut dyn EventSink<'_>) {
    for line in text.split('\n') {
        push_line(line, paragraph_open, &mut |event| sink.transient(event));
    }
}

/// Parses the UTF-8 text `source` yields, a piece at a time, and pushes
/// into `sink` the events `parse_into` pushes for the same text, each as
/// a transient event. A byte-order mark at the start is dropped, and with
/// `replace_nul` every NUL becomes U+FFFD (the caller knows whether the
/// text has one). Bytes that are not UTF-8 are an `InvalidData` error.
pub fn parse_reader(
    source: &mut dyn Read,
    replace_nul: bool,
    sink: &mut dyn EventSink<'_>,
) -> io::Result<()> {
    let mut buffer = vec![0u8; PIECE_BYTES];
    let mut filled = 0usize;
    let mut at_start = true;
    let mut paragraph_open = false;
    loop {
        if filled == buffer.len() {
            buffer.resize(buffer.len() * 2, 0);
        }
        let read = match source.read(&mut buffer[filled..]) {
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let at_end = read == 0;
        let fresh = filled;
        filled += read;
        // Whole lines only: up to the last newline read, or everything
        // once the input has ended. Only the new bytes are searched, so a
        // long line is not searched again each time it grows.
        let last_newline = buffer[fresh..filled]
            .iter()
            .rposition(|byte| *byte == b'\n');
        let (lines_end, consumed) = match last_newline {
            _ if at_end => (filled, filled),
            Some(newline) => (fresh + newline, fresh + newline + 1),
            None => continue,
        };
        let mut bytes = &buffer[..lines_end];
        if at_start {
            bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            at_start = false;
        }
        let text =
            std::str::from_utf8(bytes).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
        let text = if replace_nul && text.contains('\0') {
            Cow::Owned(text.replace('\0', "\u{FFFD}"))
        } else {
            Cow::Borrowed(text)
        };
        push_transient(&text, &mut paragraph_open, sink);
        if at_end {
            break;
        }
        buffer.copy_within(consumed..filled, 0);
        filled -= consumed;
    }
    if paragraph_open {
        sink.event(Event::End(TagEnd::Paragraph));
    }
    Ok(())
}

/// One line's events: a blank line ends the open paragraph, and any other
/// line opens one or continues it after a soft break.
fn push_line<'t>(line: &'t str, paragraph_open: &mut bool, emit: &mut dyn FnMut(Event<'t>)) {
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.trim().is_empty() {
        if *paragraph_open {
            emit(Event::End(TagEnd::Paragraph));
            *paragraph_open = false;
        }
        return;
    }
    if *paragraph_open {
        emit(Event::SoftBreak);
    } else {
        emit(Event::Start(Tag::Paragraph));
        *paragraph_open = true;
    }
    emit(Event::Text(Cow::Borrowed(line)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraphs_from_blank_lines() {
        let mut events: Vec<Event<'_>> = Vec::new();
        parse_into("one\ntwo\n\n\nthree\r\n", &mut events);
        assert_eq!(
            events,
            vec![
                Event::Start(Tag::Paragraph),
                Event::Text(Cow::Borrowed("one")),
                Event::SoftBreak,
                Event::Text(Cow::Borrowed("two")),
                Event::End(TagEnd::Paragraph),
                Event::Start(Tag::Paragraph),
                Event::Text(Cow::Borrowed("three")),
                Event::End(TagEnd::Paragraph),
            ]
        );
    }

    #[test]
    fn empty_text_is_no_events() {
        let mut events: Vec<Event<'_>> = Vec::new();
        parse_into("\n  \n", &mut events);
        assert!(events.is_empty());
    }

    /// Yields its bytes a few at a time, the count changing from read to
    /// read, so lines, line endings and characters are cut everywhere.
    struct Trickle<'a> {
        bytes: &'a [u8],
        step: usize,
    }

    impl Read for Trickle<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.step = self.step % 7 + 1;
            let count = self.step.min(self.bytes.len()).min(buffer.len());
            buffer[..count].copy_from_slice(&self.bytes[..count]);
            self.bytes = &self.bytes[count..];
            Ok(count)
        }
    }

    fn streamed(text: &str, replace_nul: bool) -> Vec<Event<'static>> {
        let mut events: Vec<Event<'static>> = Vec::new();
        let mut source = Trickle {
            bytes: text.as_bytes(),
            step: 0,
        };
        parse_reader(&mut source, replace_nul, &mut events).unwrap();
        events
    }

    #[test]
    fn a_reader_gives_the_events_of_the_whole_text() {
        let long_line = "long étoile ".repeat(60_000);
        let texts = [
            "",
            "\n",
            "one",
            "one\n",
            "one\ntwo\n\n\nthree\r\n",
            "\r\n\r\nfirst\r\nsecond\r\n \t \r\nthird",
            "日本語の行\n次の行\n\n\u{3000}\n終わり",
            "trailing blank\n\n",
            "a\rb\r\n\rc\n",
            long_line.as_str(),
        ];
        for text in texts {
            let mut whole: Vec<Event<'_>> = Vec::new();
            parse_into(text, &mut whole);
            assert_eq!(
                streamed(text, false),
                whole,
                "{:?}",
                &text[..text.len().min(40)]
            );
        }
    }

    #[test]
    fn a_reader_drops_the_mark_and_replaces_nul_when_asked() {
        let mut expected: Vec<Event<'_>> = Vec::new();
        parse_into("a\u{FFFD}b\nc", &mut expected);
        assert_eq!(streamed("\u{FEFF}a\0b\nc", true), expected);
        let mut kept: Vec<Event<'_>> = Vec::new();
        parse_into("a\0b\nc", &mut kept);
        assert_eq!(streamed("a\0b\nc", false), kept);
    }

    #[test]
    fn a_reader_refuses_bytes_that_are_not_utf8() {
        let mut events: Vec<Event<'static>> = Vec::new();
        let mut source: &[u8] = b"fine\n\xFF\xFE\n";
        let error = parse_reader(&mut source, false, &mut events).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
