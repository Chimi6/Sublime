//! Block structure. One pass over the lines builds a tree of open blocks the
//! way the CommonMark specification's appendix describes: match the open
//! containers, try new block starts, then add the line's text to the tip.
//! Inline content stays as text here; `inline` parses it later.

use std::collections::HashMap;

use super::Alignment;
use crate::io::scan::{find_byte, find_line_ending};

use super::scan::{
    normalize_label, parse_reference_definition, scan_html_block_end, scan_html_block_start,
};

const TAB_STOP: usize = 4;
const CODE_INDENT: usize = 4;

/// Which extensions are enabled. Everything is on by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub tables: bool,
    pub strikethrough: bool,
    pub task_lists: bool,
    pub autolinks: bool,
    pub tagfilter: bool,
    pub footnotes: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            tables: true,
            strikethrough: true,
            task_lists: true,
            autolinks: true,
            tagfilter: true,
            footnotes: true,
        }
    }
}

/// A table cell: a trimmed range of the source, or an owned string when a
/// `\|` escape had to be resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cell {
    Range(usize, usize),
    Owned(String),
}

impl Cell {
    pub fn text<'a>(self, source: &'a str) -> std::borrow::Cow<'a, str> {
        match self {
            Cell::Range(start, end) => std::borrow::Cow::Borrowed(&source[start..end]),
            Cell::Owned(text) => std::borrow::Cow::Owned(text),
        }
    }
}

/// The block parser reads this much of a document: offsets into it are
/// kept in 40 bits, so every `Line` is 12 bytes. Text past the first
/// tebibyte, which no machine holds as one string, is not read.
const SOURCE_LIMIT: u64 = (1 << 40) - 1;

/// One line of a leaf block's text: a byte range of the source plus spaces
/// synthesized from a partially consumed tab. Nothing is copied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    start_low: u32,
    end_low: u32,
    /// Bits 32 to 39 of the start (low byte) and of the end (high byte).
    high: u16,
    pub leading_spaces: u8,
}

impl Line {
    pub fn new(start: usize, end: usize, leading_spaces: u8) -> Line {
        let start_high = (start as u64 >> 32) as u16 & 0xFF;
        let end_high = (end as u64 >> 32) as u16 & 0xFF;
        Line {
            start_low: start as u32,
            end_low: end as u32,
            high: start_high | (end_high << 8),
            leading_spaces,
        }
    }

    pub fn start(&self) -> usize {
        let high = u64::from(self.high & 0xFF) << 32;
        (high | u64::from(self.start_low)) as usize
    }

    pub fn end(&self) -> usize {
        let high = u64::from(self.high >> 8) << 32;
        (high | u64::from(self.end_low)) as usize
    }

    pub fn text<'a>(&self, source: &'a str) -> std::borrow::Cow<'a, str> {
        let text = &source[self.start()..self.end()];
        if self.leading_spaces == 0 {
            return std::borrow::Cow::Borrowed(text);
        }
        let mut owned = String::with_capacity(text.len() + usize::from(self.leading_spaces));
        for _ in 0..self.leading_spaces {
            owned.push(' ');
        }
        owned.push_str(text);
        std::borrow::Cow::Owned(owned)
    }

    pub fn len(&self) -> usize {
        self.end() - self.start() + usize::from(self.leading_spaces)
    }

    pub fn is_blank(&self, source: &str) -> bool {
        source.as_bytes()[self.start()..self.end()]
            .iter()
            .copied()
            .all(|byte| byte == b' ' || byte == b'\t')
    }
}

/// Joins lines with `\n`, borrowing whenever the lines are contiguous in
/// the source.
pub fn join_lines<'a>(source: &'a str, lines: &[Line]) -> std::borrow::Cow<'a, str> {
    let first = match lines.first() {
        Some(first) => first,
        None => return std::borrow::Cow::Borrowed(""),
    };
    // Lines that sit back to back in the source, separated by a single
    // `\n`, are already the joined text; that is every top-level paragraph.
    let mut contiguous = first.leading_spaces == 0;
    let mut previous_end = first.end();
    for line in &lines[1..] {
        let adjacent = line.leading_spaces == 0
            && line.start() == previous_end + 1
            && source.as_bytes().get(previous_end) == Some(&b'\n');
        if !adjacent {
            contiguous = false;
            break;
        }
        previous_end = line.end();
    }
    if contiguous {
        return std::borrow::Cow::Borrowed(&source[first.start()..previous_end]);
    }
    let total: usize = lines.iter().map(|line| line.len() + 1).sum();
    let mut joined = String::with_capacity(total);
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            joined.push('\n');
        }
        joined.push_str(&line.text(source));
    }
    std::borrow::Cow::Owned(joined)
}

/// What a block is, in eight bytes and owning nothing: a document is
/// mostly nodes, and each is read once per line while it is open. Text
/// a kind needs (a fence's info string, a table's rows, a footnote's
/// label) stays in the node's lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Document,
    BlockQuote,
    List {
        ordered: bool,
        /// At most nine digits, so it fits.
        start: u32,
        /// Bullet character, or the delimiter (`.` or `)`) for ordered lists.
        marker: u8,
        tight: bool,
    },
    Item {
        marker_offset: u16,
        padding: u16,
    },
    Paragraph,
    Heading {
        level: u8,
        setext: bool,
    },
    ThematicBreak,
    IndentedCode,
    /// Once closed, `has_info` says the line before the node's lines is
    /// the rest of the opening fence: the info string.
    FencedCode {
        fence_char: u8,
        fence_length: u16,
        fence_offset: u8,
        has_info: bool,
    },
    HtmlBlock {
        kind: u8,
    },
    /// Its lines are the header row, a line that is not text, then the
    /// body rows, each from its first non-blank byte; cells are split when
    /// the table is rendered. The second line is the range of
    /// `Document::alignments` that holds one alignment for each column.
    Table,
    /// Its one line is the label.
    FootnoteDefinition,
}

/// Index meaning "no node" in the sibling and parent links.
pub const NONE: u32 = u32::MAX;

#[derive(Debug)]
pub struct Node {
    pub kind: Kind,
    pub parent: u32,
    pub first_child: u32,
    pub last_child: u32,
    pub next_sibling: u32,
    /// This block's text lines: a range of `Document::lines`.
    pub lines_start: u32,
    pub lines_len: u32,
    pub open: bool,
    pub last_line_blank: bool,
    /// Set when a paragraph turned out to hold only reference definitions.
    pub deleted: bool,
}

