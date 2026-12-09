//! Renders Markdown events as plain text meant to be read as is: no
//! markup, structure kept with indentation and list markers, links shown
//! as `text (url)`, tables as aligned columns, footnotes numbered and
//! listed at the end.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;

use crate::io::markdown::{Event, EventSink, Tag, TagEnd};

const FLUSH_THRESHOLD: usize = 64 * 1024;

/// Renders `events` into `out`.
pub fn push_text<'a, I: Iterator<Item = Event<'a>>>(out: &mut String, events: I) {
    let mut writer = TextWriter::new(std::mem::take(out), None);
    for event in events {
        writer.event(event);
    }
    writer.render_footnotes();
    *out = writer.out;
}

/// A list item's marker: `- `, or a number as `12. `.
#[derive(Clone, Copy)]
enum Marker {
    Bullet,
    Number(u64),
}

impl Marker {
    /// The marker's length as written.
    fn width(self) -> usize {
        match self {
            Marker::Bullet => 2,
            Marker::Number(number) => {
                let mut digits = 1usize;
                let mut rest = number / 10;
                while rest > 0 {
                    digits += 1;
                    rest /= 10;
                }
                digits + 2
            }
        }
    }
}

struct Container {
    /// Spaces at the start of every line inside.
    indent: usize,
    /// Written instead of the indent on the first line inside, then cleared.
    marker: Option<Marker>,
    has_block: bool,
    /// Blocks inside are separated by a blank line.
    loose: bool,
    /// Number of the next item, for an ordered list container.
    next_number: Option<u64>,
    is_list: bool,
}

/// The table being read: its cells are held until it ends, since a
/// column is as wide as its widest cell. The vectors and the two buffers
/// are kept from one table to the next.
#[derive(Default)]
struct Table {
    open: bool,
    /// Every finished cell's text, one after the other.
    text: String,
    /// Where each cell ends in `text`, and its width in characters.
    cells: Vec<(usize, usize)>,
    /// How many cells came before each row.
    rows: Vec<usize>,
    widths: Vec<usize>,
    /// Text written before the table started, put back when it ends.
    outer: String,
    /// The buffer cells are written in, kept while no table is open.
    cell: String,
}

struct Footnote {
    number: usize,
    body: Option<String>,
}

pub struct TextWriter<'o> {
    out: String,
    sink: Option<&'o mut dyn io::Write>,
    error: Option<io::Error>,
    containers: Vec<Container>,
    at_line_start: bool,
    /// Byte offset in `out` where each open link's text starts, and in
    /// `destinations` where its destination does, innermost last.
    links: Vec<(usize, usize)>,
    destinations: String,
    image_depth: usize,
    table: Table,
    in_html_block: bool,
    footnotes: Vec<Footnote>,
    /// Where each label is in `footnotes`.
    footnote_indexes: HashMap<String, usize>,
    /// Footnotes numbered so far.
    numbered: usize,
    /// While rendering a footnote definition: its label and the main
    /// output swapped out so the body lands in its own buffer.
    capture: Option<(String, String)>,
}