impl Node {
    /// An open, childless node; `add_child` fills in the rest in place.
    const TEMPLATE: Node = Node {
        kind: Kind::Document,
        parent: NONE,
        first_child: NONE,
        last_child: NONE,
        next_sibling: NONE,
        lines_start: 0,
        lines_len: 0,
        open: true,
        last_line_blank: false,
        deleted: false,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub destination: String,
    pub title: String,
}

pub struct Document {
    pub nodes: Vec<Node>,
    /// Every leaf block's lines, contiguous per block. One arena instead of
    /// a vector per node.
    pub lines: Vec<Line>,
    /// Every table's column alignments, one table after the other.
    pub alignments: Vec<Alignment>,
    pub references: HashMap<String, Reference>,
    pub footnote_labels: HashMap<String, String>,
    pub options: Options,
}

impl Document {
    pub fn lines_of(&self, node: usize) -> &[Line] {
        let start = self.nodes[node].lines_start as usize;
        let end = start + self.nodes[node].lines_len as usize;
        &self.lines[start..end]
    }

    /// Children of `node` in order.
    pub fn children(&self, node: usize) -> Children<'_> {
        Children {
            document: self,
            next: self.nodes[node].first_child,
        }
    }
}

pub struct Children<'d> {
    document: &'d Document,
    next: u32,
}

impl Iterator for Children<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.next == NONE {
            return None;
        }
        let current = self.next as usize;
        self.next = self.document.nodes[current].next_sibling;
        Some(current)
    }
}

/// Feeds the document to the block parser one line at a time. Lines end
/// at `\n`, `\r\n`, or `\r`; a final unterminated line counts, and a
/// terminator at the very end does not add an empty line.
pub fn parse(text: &str, options: Options) -> Document {
    let text = within_limit(text);
    let bytes = text.as_bytes();
    let estimated_lines = bytes.len() / 40 + 1;
    let mut parser = BlockParser::new(text, options, estimated_lines);
    let mut start = 0usize;
    while start < bytes.len() {
        let (end, next) = match find_line_ending(&bytes[start..]) {
            Some(relative) => {
                let end = start + relative;
                let mut next = end + 1;
                if bytes[end] == b'\r' && next < bytes.len() && bytes[next] == b'\n' {
                    next += 1;
                }
                (end, next)
            }
            None => (bytes.len(), bytes.len()),
        };
        parser.process_line(start, &text[start..end]);
        start = next;
    }
    parser.finish()
}

/// The part of `text` whose offsets fit a `Line`: all of it, in practice.
fn within_limit(text: &str) -> &str {
    if text.len() as u64 <= SOURCE_LIMIT {
        return text;
    }
    let mut end = SOURCE_LIMIT as usize;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Bytes a line that starts or interrupts a block can begin with, once
/// its indentation is skipped: every block marker, a table delimiter
/// row's `|`, `-`, and `:`, and a digit. A line that begins with any
/// other byte is paragraph text wherever it lands.
const STARTS_BLOCK: [bool; 256] = {
    let mut table = [false; 256];
    let markers = b">#`~<=-*_[+|:0123456789";
    let mut index = 0usize;
    while index < markers.len() {
        table[markers[index] as usize] = true;
        index += 1;
    }
    table
};

struct BlockParser<'s> {
    source: &'s str,
    options: Options,
    nodes: Vec<Node>,
    lines: Vec<Line>,
    /// The deepest open block.
    tip: usize,
    references: HashMap<String, Reference>,
    footnote_labels: HashMap<String, String>,
    // Per-line scanning state.
    offset: usize,
    column: usize,
    partially_consumed_tab: bool,
    first_nonspace: usize,
    first_nonspace_column: usize,
    indent: usize,
    blank: bool,
    /// Nodes there were before the current line: a node at or past this
    /// index was opened by it.
    nodes_before_line: usize,
    try_open_table_result: usize,
    /// Reused by every delimiter row and header that is tried.
    cells: Vec<Cell>,
    alignments: Vec<Alignment>,
    /// The alignments of the tables opened so far.
    table_alignments: Vec<Alignment>,
}

impl<'s> BlockParser<'s> {
    fn new(source: &'s str, options: Options, line_count: usize) -> Self {
        let root = Node {
            kind: Kind::Document,
            parent: NONE,
            first_child: NONE,
            last_child: NONE,
            next_sibling: NONE,
            lines_start: 0,
            lines_len: 0,
            open: true,
            last_line_blank: false,
            deleted: false,
        };
        let mut nodes = Vec::with_capacity(line_count + line_count / 4 + 8);
        nodes.push(root);
        BlockParser {
            source,
            options,
            nodes,
            lines: Vec::with_capacity(line_count),
            tip: 0,
            references: HashMap::new(),
            footnote_labels: HashMap::new(),
            offset: 0,
            column: 0,
            partially_consumed_tab: false,
            first_nonspace: 0,
            first_nonspace_column: 0,
            indent: 0,
            blank: false,
            nodes_before_line: 0,
            try_open_table_result: 0,
            cells: Vec::new(),
            alignments: Vec::new(),
            table_alignments: Vec::new(),
        }
    }

    fn finish(mut self) -> Document {
        while let Some(parent) = self.finalize(self.tip) {
            self.tip = parent;
        }
        Document {
            nodes: self.nodes,
            lines: self.lines,
            alignments: self.table_alignments,
            references: self.references,
            footnote_labels: self.footnote_labels,
            options: self.options,
        }
    }

    // ----- line scanning helpers -----

    fn peek(&self, line: &[u8], at: usize) -> u8 {
        line.get(at).copied().unwrap_or(b'\n')
    }

    fn advance_offset(&mut self, line: &[u8], mut count: usize, columns: bool) {
        while count > 0 && self.offset < line.len() {
            let byte = line[self.offset];
            if byte == b'\t' {
                let chars_to_tab = TAB_STOP - (self.column % TAB_STOP);
                if columns {
                    self.partially_consumed_tab = chars_to_tab > count;
                    let chars_to_advance = chars_to_tab.min(count);
                    self.column += chars_to_advance;
                    if !self.partially_consumed_tab {
                        self.offset += 1;
                    }
                    count -= chars_to_advance;
                } else {
                    self.partially_consumed_tab = false;
                    self.column += chars_to_tab;
                    self.offset += 1;
                    count -= 1;
                }
            } else {
                self.partially_consumed_tab = false;
                self.offset += 1;
                self.column += 1;
                count -= 1;
            }
        }
    }

    fn find_first_nonspace(&mut self, line: &[u8]) {
        let mut chars_to_tab = TAB_STOP - (self.column % TAB_STOP);
        self.first_nonspace = self.offset;
        self.first_nonspace_column = self.column;
        loop {
            match line.get(self.first_nonspace) {
                Some(b' ') => {
                    self.first_nonspace += 1;
                    self.first_nonspace_column += 1;
                    chars_to_tab -= 1;
                    if chars_to_tab == 0 {
                        chars_to_tab = TAB_STOP;
                    }
                }
                Some(b'\t') => {
                    self.first_nonspace += 1;
                    self.first_nonspace_column += chars_to_tab;
                    chars_to_tab = TAB_STOP;
                }
                _ => break,
            }
        }
        self.indent = self.first_nonspace_column - self.column;
        self.blank = self.first_nonspace >= line.len();
    }

    // ----- tree helpers -----

    fn kind(&self, node: usize) -> Kind {
        self.nodes[node].kind
    }

    fn last_open_child(&self, node: usize) -> Option<usize> {
        let last = self.nodes[node].last_child;
        if last == NONE {
            return None;
        }
        let last = last as usize;
        if self.nodes[last].open {
            Some(last)
        } else {
            None
        }
    }

    fn can_contain(&self, parent: usize, child: Kind) -> bool {
        match self.kind(parent) {
            Kind::Document | Kind::BlockQuote | Kind::Item { .. } | Kind::FootnoteDefinition => {
                !matches!(child, Kind::Item { .. })
            }
            Kind::List { .. } => matches!(child, Kind::Item { .. }),
            _ => false,
        }
    }

    fn accepts_lines(&self, node: usize) -> bool {
        matches!(
            self.kind(node),
            Kind::Paragraph
                | Kind::Heading { .. }
                | Kind::IndentedCode
                | Kind::FencedCode { .. }
                | Kind::HtmlBlock { .. }
                | Kind::Table
        )
    }

    fn add_child(&mut self, mut parent: usize, kind: Kind) -> usize {
        while !self.can_contain(parent, kind) {
            parent = match self.finalize(parent) {
                Some(grandparent) => grandparent,
                None => break,
            };
        }
        // Push a constant template and fill the slot in place: building the
        // node on the stack and copying it stalls on store forwarding.
        let index = self.nodes.len();
        self.nodes.push(Node::TEMPLATE);
        let node = &mut self.nodes[index];
        node.kind = kind;
        node.parent = parent as u32;
        let last = self.nodes[parent].last_child;
        if last == NONE {
            self.nodes[parent].first_child = index as u32;
        } else {
            self.nodes[last as usize].next_sibling = index as u32;
        }
        self.nodes[parent].last_child = index as u32;
        index
    }

    /// Appends a line to `node`, which must be the block currently
    /// receiving lines, so its lines stay contiguous in the arena.
    fn push_line(&mut self, node: usize, line: Line) {
        if self.nodes[node].lines_len == 0 {
            self.nodes[node].lines_start = self.lines.len() as u32;
        }
        self.lines.push(line);
        self.nodes[node].lines_len += 1;
    }

    fn node_lines(&self, node: usize) -> &[Line] {
        let start = self.nodes[node].lines_start as usize;
        let end = start + self.nodes[node].lines_len as usize;
        &self.lines[start..end]
    }

    fn add_line(&mut self, node: usize, line_start: usize, line: &[u8]) {
        let mut start = line_start + self.offset;
        let mut leading_spaces = 0u8;
        if self.partially_consumed_tab {
            start += 1;
            leading_spaces = (TAB_STOP - (self.column % TAB_STOP)) as u8;
        }
        let end = line_start + line.len();
        let start = start.min(end);
        self.push_line(node, Line::new(start, end, leading_spaces));
    }

    /// Closes `node`, post-processing its content. Returns its parent.
    fn finalize(&mut self, node: usize) -> Option<usize> {
        let parent = match self.nodes[node].parent {
            NONE => None,
            parent => Some(parent as usize),
        };
        if !self.nodes[node].open {
            return parent;
        }
        self.nodes[node].open = false;
        match self.nodes[node].kind {
            Kind::Paragraph => {
                let has_content = self.resolve_reference_definitions(node);
                if !has_content {
                    self.nodes[node].deleted = true;
                }
            }
            Kind::IndentedCode => {
                while let Some(last) = self.node_lines(node).last() {
                    if !last.is_blank(self.source) {
                        break;
                    }
                    self.nodes[node].lines_len -= 1;
                }
            }
            Kind::FencedCode { .. } => {
                // The first line is the rest of the opening fence.
                if self.nodes[node].lines_len > 0 {
                    self.nodes[node].lines_start += 1;
                    self.nodes[node].lines_len -= 1;
                    if let Kind::FencedCode { has_info, .. } = &mut self.nodes[node].kind {
                        *has_info = true;
                    }
                }
            }
            Kind::List { .. } => self.finalize_list(node),
            _ => {}
        }
        parent
    }

    fn finalize_list(&mut self, list: usize) {
        let mut tight = true;
        let mut item = self.nodes[list].first_child;
        while item != NONE {
            let item_index = item as usize;
            let is_last_item = self.nodes[item_index].next_sibling == NONE;
            if self.nodes[item_index].last_line_blank && !is_last_item {
                tight = false;
                break;
            }
            let mut child = self.nodes[item_index].first_child;
            while child != NONE {
                let child_index = child as usize;
                let is_last_child = self.nodes[child_index].next_sibling == NONE;
                if self.ends_with_blank_line(child_index) && (!is_last_item || !is_last_child) {
                    tight = false;
                    break;
                }
                child = self.nodes[child_index].next_sibling;
            }
            if !tight {
                break;
            }
            item = self.nodes[item_index].next_sibling;
        }
        if let Kind::List { tight: slot, .. } = &mut self.nodes[list].kind {
            *slot = tight;
        }
    }

    fn ends_with_blank_line(&self, mut node: usize) -> bool {
        loop {
            if self.nodes[node].last_line_blank {
                return true;
            }
            match self.kind(node) {
                Kind::List { .. } | Kind::Item { .. } => {
                    let last = self.nodes[node].last_child;
                    if last == NONE {
                        return false;
                    }
                    node = last as usize;
                }
                _ => return false,
            }
        }
    }

    /// Consumes leading link reference definitions from a paragraph.
    /// Returns whether any content remains.
    fn resolve_reference_definitions(&mut self, node: usize) -> bool {
        loop {
            let lines = self.node_lines(node);
            let first = match lines.first() {
                Some(first) => *first,
                None => break,
            };
            let opens_label = first.end() > first.start()
                && self.source.as_bytes().get(first.start()) == Some(&b'[');
            if first.leading_spaces > 0 || !opens_label {
                break;
            }
            if !self.has_label_close(node) {
                break;
            }
            let mut joined = join_lines(self.source, lines).into_owned();
            joined.push('\n');
            let parsed = match parse_reference_definition(&joined) {
                Some(parsed) => parsed,
                None => break,
            };
            let (label, destination, title, consumed) = parsed;
            let key = normalize_label(&label);
            self.references
                .entry(key)
                .or_insert(Reference { destination, title });
            // The definition always ends at a line end, so drop whole lines.
            let mut covered = 0usize;
            let mut removed = 0u32;
            for line in self.node_lines(node) {
                if covered >= consumed {
                    break;
                }
                covered += line.len() + 1;
                removed += 1;
            }
            self.nodes[node].lines_start += removed;
            self.nodes[node].lines_len -= removed;
        }
        let source = self.source;
        self.node_lines(node)
            .iter()
            .any(|line| !line.is_blank(source))
    }