impl<'o> TextWriter<'o> {
    /// A writer that flushes to `sink` as it goes.
    pub fn streaming(sink: &'o mut dyn io::Write) -> TextWriter<'o> {
        TextWriter::new(String::with_capacity(FLUSH_THRESHOLD), Some(sink))
    }

    #[inline(never)]
    fn new(out: String, sink: Option<&'o mut dyn io::Write>) -> TextWriter<'o> {
        TextWriter {
            out,
            sink,
            error: None,
            containers: vec![Container {
                indent: 0,
                marker: None,
                has_block: false,
                loose: true,
                next_number: None,
                is_list: false,
            }],
            at_line_start: true,
            links: Vec::new(),
            destinations: String::new(),
            image_depth: 0,
            table: Table::default(),
            in_html_block: false,
            footnotes: Vec::new(),
            footnote_indexes: HashMap::new(),
            numbered: 0,
            capture: None,
        }
    }

    /// Writes the footnotes and the last chunk, and reports the first I/O
    /// error met along the way.
    pub fn finish(mut self) -> io::Result<()> {
        if let Some(error) = self.error.take() {
            return Err(error);
        }
        self.render_footnotes();
        self.flush_all()
    }

    fn flush_all(&mut self) -> io::Result<()> {
        let sink = match self.sink.as_mut() {
            Some(sink) => sink,
            None => return Ok(()),
        };
        if self.out.is_empty() {
            return Ok(());
        }
        sink.write_all(self.out.as_bytes())?;
        self.out.clear();
        Ok(())
    }

    /// Flushes at a line end when nothing still refers to buffer offsets.
    fn flush_if_full(&mut self) {
        let safe = self.links.is_empty() && !self.table.open && self.capture.is_none();
        if !safe || self.out.len() < FLUSH_THRESHOLD || self.error.is_some() {
            return;
        }
        if let Err(error) = self.flush_all() {
            self.error = Some(error);
        }
    }

    // ----- lines and blocks -----

    fn begin_content(&mut self) {
        if !self.at_line_start {
            return;
        }
        self.at_line_start = false;
        for container in &mut self.containers {
            match container.marker.take() {
                Some(Marker::Bullet) => self.out.push_str("- "),
                Some(Marker::Number(number)) => {
                    let _ = write!(self.out, "{number}. ");
                }
                None => push_spaces(&mut self.out, container.indent),
            }
        }
    }

    fn end_line(&mut self) {
        self.out.push('\n');
        self.at_line_start = true;
        self.flush_if_full();
    }

    fn close_open_line(&mut self) {
        if !self.at_line_start {
            self.end_line();
        }
    }

    fn begin_block(&mut self) {
        let parent = match self.containers.last_mut() {
            Some(parent) => parent,
            None => return,
        };
        let needs_separator = parent.has_block;
        let loose = parent.loose;
        parent.has_block = true;
        if needs_separator {
            self.close_open_line();
            if loose {
                self.end_line();
            }
        }
    }

    fn push_container(
        &mut self,
        indent: usize,
        marker: Option<Marker>,
        loose: bool,
        is_list: bool,
        next_number: Option<u64>,
    ) {
        self.containers.push(Container {
            indent,
            marker,
            has_block: false,
            loose,
            next_number,
            is_list,
        });
    }

    fn pop_container(&mut self) {
        let is_empty = self
            .containers
            .last()
            .is_some_and(|container| !container.has_block && container.marker.is_some());
        if is_empty {
            self.begin_content();
            let trimmed_len = self.out.trim_end_matches(' ').len();
            self.out.truncate(trimmed_len);
        }
        self.close_open_line();
        self.containers.pop();
    }

    // ----- events -----

    fn event(&mut self, event: Event<'_>) {
        if self.in_html_block {
            if let Event::End(TagEnd::HtmlBlock) = event {
                self.in_html_block = false;
            }
            return;
        }
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) | Event::Code(text) => {
                self.begin_content();
                self.out.push_str(&text);
            }
            Event::Html(_) | Event::InlineHtml(_) => {}
            Event::SoftBreak | Event::HardBreak => {
                if self.table.open || self.image_depth > 0 {
                    self.out.push(' ');
                } else {
                    self.end_line();
                }
            }
            Event::Rule => {
                self.begin_block();
                self.begin_content();
                self.out.push_str("* * *");
                self.end_line();
            }
            Event::FootnoteReference(label) => {
                self.begin_content();
                let number = self.footnote_number(&label);
                let _ = write!(self.out, "[{number}]");
            }
            Event::TaskListMarker(checked) => {
                self.begin_content();
                self.out.push_str(if checked { "[x] " } else { "[ ] " });
            }
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::Heading(_) | Tag::CodeBlock(_) => self.begin_block(),
            Tag::HtmlBlock => self.in_html_block = true,
            Tag::BlockQuote => {
                self.begin_block();
                self.push_container(2, None, true, false, None);
            }
            Tag::List { start, tight } => {
                self.begin_block();
                self.push_container(0, None, !tight, true, start);
            }
            Tag::Item => {
                self.begin_block();
                let marker = self.next_item_marker();
                let indent = marker.width();
                let loose = self.containers.last().is_some_and(|list| list.loose);
                self.push_container(indent, Some(marker), loose, false, None);
            }
            Tag::FootnoteDefinition(label) => {
                let body = std::mem::take(&mut self.out);
                self.capture = Some((label.into_owned(), body));
                self.push_container(0, None, true, false, None);
                self.at_line_start = true;
            }
            Tag::Table(_) => {
                self.begin_block();
                // A table inside a table replaces it, as it always has.
                let table = &mut self.table;
                table.outer = std::mem::take(&mut self.out);
                self.out = std::mem::take(&mut table.cell);
                self.out.clear();
                table.text.clear();
                table.cells.clear();
                table.rows.clear();
                table.open = true;
                self.at_line_start = false;
            }
            Tag::TableHead | Tag::TableRow => {
                if self.table.open {
                    self.table.rows.push(self.table.cells.len());
                }
            }
            Tag::TableCell => self.out.clear(),
            Tag::Emphasis | Tag::Strong | Tag::Strikethrough => self.begin_content(),
            Tag::Link { destination, .. } => {
                self.begin_content();
                self.links.push((self.out.len(), self.destinations.len()));
                self.destinations.push_str(&destination);
            }
            Tag::Image { .. } => {
                self.begin_content();
                self.image_depth += 1;
            }
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.close_open_line(),
            TagEnd::CodeBlock => self.close_open_line(),
            TagEnd::HtmlBlock => {}
            TagEnd::BlockQuote | TagEnd::Item => self.pop_container(),
            TagEnd::List(_) => self.pop_container(),
            TagEnd::FootnoteDefinition => {
                self.close_open_line();
                self.containers.pop();
                self.end_footnote_definition();
            }
            TagEnd::Table => self.render_table(),
            TagEnd::TableHead | TagEnd::TableRow => {}
            TagEnd::TableCell => {
                let table = &mut self.table;
                if table.open && !table.rows.is_empty() {
                    table.text.push_str(&self.out);
                    let width = self.out.chars().count();
                    table.cells.push((table.text.len(), width));
                }
                self.out.clear();
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => {}
            TagEnd::Link => {
                if let Some((start, destination_start)) = self.links.pop() {
                    let destination = &self.destinations[destination_start..];
                    let text = &self.out[start.min(self.out.len())..];
                    let show_destination = !destination.is_empty() && text != destination;
                    if show_destination {
                        self.out.push_str(" (");
                        self.out.push_str(destination);
                        self.out.push(')');
                    }
                    self.destinations.truncate(destination_start);
                }
            }
            TagEnd::Image => self.image_depth = self.image_depth.saturating_sub(1),
        }
    }

    fn next_item_marker(&mut self) -> Marker {
        let list = self
            .containers
            .last_mut()
            .filter(|container| container.is_list);
        match list.and_then(|list| list.next_number.as_mut()) {
            Some(number) => {
                let marker = Marker::Number(*number);
                *number = number.wrapping_add(1);
                marker
            }
            None => Marker::Bullet,
        }
    }

    /// Pads every column to its widest cell and separates columns with two
    /// spaces; a line of dashes sits under the header row.
    fn render_table(&mut self) {
        if !self.table.open {
            return;
        }
        let mut table = std::mem::take(&mut self.table);
        table.open = false;
        table.cell = std::mem::replace(&mut self.out, std::mem::take(&mut table.outer));
        self.at_line_start = true;
        let cell_count = table.cells.len();
        table.widths.clear();
        for (row_index, row_start) in table.rows.iter().enumerate() {
            let row_end = table.rows.get(row_index + 1).copied().unwrap_or(cell_count);
            for (column, cell) in table.cells[*row_start..row_end].iter().enumerate() {
                match table.widths.get_mut(column) {
                    Some(width) => *width = (*width).max(cell.1),
                    None => table.widths.push(cell.1),
                }
            }
        }
        for (row_index, row_start) in table.rows.iter().enumerate() {
            let row_end = table.rows.get(row_index + 1).copied().unwrap_or(cell_count);
            self.begin_content();
            self.write_table_row(&table, *row_start, row_end);
            self.end_line();
            if row_index == 0 {
                self.begin_content();
                for (index, width) in table.widths.iter().enumerate() {
                    if index > 0 {
                        self.out.push_str("  ");
                    }
                    for _ in 0..(*width).max(1) {
                        self.out.push('-');
                    }
                }
                self.end_line();
            }
        }
        self.table = table;
    }

    /// The cells `from..to` of `table`, each but the last padded to its
    /// column's width.
    fn write_table_row(&mut self, table: &Table, from: usize, to: usize) {
        let mut text_start = match from.checked_sub(1) {
            Some(before) => table.cells[before].0,
            None => 0,
        };
        for (column, cell) in table.cells[from..to].iter().enumerate() {
            let (text_end, width) = *cell;
            if column > 0 {
                self.out.push_str("  ");
            }
            self.out.push_str(&table.text[text_start..text_end]);
            text_start = text_end;
            if from + column + 1 < to {
                push_spaces(&mut self.out, table.widths[column].saturating_sub(width));
            }
        }
    }

    // ----- footnotes -----

    /// Where `label`'s footnote is, added unnumbered when it is new.
    fn footnote_index(&mut self, label: &str) -> usize {
        if let Some(index) = self.footnote_indexes.get(label) {
            return *index;
        }
        let index = self.footnotes.len();
        self.footnotes.push(Footnote {
            number: 0,
            body: None,
        });
        self.footnote_indexes.insert(label.to_string(), index);
        index
    }

    fn footnote_number(&mut self, label: &str) -> usize {
        let index = self.footnote_index(label);
        if self.footnotes[index].number == 0 {
            self.numbered += 1;
            self.footnotes[index].number = self.numbered;
        }
        self.footnotes[index].number
    }

    fn end_footnote_definition(&mut self) {
        let (label, main_output) = match self.capture.take() {
            Some(capture) => capture,
            None => return,
        };
        let body = std::mem::replace(&mut self.out, main_output);
        self.at_line_start = self.out.is_empty() || self.out.ends_with('\n');
        let index = self.footnote_index(&label);
        self.footnotes[index].body = Some(body);
    }

    /// Referenced footnotes, in number order, each as `[n] body`.
    fn render_footnotes(&mut self) {
        let mut referenced: Vec<usize> = (0..self.footnotes.len())
            .filter(|index| self.footnotes[*index].number > 0)
            .filter(|index| self.footnotes[*index].body.is_some())
            .collect();
        if referenced.is_empty() {
            return;
        }
        crate::order::sort_by_key(&mut referenced, |index| self.footnotes[*index].number);
        self.close_open_line();
        self.end_line();
        for index in referenced {
            let number = self.footnotes[index].number;
            let body = self.footnotes[index].body.take().unwrap_or_default();
            let marker = format!("[{number}] ");
            let indent = " ".repeat(marker.len());
            for (line_index, line) in body.trim_end_matches('\n').split('\n').enumerate() {
                if line_index == 0 {
                    self.out.push_str(&marker);
                } else if !line.is_empty() {
                    self.out.push_str(&indent);
                }
                self.out.push_str(line);
                self.out.push('\n');
            }
        }
        self.at_line_start = true;
    }
}

/// Appends `count` spaces.
fn push_spaces(out: &mut String, count: usize) {
    const SPACES: &str = "                                ";
    let mut left = count;
    while left > 0 {
        let run = left.min(SPACES.len());
        out.push_str(&SPACES[..run]);
        left -= run;
    }
}

impl<'a> EventSink<'a> for TextWriter<'_> {
    fn event(&mut self, event: Event<'a>) {
        self.transient(event);
    }

    fn transient(&mut self, event: Event<'_>) {
        if self.error.is_some() {
            return;
        }
        TextWriter::event(self, event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::markdown::Parser;

    fn render(source: &str) -> String {
        let mut out = String::new();
        push_text(&mut out, Parser::new(source));
        out
    }

    #[test]
    fn drops_markup_and_keeps_structure() {
        let out = render(
            "# Title\n\nSome *text* with a [link](https://x.y).\n\n- one\n- two\n  - nested\n\n1. a\n2. b\n",
        );
        assert_eq!(
            out,
            "Title\n\nSome text with a link (https://x.y).\n\n- one\n- two\n  - nested\n\n1. a\n2. b\n"
        );
    }

    #[test]
    fn tables_align_columns() {
        let out = render("| a | bbb |\n|---|---|\n| cc | d |\n");
        assert_eq!(out, "a   bbb\n--  ---\ncc  d\n");
    }

    #[test]
    fn footnotes_are_numbered_and_listed() {
        let out = render("Text[^n].\n\n[^n]: The note.\n");
        assert_eq!(out, "Text[1].\n\n[1] The note.\n");
    }
}