    /// A definition's label always ends in `]:` within one line; a
    /// paragraph without that pair cannot hold one, so it is not joined.
    fn has_label_close(&self, node: usize) -> bool {
        let source = self.source.as_bytes();
        self.node_lines(node).iter().any(|line| {
            let bytes = &source[line.start()..line.end()];
            let mut from = 0usize;
            while let Some(relative) = find_byte(&bytes[from..], b']') {
                let index = from + relative;
                if bytes.get(index + 1) == Some(&b':') {
                    return true;
                }
                from = index + 1;
            }
            false
        })
    }

    // ----- the per-line algorithm -----

    /// Lines the general algorithm below would only carry to one place:
    /// paragraph text that cannot start a block, and an empty line that
    /// closes a top-level leaf. Returns whether the line was taken.
    fn process_plain_line(&mut self, line_start: usize, line: &[u8]) -> bool {
        let tip = self.tip;
        if let Kind::FencedCode {
            fence_char,
            fence_offset: 0,
            ..
        } = self.nodes[tip].kind
        {
            // A line of a top-level fenced block that cannot close it:
            // the block takes it whole.
            let content = line.iter().find(|byte| !is_space_or_tab(**byte));
            let under_document =
                self.nodes[tip].parent == 0 && self.nodes[0].last_child == tip as u32;
            if !under_document || content == Some(&fence_char) {
                return false;
            }
            self.nodes[tip].last_line_blank = false;
            self.nodes[0].last_line_blank = false;
            let line = Line::new(line_start, line_start + line.len(), 0);
            self.push_line(tip, line);
            return true;
        }
        let first = match line.first() {
            Some(first) => *first,
            None => {
                // An empty line under the document: the open leaf (if any)
                // ends, and both remember the blank line.
                let closes_leaf = self.nodes[tip].parent == 0
                    && self.nodes[0].last_child == tip as u32
                    && matches!(
                        self.nodes[tip].kind,
                        Kind::Paragraph | Kind::Heading { .. } | Kind::ThematicBreak | Kind::Table
                    );
                if closes_leaf {
                    self.nodes[tip].last_line_blank = true;
                    self.finalize(tip);
                    self.tip = 0;
                } else if tip == 0 && self.last_open_child(0).is_none() {
                    let last = self.nodes[0].last_child;
                    if last != NONE {
                        self.nodes[last as usize].last_line_blank = true;
                    }
                } else {
                    return false;
                }
                self.nodes[0].last_line_blank = true;
                return true;
            }
        };
        let is_text = !STARTS_BLOCK[first as usize] && !is_space_or_tab(first);
        if matches!(self.nodes[tip].kind, Kind::Table) {
            // A row of a top-level table: a line that begins with a pipe
            // or with text starts no block, so the table takes it.
            let under_document =
                self.nodes[tip].parent == 0 && self.nodes[0].last_child == tip as u32;
            if !under_document || !(is_text || first == b'|') {
                return false;
            }
            self.nodes[tip].last_line_blank = false;
            self.nodes[0].last_line_blank = false;
            let row = Line::new(line_start, line_start + line.len(), 0);
            self.push_line(tip, row);
            return true;
        }
        if !is_text {
            return false;
        }
        if matches!(self.nodes[tip].kind, Kind::Paragraph) {
            // A continuation line, lazy or not: no container consumes
            // anything from a line that begins with text, and nothing
            // above an open paragraph remembers a blank line.
            let line = Line::new(line_start, line_start + line.len(), 0);
            self.push_line(tip, line);
            return true;
        }
        if tip == 0 && self.last_open_child(0).is_none() {
            self.nodes[0].last_line_blank = false;
            let paragraph = self.add_child(0, Kind::Paragraph);
            let line = Line::new(line_start, line_start + line.len(), 0);
            self.push_line(paragraph, line);
            self.tip = paragraph;
            return true;
        }
        false
    }

    fn process_line(&mut self, line_start: usize, raw_line: &str) {
        let line = raw_line.as_bytes();
        if self.process_plain_line(line_start, line) {
            return;
        }
        self.nodes_before_line = self.nodes.len();
        self.offset = 0;
        self.column = 0;
        self.partially_consumed_tab = false;

        // 1. Match open containers.
        let mut container = 0usize;
        let mut line_consumed = false;
        // Containers open around this line: past the nesting limit a
        // marker stays text, as cmark leaves it, so the tree stays shallow.
        let mut nesting = 0u32;
        while let Some(child) = self.last_open_child(container) {
            container = child;
            self.find_first_nonspace(line);
            let matched = match self.kind(container) {
                Kind::BlockQuote => {
                    if !self.indented() && self.peek(line, self.first_nonspace) == b'>' {
                        let to_marker = self.first_nonspace + 1 - self.offset;
                        self.advance_offset(line, to_marker, false);
                        if is_space_or_tab(self.peek(line, self.offset)) {
                            self.advance_offset(line, 1, true);
                        }
                        true
                    } else {
                        false
                    }
                }
                Kind::Item {
                    marker_offset,
                    padding,
                } => {
                    let content_indent = usize::from(marker_offset) + usize::from(padding);
                    if self.blank {
                        let has_children = self.nodes[container].first_child != NONE;
                        if has_children {
                            let to_end = self.first_nonspace - self.offset;
                            self.advance_offset(line, to_end, false);
                            true
                        } else {
                            false
                        }
                    } else if self.indent >= content_indent {
                        self.advance_offset(line, content_indent, true);
                        true
                    } else {
                        false
                    }
                }
                Kind::FootnoteDefinition => {
                    if self.blank {
                        let to_end = self.first_nonspace - self.offset;
                        self.advance_offset(line, to_end, false);
                        true
                    } else if self.indent >= CODE_INDENT {
                        self.advance_offset(line, CODE_INDENT, true);
                        true
                    } else {
                        false
                    }
                }
                Kind::IndentedCode => {
                    if self.indent >= CODE_INDENT {
                        self.advance_offset(line, CODE_INDENT, true);
                        true
                    } else if self.blank {
                        let to_end = self.first_nonspace - self.offset;
                        self.advance_offset(line, to_end, false);
                        true
                    } else {
                        false
                    }
                }
                Kind::FencedCode {
                    fence_char,
                    fence_length,
                    fence_offset,
                    ..
                } => {
                    let closes = !self.indented()
                        && self.peek(line, self.first_nonspace) == fence_char
                        && scan_closing_fence(line, self.first_nonspace, fence_char)
                            >= usize::from(fence_length);
                    if closes {
                        let to_end = line.len().saturating_sub(self.offset);
                        self.advance_offset(line, to_end, false);
                        let parent = self.finalize(container);
                        self.tip = parent.unwrap_or(0);
                        line_consumed = true;
                        true
                    } else {
                        let mut remaining = fence_offset;
                        while remaining > 0 && is_space_or_tab(self.peek(line, self.offset)) {
                            self.advance_offset(line, 1, true);
                            remaining -= 1;
                        }
                        true
                    }
                }
                Kind::HtmlBlock { kind } => !(self.blank && (kind == 6 || kind == 7)),
                Kind::Paragraph => !self.blank,
                Kind::Table => !self.blank,
                Kind::Heading { .. } | Kind::ThematicBreak => false,
                Kind::Document | Kind::List { .. } => true,
            };
            if line_consumed {
                return;
            }
            if !matched {
                container = match self.nodes[container].parent {
                    NONE => 0,
                    parent => parent as usize,
                };
                break;
            }
            nesting += 1;
        }
        let last_matched_container = container;

        // 2. Try new block starts.
        let maybe_lazy = matches!(self.kind(self.tip), Kind::Paragraph);
        loop {
            let is_code_or_html = matches!(
                self.kind(container),
                Kind::IndentedCode | Kind::FencedCode { .. } | Kind::HtmlBlock { .. }
            );
            if is_code_or_html || nesting >= crate::limits::NESTING {
                break;
            }
            nesting += 1;
            self.find_first_nonspace(line);
            let indented = self.indented();
            let first = self.peek(line, self.first_nonspace);
            if !indented && !STARTS_BLOCK[first as usize] {
                // Text (or the end of the line): no block starts here.
                break;
            }
            let in_paragraph = matches!(self.kind(container), Kind::Paragraph);

            if !indented && first == b'>' {
                let to_marker = self.first_nonspace + 1 - self.offset;
                self.advance_offset(line, to_marker, false);
                if is_space_or_tab(self.peek(line, self.offset)) {
                    self.advance_offset(line, 1, true);
                }
                container = self.add_child(container, Kind::BlockQuote);
            } else if !indented
                && first == b'#'
                && let Some(level) = scan_atx_heading(line, self.first_nonspace)
            {
                let to_content = self.first_nonspace + level as usize - self.offset;
                self.advance_offset(line, to_content, false);
                container = self.add_child(
                    container,
                    Kind::Heading {
                        level,
                        setext: false,
                    },
                );
            } else if !indented
                && (first == b'`' || first == b'~')
                && let Some((fence_char, fence_length)) =
                    scan_opening_fence(line, self.first_nonspace)
            {
                let fence_offset = self.first_nonspace - self.offset;
                let kind = Kind::FencedCode {
                    fence_char,
                    fence_length: fence_length.min(u16::MAX as usize) as u16,
                    fence_offset: fence_offset as u8,
                    has_info: false,
                };
                container = self.add_child(container, kind);
                self.advance_offset(
                    line,
                    self.first_nonspace + fence_length - self.offset,
                    false,
                );
            } else if !indented
                && first == b'<'
                && let Some(kind) =
                    scan_html_block_start(&line[self.first_nonspace..], in_paragraph)
            {
                container = self.add_child(container, Kind::HtmlBlock { kind });
            } else if !indented
                && in_paragraph
                && (first == b'=' || first == b'-')
                && let Some(level) = scan_setext_underline(line, self.first_nonspace)
                && self.resolve_reference_definitions(container)
            {
                self.nodes[container].kind = Kind::Heading {
                    level,
                    setext: true,
                };
                let to_end = line.len().saturating_sub(self.offset);
                self.advance_offset(line, to_end, false);
            } else if !indented
                && in_paragraph
                && self.options.tables
                && matches!(first, b'|' | b'-' | b':')
                && self.try_open_table(container, raw_line).is_some()
            {
                container = self.try_open_table_result;
                let to_end = line.len().saturating_sub(self.offset);
                self.advance_offset(line, to_end, false);
            } else if !indented
                && (first == b'*' || first == b'-' || first == b'_')
                && scan_thematic_break(line, self.first_nonspace)
            {
                container = self.add_child(container, Kind::ThematicBreak);
                let to_end = line.len().saturating_sub(self.offset);
                self.advance_offset(line, to_end, false);
            } else if !indented
                && self.options.footnotes
                && first == b'['
                && let Some((label_end, consumed)) =
                    scan_footnote_definition(line, self.first_nonspace)
            {
                let label_start = self.first_nonspace + 2;
                let to_content = self.first_nonspace + consumed - self.offset;
                self.advance_offset(line, to_content, false);
                while is_space_or_tab(self.peek(line, self.offset)) {
                    self.advance_offset(line, 1, true);
                }
                let label = &raw_line[label_start..label_end];
                let key = normalize_label(label);
                self.footnote_labels
                    .entry(key)
                    .or_insert_with(|| label.to_string());
                container = self.add_child(container, Kind::FootnoteDefinition);
                let label_line = Line::new(line_start + label_start, line_start + label_end, 0);
                self.push_line(container, label_line);
            } else if self.indent < CODE_INDENT
                && let Some((ordered, start, marker, marker_width)) =
                    parse_list_marker(line, self.first_nonspace, in_paragraph)
            {
                let to_marker = self.first_nonspace - self.offset;
                self.advance_offset(line, to_marker, false);
                self.advance_offset(line, marker_width, false);
                let saved_partial = self.partially_consumed_tab;
                let saved_offset = self.offset;
                let saved_column = self.column;
                while self.column - saved_column <= 5
                    && is_space_or_tab(self.peek(line, self.offset))
                {
                    self.advance_offset(line, 1, true);
                }
                let spaces = self.column - saved_column;
                let padding = if !(1..5).contains(&spaces) || self.peek(line, self.offset) == b'\n'
                {
                    self.offset = saved_offset;
                    self.column = saved_column;
                    self.partially_consumed_tab = saved_partial;
                    if spaces > 0 {
                        self.advance_offset(line, 1, true);
                    }
                    marker_width + 1
                } else {
                    marker_width + spaces
                };
                let marker_offset = self.indent;
                let same_list = match self.kind(container) {
                    Kind::List {
                        ordered: list_ordered,
                        marker: list_marker,
                        ..
                    } => list_ordered == ordered && list_marker == marker,
                    _ => false,
                };
                if !same_list {
                    let list = Kind::List {
                        ordered,
                        start,
                        marker,
                        tight: true,
                    };
                    container = self.add_child(container, list);
                }
                // The marker sits under the code indent and is at most
                // ten bytes with up to four spaces: both fit.
                container = self.add_child(
                    container,
                    Kind::Item {
                        marker_offset: marker_offset as u16,
                        padding: padding as u16,
                    },
                );
            } else if indented && !maybe_lazy && !self.blank {
                self.advance_offset(line, CODE_INDENT, true);
                container = self.add_child(container, Kind::IndentedCode);
            } else {
                break;
            }
            if self.accepts_lines(container) {
                break;
            }
        }

        // 3. Add the line to the right block.
        self.find_first_nonspace(line);
        if self.blank {
            let last = self.nodes[container].last_child;
            if last != NONE {
                self.nodes[last as usize].last_line_blank = true;
            }
        }
        let kind = self.kind(container);
        let never_blank = matches!(
            kind,
            Kind::BlockQuote | Kind::Heading { .. } | Kind::ThematicBreak | Kind::FencedCode { .. }
        );
        let is_empty_new_item = matches!(kind, Kind::Item { .. })
            && self.nodes[container].first_child == NONE
            && container >= self.nodes_before_line;
        let last_line_blank = self.blank && !never_blank && !is_empty_new_item;
        self.nodes[container].last_line_blank = last_line_blank;
        let mut ancestor = self.nodes[container].parent;
        while ancestor != NONE {
            let node = ancestor as usize;
            self.nodes[node].last_line_blank = false;
            ancestor = self.nodes[node].parent;
        }

        let tip_is_paragraph = matches!(self.kind(self.tip), Kind::Paragraph);
        let is_lazy = self.tip != last_matched_container
            && container == last_matched_container
            && !self.blank
            && tip_is_paragraph;
        if is_lazy {
            let tip = self.tip;
            self.add_line(tip, line_start, line);
            return;
        }

        while self.tip != last_matched_container {
            match self.finalize(self.tip) {
                Some(parent) => self.tip = parent,
                None => break,
            }
        }

        match kind {
            Kind::IndentedCode | Kind::FencedCode { .. } => {
                self.add_line(container, line_start, line)
            }
            Kind::HtmlBlock { kind } => {
                self.add_line(container, line_start, line);
                if scan_html_block_end(kind, &line[self.first_nonspace.min(line.len())..]) {
                    let parent = self.finalize(container);
                    self.tip = parent.unwrap_or(0);
                    return;
                }
            }
            Kind::Table => {
                if !self.blank {
                    let row_start = line_start + self.first_nonspace.min(line.len());
                    let row = Line::new(row_start, line_start + line.len(), 0);
                    self.push_line(container, row);
                }
            }
            _ if self.blank => {}
            Kind::Heading { setext: false, .. } => {
                let to_content = self.first_nonspace - self.offset;
                self.advance_offset(line, to_content, false);
                let rest = &raw_line[self.offset.min(line.len())..];
                let content = strip_atx_closing(rest);
                if content.is_empty() {
                    self.tip = container;
                    return;
                }
                // `content` is a subslice of `rest`; recover its offsets.
                let skipped = content.as_ptr() as usize - rest.as_ptr() as usize;
                let start = line_start + self.offset + skipped;
                let end = start + content.len();
                self.push_line(container, Line::new(start, end, 0));
            }
            Kind::Paragraph | Kind::Heading { .. } => {
                let to_content = self.first_nonspace - self.offset;
                self.advance_offset(line, to_content, false);
                self.add_line(container, line_start, line);
            }
            _ => {
                let paragraph = self.add_child(container, Kind::Paragraph);
                let to_content = self.first_nonspace - self.offset;
                self.advance_offset(line, to_content, false);
                self.add_line(paragraph, line_start, line);
                container = paragraph;
            }
        }
        self.tip = container;
    }

    fn indented(&self) -> bool {
        self.indent >= CODE_INDENT
    }

    /// GFM table: the current line is a delimiter row and the paragraph's
    /// last line has the same number of cells. The table takes that line
    /// as its first, then its columns' alignments.
    fn try_open_table(&mut self, paragraph: usize, raw_line: &str) -> Option<usize> {
        let row_start = self.first_nonspace.min(raw_line.len());
        let rest = &raw_line[row_start..];
        parse_delimiter_row(rest, &mut self.cells, &mut self.alignments)?;
        let header_line = *self.node_lines(paragraph).last()?;
        let header = &self.source[header_line.start()..header_line.end()];
        self.cells.clear();
        split_table_row_into(header, header_line.start(), &mut self.cells);
        if self.cells.len() != self.alignments.len() {
            return None;
        }
        let parent = match self.nodes[paragraph].parent {
            NONE => 0,
            parent => parent as usize,
        };
        // The header is the last line in the arena: the paragraph gives
        // it up and the table starts there.
        let header_index = self.lines.len() - 1;
        let paragraph_end = self.nodes[paragraph].lines_start + self.nodes[paragraph].lines_len;
        if paragraph_end as usize != self.lines.len() {
            return None;
        }
        if self.nodes[paragraph].lines_len > 1 {
            self.nodes[paragraph].lines_len -= 1;
            self.finalize(paragraph);
        } else {
            self.nodes[paragraph].open = false;
            self.nodes[paragraph].deleted = true;
        }
        self.lines[header_index] = Line::new(header_line.start(), header_line.end(), 0);
        let index = self.add_child(parent, Kind::Table);
        self.nodes[index].lines_start = header_index as u32;
        self.nodes[index].lines_len = 1;
        let alignments_start = self.table_alignments.len();
        self.table_alignments.extend_from_slice(&self.alignments);
        let columns = Line::new(alignments_start, self.table_alignments.len(), 0);
        self.push_line(index, columns);
        self.try_open_table_result = index;
        Some(index)
    }
}

fn is_space_or_tab(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// `#{1,6}` followed by a space, tab, or end of line. Returns the level.
fn scan_atx_heading(line: &[u8], at: usize) -> Option<u8> {
    let mut count = 0usize;
    while line.get(at + count) == Some(&b'#') {
        count += 1;
    }
    if count == 0 || count > 6 {
        return None;
    }
    match line.get(at + count) {
        None | Some(b' ') | Some(b'\t') => Some(count as u8),
        _ => None,
    }
}

/// Removes an optional closing sequence of `#`s and surrounding whitespace.
fn strip_atx_closing(content: &str) -> &str {
    let trimmed = content.trim_end_matches([' ', '\t']);
    let without_hashes = trimmed.trim_end_matches('#');
    if without_hashes.len() == trimmed.len() {
        return trimmed.trim_start_matches([' ', '\t']);
    }
    if without_hashes.is_empty() {
        return "";
    }
    if without_hashes.ends_with([' ', '\t']) {
        return without_hashes.trim_matches([' ', '\t']);
    }
    trimmed.trim_start_matches([' ', '\t'])
}

/// Three or more backticks or tildes; a backtick fence's info string may
/// not contain backticks. Returns `(fence char, length)`.
fn scan_opening_fence(line: &[u8], at: usize) -> Option<(u8, usize)> {
    let fence_char = *line.get(at)?;
    let mut length = 0usize;
    while line.get(at + length) == Some(&fence_char) {
        length += 1;
    }
    if length < 3 {
        return None;
    }
    if fence_char == b'`' && line[at + length..].contains(&b'`') {
        return None;
    }
    Some((fence_char, length))
}

/// Length of a closing fence run followed only by spaces or tabs, else 0.
fn scan_closing_fence(line: &[u8], at: usize, fence_char: u8) -> usize {
    let mut length = 0usize;
    while line.get(at + length) == Some(&fence_char) {
        length += 1;
    }
    let rest_is_blank = line[at + length..]
        .iter()
        .all(|byte| is_space_or_tab(*byte));
    if rest_is_blank { length } else { 0 }
}

/// A run of `=` (level 1) or `-` (level 2) followed only by whitespace.
fn scan_setext_underline(line: &[u8], at: usize) -> Option<u8> {
    let marker = *line.get(at)?;
    let level = match marker {
        b'=' => 1,
        b'-' => 2,
        _ => return None,
    };
    let mut index = at;
    while line.get(index) == Some(&marker) {
        index += 1;
    }
    let rest_is_blank = line[index..].iter().all(|byte| is_space_or_tab(*byte));
    if rest_is_blank { Some(level) } else { None }
}

/// Three or more `*`, `-`, or `_` with optional spaces or tabs between.
fn scan_thematic_break(line: &[u8], at: usize) -> bool {
    let marker = match line.get(at) {
        Some(marker) => *marker,
        None => return false,
    };
    let mut count = 0usize;
    for byte in &line[at..] {
        if *byte == marker {
            count += 1;
        } else if !is_space_or_tab(*byte) {
            return false;
        }
    }
    count >= 3
}

/// `[^label]:` at `at`. Returns where the label ends in `line` and the
/// bytes consumed; the label starts two bytes past `at`.
fn scan_footnote_definition(line: &[u8], at: usize) -> Option<(usize, usize)> {
    if line.get(at) != Some(&b'[') || line.get(at + 1) != Some(&b'^') {
        return None;
    }
    let mut index = at + 2;
    while let Some(byte) = line.get(index) {
        if *byte == b']' {
            break;
        }
        if *byte == b'[' || is_space_or_tab(*byte) {
            return None;
        }
        index += 1;
    }
    if line.get(index) != Some(&b']') || line.get(index + 1) != Some(&b':') {
        return None;
    }
    if index == at + 2 {
        return None;
    }
    Some((index, index + 2 - at))
}

/// Returns `(ordered, start, marker, marker width)` for a list marker at
/// `at`. When interrupting a paragraph, only `1.`/`1)` ordered markers and
/// non-empty items qualify.
fn parse_list_marker(
    line: &[u8],
    at: usize,
    interrupts_paragraph: bool,
) -> Option<(bool, u32, u8, usize)> {
    let first = *line.get(at)?;
    let (ordered, start, marker, width) = if first == b'*' || first == b'+' || first == b'-' {
        (false, 0u32, first, 1usize)
    } else if first.is_ascii_digit() {
        let mut digits = 0usize;
        let mut value: u32 = 0;
        while let Some(byte) = line.get(at + digits) {
            if !byte.is_ascii_digit() {
                break;
            }
            digits += 1;
            if digits > 9 {
                return None;
            }
            value = value * 10 + u32::from(byte - b'0');
        }
        let delimiter = *line.get(at + digits)?;
        if delimiter != b'.' && delimiter != b')' {
            return None;
        }
        if interrupts_paragraph && value != 1 {
            return None;
        }
        (true, value, delimiter, digits + 1)
    } else {
        return None;
    };
    let after = line.get(at + width).copied();
    let followed_ok = match after {
        None => true,
        Some(byte) => is_space_or_tab(byte),
    };
    if !followed_ok {
        return None;
    }
    if interrupts_paragraph {
        let rest_blank = line[at + width..].iter().all(|byte| is_space_or_tab(*byte));
        if rest_blank {
            return None;
        }
    }
    Some((ordered, start, marker, width))
}

/// GFM delimiter row: cells of `-`+ with optional leading/trailing `:`.
/// Fills `alignments`, one for each column; `cells` is working space.
pub fn parse_delimiter_row(
    line: &str,
    cells: &mut Vec<Cell>,
    alignments: &mut Vec<Alignment>,
) -> Option<()> {
    // Cheap rejection before splitting: only pipes, dashes, colons, and
    // whitespace may appear, and at least one dash must.
    let bytes = line.as_bytes();
    let mut has_dash = false;
    for byte in bytes {
        match byte {
            b'-' => has_dash = true,
            b'|' | b':' | b' ' | b'\t' => {}
            _ => return None,
        }
    }
    if !has_dash {
        return None;
    }
    cells.clear();
    alignments.clear();
    split_table_row_into(line, 0, cells);
    for cell in cells.iter() {
        // A row of delimiter bytes has no escapes: every cell is a range.
        let cell = match cell {
            Cell::Range(start, end) => &bytes[*start..*end],
            Cell::Owned(_) => return None,
        };
        let mut dashes_start = 0usize;
        while cell.get(dashes_start) == Some(&b':') {
            dashes_start += 1;
        }
        let mut dashes_end = cell.len();
        while dashes_end > dashes_start && cell[dashes_end - 1] == b':' {
            dashes_end -= 1;
        }
        let dashes = &cell[dashes_start..dashes_end];
        if dashes.is_empty() || !dashes.iter().all(|byte| *byte == b'-') {
            return None;
        }
        let left = dashes_start > 0;
        let right = dashes_end < cell.len();
        let alignment = match (left, right) {
            (true, true) => Alignment::Center,
            (true, false) => Alignment::Left,
            (false, true) => Alignment::Right,
            (false, false) => Alignment::None,
        };
        alignments.push(alignment);
    }
    // A single-cell row must be delimited by pipes to count as a table.
    if cells.len() == 1 {
        let first = bytes.iter().find(|byte| !is_space_or_tab(**byte));
        let last = bytes.iter().rfind(|byte| !is_space_or_tab(**byte));
        if first != Some(&b'|') && last != Some(&b'|') {
            return None;
        }
    }
    Some(())
}

/// Splits a table row into trimmed cells, appended to `cells` so rows
/// share one vector. Leading and trailing pipes are optional; `\|` yields
/// a literal pipe. Pipes inside code spans still split (GFM requires
/// escaping them). Plain cells are ranges of the source, where the row
/// starts at `base`.
pub fn split_table_row_into(line: &str, base: usize, cells: &mut Vec<Cell>) {
    let bytes = line.as_bytes();
    let mut index = 0usize;
    // Skip leading whitespace and one leading pipe.
    while index < bytes.len() && is_space_or_tab(bytes[index]) {
        index += 1;
    }
    if index < bytes.len() && bytes[index] == b'|' {
        index += 1;
    }
    let mut end = bytes.len();
    while end > index && is_space_or_tab(bytes[end - 1]) {
        end -= 1;
    }
    let row = &bytes[..end];
    let mut cell_start = index;
    let mut needs_unescape = false;
    // The byte after a backslash never splits: bytes before this index
    // have been dealt with.
    let mut unescaped_from = index;
    let mut cursor = index;
    // Eight bytes at a step: a row is mostly cell text.
    for chunk in row[index..].chunks_exact(8) {
        let word = match <[u8; 8]>::try_from(chunk) {
            Ok(loaded) => u64::from_le_bytes(loaded),
            Err(_) => break,
        };
        let mut stops = bytes_equal_to(word, b'|') | bytes_equal_to(word, b'\\');
        while stops != 0 {
            let at = cursor + stops.trailing_zeros() as usize / 8;
            stops &= stops - 1;
            if at < unescaped_from {
                continue;
            }
            if row[at] == b'|' {
                push_cell(line, base, cell_start, at, needs_unescape, cells);
                needs_unescape = false;
                cell_start = at + 1;
            } else {
                needs_unescape |= row.get(at + 1) == Some(&b'|');
                unescaped_from = at + 2;
            }
        }
        cursor += 8;
    }
    cursor = cursor.max(unescaped_from);
    while cursor < row.len() {
        let byte = row[cursor];
        if byte == b'|' {
            push_cell(line, base, cell_start, cursor, needs_unescape, cells);
            needs_unescape = false;
            cursor += 1;
            cell_start = cursor;
        } else if byte == b'\\' {
            needs_unescape |= row.get(cursor + 1) == Some(&b'|');
            cursor += 2;
        } else {
            cursor += 1;
        }
    }
    // A row that ends with a pipe has no cell after it.
    let ended_with_pipe = cell_start == end && cell_start > index;
    if !ended_with_pipe {
        push_cell(line, base, cell_start, end, needs_unescape, cells);
    }
}

/// The high bit of every byte of `word` that equals `byte`, and of no
/// other: exact for every byte, not only the lowest.
fn bytes_equal_to(word: u64, byte: u8) -> u64 {
    const LOW_SEVEN: u64 = 0x7F7F_7F7F_7F7F_7F7F;
    let differing = word ^ (0x0101_0101_0101_0101 * u64::from(byte));
    !(((differing & LOW_SEVEN) + LOW_SEVEN) | differing | LOW_SEVEN)
}

/// One cell of a row: `line[start..stop]` without the spaces and tabs
/// around it.
fn push_cell(
    line: &str,
    base: usize,
    start: usize,
    stop: usize,
    needs_unescape: bool,
    cells: &mut Vec<Cell>,
) {
    let bytes = line.as_bytes();
    let mut trimmed_start = start;
    let mut trimmed_end = stop;
    while trimmed_start < trimmed_end && is_space_or_tab(bytes[trimmed_start]) {
        trimmed_start += 1;
    }
    while trimmed_end > trimmed_start && is_space_or_tab(bytes[trimmed_end - 1]) {
        trimmed_end -= 1;
    }
    let cell = if needs_unescape {
        Cell::Owned(line[trimmed_start..trimmed_end].replace("\\|", "|"))
    } else {
        Cell::Range(base + trimmed_start, base + trimmed_end)
    };
    cells.push(cell);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_and_lines_stay_small() {
        assert_eq!(std::mem::size_of::<Kind>(), 8);
        assert_eq!(std::mem::size_of::<Node>(), 36);
        assert_eq!(std::mem::size_of::<Line>(), 12);
    }

    #[test]
    fn a_line_keeps_its_offsets() {
        let line = Line::new(7, 4_000_000_000, 3);
        assert_eq!(
            (line.start(), line.end(), line.leading_spaces),
            (7, 4_000_000_000, 3)
        );
        assert_eq!(line.len(), 4_000_000_000 - 7 + 3);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_line_keeps_offsets_past_four_gibibytes() {
        let start = (5usize << 32) | 7;
        let end = (0xFFusize << 32) | 0xFFFF_FFFF;
        let line = Line::new(start, end, 0);
        assert_eq!((line.start(), line.end()), (start, end));
        assert_eq!(end as u64, SOURCE_LIMIT);
    }

    /// The row splitter one byte at a time, as it was first written.
    fn split_by_bytes(line: &str) -> Vec<String> {
        let bytes = line.as_bytes();
        let blank = |byte: u8| byte == b' ' || byte == b'\t';
        let mut index = 0usize;
        while index < bytes.len() && blank(bytes[index]) {
            index += 1;
        }
        if index < bytes.len() && bytes[index] == b'|' {
            index += 1;
        }
        let mut end = bytes.len();
        while end > index && blank(bytes[end - 1]) {
            end -= 1;
        }
        let mut cells = Vec::new();
        let cell = |from: usize, to: usize, unescape: bool| {
            let text = line[from..to].trim_matches([' ', '\t']);
            if unescape {
                text.replace("\\|", "|")
            } else {
                text.to_string()
            }
        };
        let mut cell_start = index;
        let mut escaped = false;
        let mut needs_unescape = false;
        let mut ended_with_pipe = false;
        for (cursor, byte) in bytes.iter().copied().enumerate().take(end).skip(index) {
            ended_with_pipe = false;
            if escaped {
                needs_unescape |= byte == b'|';
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'|' {
                cells.push(cell(cell_start, cursor, needs_unescape));
                needs_unescape = false;
                cell_start = cursor + 1;
                ended_with_pipe = true;
            }
        }
        if !ended_with_pipe {
            cells.push(cell(cell_start, end, needs_unescape));
        }
        cells
    }

    #[test]
    fn rows_split_a_word_at_a_time_as_they_do_a_byte_at_a_time() {
        let pieces = ["a", "bc", "|", "\\", " ", "\t", "é", "\\|", "||", "xyz12"];
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut cells = Vec::new();
        for _ in 0..20_000 {
            let mut line = String::new();
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let count = (state >> 33) % 24;
            for _ in 0..count {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                line.push_str(pieces[((state >> 33) % pieces.len() as u64) as usize]);
            }
            cells.clear();
            split_table_row_into(&line, 0, &mut cells);
            let split: Vec<String> = cells
                .iter()
                .cloned()
                .map(|cell| cell.text(&line).into_owned())
                .collect();
            assert_eq!(split, split_by_bytes(&line), "{line:?}");
        }
    }

    #[test]
    fn delimiter_rows_give_alignments() {
        let mut cells = Vec::new();
        let mut alignments = Vec::new();
        let mut parse = |line: &str| {
            parse_delimiter_row(line, &mut cells, &mut alignments).map(|()| alignments.clone())
        };
        assert_eq!(
            parse("|:--|:-:|--:|---|"),
            Some(vec![
                Alignment::Left,
                Alignment::Center,
                Alignment::Right,
                Alignment::None
            ])
        );
        assert_eq!(
            parse(" - | ::--:: "),
            Some(vec![Alignment::None, Alignment::Center])
        );
        assert_eq!(parse("|-"), Some(vec![Alignment::None]));
        assert_eq!(parse("-"), None);
        assert_eq!(parse("| - - |"), None);
        assert_eq!(parse("|:|"), None);
        assert_eq!(parse("||"), None);
        assert_eq!(parse("| a |"), None);
    }

    #[test]
    fn a_table_keeps_its_rows_as_lines() {
        let text = "| a | b |\n|:-|-:|\n| 1 | 2 |\nlast | row\n\nafter\n";
        let document = parse(text, Options::default());
        let table = document
            .nodes
            .iter()
            .position(|node| node.kind == Kind::Table)
            .unwrap();
        let lines = document.lines_of(table);
        assert_eq!(lines.len(), 4);
        assert_eq!(&text[lines[0].start()..lines[0].end()], "| a | b |");
        let columns = &document.alignments[lines[1].start()..lines[1].end()];
        assert_eq!(columns, [Alignment::Left, Alignment::Right]);
        assert_eq!(&text[lines[3].start()..lines[3].end()], "last | row");
    }
}
