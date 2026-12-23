//! The document model as a Markdown event stream, so every Markdown
//! renderer (Markdown, HTML, plain text, events as JSON) can take a
//! document. Markdown has no pages: headers, footers, page setup, fonts,
//! sizes, and colors are left out; text boxes follow the body in page
//! order; footnotes come last as definitions.

use crate::io::scan::AsciiSearch;
use std::borrow::Cow;

use super::from_events::{StyleKind, is_code_character_style, paragraph_kind_of};
use super::left_out::{Item, LeftOut, web_picture_type};
use super::{
    Block, Document, FloatingContent, FloatingObject, Inline, Merge, Paragraph,
    ParagraphProperties, Run, RunProperties, Table, mathml_text,
};
use crate::converter::ConvertOptions;
use crate::event::Context;
use crate::format::Images;
use crate::io::markdown::{Alignment, CodeBlockKind, Event, EventSink, Tag, TagEnd};
use crate::io::scan;
use crate::limits::{Budget, SHOWN_AGAIN};

/// Points of indent per block quote level, as the builder writes them.
const QUOTE_INDENT: f32 = 36.0;

/// Pushes `document` into `sink` as Markdown events, its pictures named by
/// their files' names.
pub fn emit_events<'a>(document: &'a Document, sink: &mut dyn EventSink<'a>) {
    emit(document, sink, None, false);
}

/// How pictures go into HTML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pictures {
    /// Those a browser shows as `data:` URIs, the others by file name.
    Embedded,
    /// By their paths in the source.
    Paths,
    /// By their file names, as in every other text format.
    Names,
}

impl Pictures {
    /// What `--images` asks for, or `default` when it does not say.
    pub fn asked(options: &ConvertOptions, default: Pictures) -> Pictures {
        match options.images {
            Some(Images::Embed) => Pictures::Embedded,
            Some(Images::Names) => Pictures::Paths,
            None => default,
        }
    }
}

/// As `emit_events`, for HTML, which can hold pictures: they go in as
/// `pictures` says. One embedded so often that it is named instead, past
/// `SHOWN_AGAIN`, is a loss.
pub fn emit_with_pictures<'a>(
    document: &'a Document,
    sink: &mut dyn EventSink<'a>,
    pictures: Pictures,
    converter: &'static str,
    context: &mut Context<'_>,
) {
    let mut left_out = LeftOut::default();
    let embeds = (pictures == Pictures::Embedded).then(|| Embeds {
        shown: vec![false; document.media.len()],
        again: Budget::new(SHOWN_AGAIN),
        named: 0,
    });
    let named = emit(document, sink, embeds, pictures == Pictures::Paths);
    left_out.add_many(Item::PictureNamed, named);
    left_out.report(converter, context);
}

/// The pictures put into the events.
struct Embeds {
    /// Per media file, whether it was put in once.
    shown: Vec<bool>,
    again: Budget,
    /// Showings that were only named.
    named: usize,
}

impl Embeds {
    /// Whether this showing of a file of `bytes` goes in.
    fn take(&mut self, media: usize, bytes: usize) -> bool {
        let fits = match self.shown.get_mut(media) {
            Some(shown) => !std::mem::replace(shown, true) || self.again.take(bytes as u64).is_ok(),
            None => false,
        };
        self.named += usize::from(!fits);
        fits
    }
}

/// Returns how many pictures `embeds` had no room for.
fn emit<'a>(
    document: &'a Document,
    sink: &mut dyn EventSink<'a>,
    embeds: Option<Embeds>,
    by_path: bool,
) -> usize {
    let mut emitter = Emitter {
        document,
        sink,
        paragraph_runs: vec![None; document.styles.paragraph.len()],
        paragraph_formats: vec![None; document.styles.paragraph.len()],
        character_runs: vec![None; document.styles.character.len()],
        paragraph_kinds: document
            .styles
            .paragraph
            .iter()
            .map(|style| paragraph_kind_of(&style.name))
            .collect(),
        code_characters: document
            .styles
            .character
            .iter()
            .map(|style| is_code_character_style(&style.name))
            .collect(),
        run_scratch: Vec::new(),
        mark_scratch: Vec::new(),
        lists: Vec::new(),
        quote_depth: 0,
        embeds,
        by_path,
    };
    for section in &document.sections {
        emitter.blocks(&section.blocks);
    }
    emitter.close_lists(0);
    emitter.close_quotes(0);
    let mut floating: Vec<&FloatingObject> = document.floating.iter().collect();
    crate::order::sort_by(&mut floating, |left, right| {
        (left.page, left.y, left.x)
            .partial_cmp(&(right.page, right.y, right.x))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for object in floating {
        match &object.content {
            FloatingContent::TextBox { blocks, .. } => emitter.blocks(blocks),
            FloatingContent::Image(media) => {
                emitter.sink.event(Event::Start(Tag::Paragraph));
                emitter.image(*media, None);
                emitter.sink.event(Event::End(TagEnd::Paragraph));
            }
            FloatingContent::Chart(chart) => emitter.chart(chart),
        }
        emitter.close_lists(0);
        emitter.close_quotes(0);
    }
    for (index, note) in document.footnotes.iter().enumerate() {
        let label = Cow::Owned((index + 1).to_string());
        emitter
            .sink
            .event(Event::Start(Tag::FootnoteDefinition(label)));
        emitter.blocks(&note.blocks);
        emitter.close_lists(0);
        emitter.close_quotes(0);
        emitter.sink.event(Event::End(TagEnd::FootnoteDefinition));
    }
    // Each comment's note: its author, then its text, then its thread's
    // replies after it.
    for (index, comment) in document.comments.iter().enumerate() {
        if comment.reply_to.is_some() {
            continue;
        }
        let sink = &mut emitter.sink;
        sink.event(Event::Start(Tag::FootnoteDefinition(Cow::Owned(format!(
            "c{}",
            index + 1
        )))));
        sink.event(Event::Start(Tag::Paragraph));
        let replies = document
            .comments
            .iter()
            .filter(|reply| reply.reply_to == Some(index as crate::document::Id));
        for (position, entry) in std::iter::once(comment).chain(replies).enumerate() {
            if position > 0 {
                sink.event(Event::Text(Cow::Borrowed(" — ")));
            }
            if !entry.author.is_empty() {
                sink.event(Event::Start(Tag::Strong));
                sink.event(Event::Text(Cow::Borrowed(entry.author.as_str())));
                sink.event(Event::End(TagEnd::Strong));
                sink.event(Event::Text(Cow::Borrowed(": ")));
            }
            sink.event(Event::Text(Cow::Owned(entry.text.replace('\n', " "))));
        }
        sink.event(Event::End(TagEnd::Paragraph));
        sink.event(Event::End(TagEnd::FootnoteDefinition));
    }
    emitter.embeds.map_or(0, |embeds| embeds.named)
}

struct Emitter<'a, 's> {
    document: &'a Document,
    sink: &'s mut dyn EventSink<'a>,
    /// Style chains resolved once per style: run formatting and paragraph
    /// formatting of paragraph styles, run formatting of character styles.
    paragraph_runs: Vec<Option<RunProperties>>,
    paragraph_formats: Vec<Option<ParagraphProperties>>,
    character_runs: Vec<Option<RunProperties>>,
    /// The runs of the paragraph being emitted with their formatting,
    /// reused across paragraphs.
    run_scratch: Vec<(&'a Run, Formatting)>,
    /// The marks open at a point of a paragraph, reused the same way.
    mark_scratch: Vec<Mark>,
    /// What each paragraph style stands for (code, quote, rule), and which
    /// character styles mark code, by the names in `from_events`.
    paragraph_kinds: Vec<StyleKind>,
    code_characters: Vec<bool>,
    /// One entry per open list, outermost first: whether it is ordered.
    /// Every open list has an open item.
    lists: Vec<bool>,
    /// Block quotes open around the paragraphs being emitted.
    quote_depth: u32,
    /// Pictures go into the events, not their names.
    embeds: Option<Embeds>,
    /// Pictures are named by their paths in the source.
    by_path: bool,
}

/// Inline formatting a run carries.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Formatting {
    strong: bool,
    emphasis: bool,
    strike: bool,
}

impl Formatting {
    fn of(properties: &RunProperties) -> Formatting {
        Formatting {
            strong: properties.bold == Some(true),
            emphasis: properties.italic == Some(true),
            strike: properties.strike == Some(true),
        }
    }

    fn has(self, mark: Mark) -> bool {
        match mark {
            Mark::Strong => self.strong,
            Mark::Emphasis => self.emphasis,
            Mark::Strike => self.strike,
        }
    }

    fn common(self, other: Formatting) -> Formatting {
        Formatting {
            strong: self.strong && other.strong,
            emphasis: self.emphasis && other.emphasis,
            strike: self.strike && other.strike,
        }
    }

    fn from_marks(marks: &[Mark]) -> Formatting {
        Formatting {
            strong: marks.contains(&Mark::Strong),
            emphasis: marks.contains(&Mark::Emphasis),
            strike: marks.contains(&Mark::Strike),
        }
    }
}

/// One open formatting tag; the tags nest in the order they were opened.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Strong,
    Emphasis,
    Strike,
}

impl Mark {
    fn start(self) -> Event<'static> {
        match self {
            Mark::Strong => Event::Start(Tag::Strong),
            Mark::Emphasis => Event::Start(Tag::Emphasis),
            Mark::Strike => Event::Start(Tag::Strikethrough),
        }
    }

    fn end(self) -> Event<'static> {
        match self {
            Mark::Strong => Event::End(TagEnd::Strong),
            Mark::Emphasis => Event::End(TagEnd::Emphasis),
            Mark::Strike => Event::End(TagEnd::Strikethrough),
        }
    }
}

impl<'a> Emitter<'a, '_> {
    fn blocks(&mut self, blocks: &'a [Block]) {
        for block in blocks {
            match block {
                Block::Paragraph(paragraph) => self.paragraph(paragraph),
                Block::Table(table) => {
                    self.close_lists(0);
                    self.close_quotes(0);
                    self.table(table);
                }
            }
        }
    }

    fn paragraph(&mut self, paragraph: &'a Paragraph) {
        let has_content = paragraph.runs.iter().any(|run| {
            !matches!(
                run.content,
                Inline::PageBreak | Inline::ColumnBreak | Inline::PageNumber | Inline::PageCount
            )
        });
        let kind = paragraph
            .style
            .and_then(|style| self.paragraph_kinds.get(style))
            .copied()
            .unwrap_or(StyleKind::Plain);
        if kind == StyleKind::Rule {
            self.close_lists(0);
            self.close_quotes(0);
            self.sink.event(Event::Rule);
            return;
        }
        if !has_content && kind != StyleKind::Code && paragraph.list.is_none() {
            // An empty paragraph ends a list but is nothing in Markdown.
            self.close_lists(0);
            return;
        }
        // A quote's depth is its indent in quote steps, at least one; an
        // indent from the file could otherwise open millions.
        let wanted_depth = if kind == StyleKind::Quote {
            let indent = self
                .effective_paragraph(paragraph)
                .left_indent
                .unwrap_or(0.0);
            ((indent / QUOTE_INDENT).round() as u32).clamp(1, 16)
        } else {
            0
        };
        if wanted_depth != self.quote_depth {
            self.close_lists(0);
            self.close_quotes(wanted_depth);
            while self.quote_depth < wanted_depth {
                self.sink.event(Event::Start(Tag::BlockQuote));
                self.quote_depth += 1;
            }
        }
        if kind == StyleKind::Code {
            self.close_lists(0);
            self.code_block(paragraph);
            return;
        }
        if let Some(level) = self.heading_level(paragraph) {
            self.close_lists(0);
            self.sink.event(Event::Start(Tag::Heading(level)));
            self.inlines(paragraph, true);
            self.sink.event(Event::End(TagEnd::Heading(level)));
            return;
        }
        match paragraph.list {
            Some(item) => {
                let ordered = self
                    .document
                    .styles
                    .list
                    .get(item.style)
                    .and_then(|style| style.levels.get(usize::from(item.level)))
                    .is_some_and(|level| matches!(level.label, super::ListLabel::Number(_)));
                self.open_item(
                    usize::from(item.level),
                    ordered,
                    item.starts_list,
                    item.start,
                );
                if !has_content {
                    // An empty item: the marker alone.
                    return;
                }
            }
            None => self.close_lists(0),
        }
        self.sink.event(Event::Start(Tag::Paragraph));
        self.inlines(paragraph, false);
        self.sink.event(Event::End(TagEnd::Paragraph));
    }

    /// Headings by outline level, or the `Title` style as the first level.
    fn heading_level(&mut self, paragraph: &Paragraph) -> Option<u8> {
        let properties = self.effective_paragraph(paragraph);
        if let Some(level) = properties.outline_level {
            return Some((level + 1).min(6));
        }
        let name = paragraph
            .style
            .map(|style| self.document.styles.paragraph[style].name.as_str())
            .unwrap_or("");
        if name == "Title" {
            return Some(1);
        }
        None
    }

    /// Opens the item a list paragraph belongs to, closing and opening
    /// lists as the level changes.
    fn open_item(&mut self, level: usize, ordered: bool, starts_list: bool, start_at: u32) {
        self.close_lists(level + 1);
        if self.lists.len() == level + 1 {
            if starts_list {
                self.close_lists(level);
            } else {
                self.sink.event(Event::End(TagEnd::Item));
                self.sink.event(Event::Start(Tag::Item));
                return;
            }
        }
        while self.lists.len() < level + 1 {
            let start = if ordered {
                Some(u64::from(start_at))
            } else {
                None
            };
            self.sink
                .event(Event::Start(Tag::List { start, tight: true }));
            self.sink.event(Event::Start(Tag::Item));
            self.lists.push(ordered);
        }
    }

    /// Closes open lists until `depth` remain.
    fn close_lists(&mut self, depth: usize) {
        while self.lists.len() > depth {
            let ordered = self.lists.pop().unwrap_or(false);
            self.sink.event(Event::End(TagEnd::Item));
            self.sink.event(Event::End(TagEnd::List(ordered)));
        }
    }

    /// Closes open block quotes until `depth` remain.
    fn close_quotes(&mut self, depth: u32) {
        while self.quote_depth > depth {
            self.sink.event(Event::End(TagEnd::BlockQuote));
            self.quote_depth -= 1;
        }
    }

    /// A code-styled paragraph as a fenced code block: its text lines,
    /// joined at line breaks, with the block's final newline.
    fn code_block(&mut self, paragraph: &'a Paragraph) {
        let mut text = String::new();
        let paragraph_hidden = self.paragraph_hidden(paragraph);
        for run in &paragraph.runs {
            if self.document.is_deleted(run) || self.run_hidden(run, paragraph_hidden) {
                continue;
            }
            match run.content {
                Inline::Text(span) => text.push_str(self.document.text(span)),
                Inline::LineBreak => text.push('\n'),
                Inline::Tab => text.push('\t'),
                _ => {}
            }
        }
        if !text.is_empty() {
            text.push('\n');
        }
        self.sink
            .event(Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(
                Cow::Borrowed(""),
            ))));
        self.sink.transient(Event::Text(Cow::Borrowed(&text)));
        self.sink.event(Event::End(TagEnd::CodeBlock));
    }

    /// The runs of a paragraph, with links and formatting opened and
    /// closed as they change between runs. Whitespace at a run's edges
    /// stays outside the tags, where Markdown needs it. With
    /// `own_formatting_only`, what the paragraph style sets is not marked
    /// up: a heading is not bold on top of being a heading.
    fn inlines(&mut self, paragraph: &'a Paragraph, own_formatting_only: bool) {
        // The paragraph's share of every run's formatting, computed once.
        let mut base = match paragraph.style {
            Some(style) => self.paragraph_run(style),
            None => RunProperties::default(),
        };
        base.overlay(&self.document.paragraph_run_properties(paragraph));
        // What the paragraph gives each run: the formatting to mark up,
        // and whether its text is hidden, which the paragraph style
        // decides even where its formatting is not marked up.
        let mut inherited = if own_formatting_only {
            RunProperties::default()
        } else {
            base
        };
        inherited.hidden = self.paragraph_hidden(paragraph);
        let mut runs = std::mem::take(&mut self.run_scratch);
        runs.clear();
        for run in &paragraph.runs {
            if self.document.is_deleted(run) {
                continue;
            }
            let mut effective = inherited;
            if let Some(style) = run.style {
                effective.overlay(&self.character_run(style));
            }
            if run.properties.is_some() {
                effective.overlay(&self.document.run_properties(run));
            }
            if effective.hidden == Some(true) {
                continue;
            }
            runs.push((run, Formatting::of(&effective)));
        }
        // A break at the very end of a paragraph breaks nothing.
        while runs
            .last()
            .is_some_and(|(run, _)| matches!(run.content, Inline::LineBreak))
        {
            runs.pop();
        }
        let mut open_link: Option<&'a str> = None;
        let mut open = std::mem::take(&mut self.mark_scratch);
        open.clear();
        for (index, (run, wanted)) in runs.iter().enumerate() {
            let wanted = *wanted;
            let link = self.document.link(run);
            let next = runs.get(index + 1);
            // What the next run keeps of this run's formatting, so that a
            // trailing space stays inside it.
            let kept = match next {
                Some((next_run, next_wanted)) if self.document.link(next_run) == link => {
                    wanted.common(*next_wanted)
                }
                _ => Formatting::default(),
            };
            let closes_after = kept != wanted
                || next.is_none_or(|(next_run, _)| self.document.link(next_run) != link);
            let is_code = run
                .style
                .and_then(|style| self.code_characters.get(style))
                .copied()
                .unwrap_or(false);
            let (leading, core, trailing) = match run.content {
                Inline::Text(span)
                    if !is_code && (wanted != Formatting::default() || link.is_some()) =>
                {
                    let text = self.document.text(span);
                    let core = text.trim_matches(is_space);
                    let start = text.len() - text.trim_start_matches(is_space).len();
                    (&text[..start], core, &text[start + core.len()..])
                }
                _ => ("", "", ""),
            };
            let opens_before = link != open_link || wanted != Formatting::from_marks(&open);
            if opens_before && !leading.is_empty() {
                self.sink.event(Event::Text(Cow::Borrowed(leading)));
            }
            if link != open_link {
                self.close_formatting(&mut open, Formatting::default());
                if open_link.is_some() {
                    self.sink.event(Event::End(TagEnd::Link));
                }
                open_link = link;
                if let Some(target) = link {
                    self.sink.event(Event::Start(Tag::Link {
                        destination: Cow::Borrowed(target),
                        title: Cow::Borrowed(""),
                    }));
                }
            }
            self.close_formatting(&mut open, wanted);
            self.open_formatting(&mut open, wanted, kept);
            match run.content {
                Inline::Text(span) if is_code => {
                    self.sink
                        .event(Event::Code(Cow::Borrowed(self.document.text(span))));
                }
                Inline::Text(_) if wanted != Formatting::default() || link.is_some() => {
                    if !opens_before && !leading.is_empty() {
                        self.sink.event(Event::Text(Cow::Borrowed(leading)));
                    }
                    if !core.is_empty() {
                        self.sink.event(Event::Text(Cow::Borrowed(core)));
                    }
                    if !closes_after && !trailing.is_empty() {
                        self.sink.event(Event::Text(Cow::Borrowed(trailing)));
                    }
                }
                _ => self.run(run),
            }
            if closes_after {
                let link_closes =
                    next.is_none_or(|(next_run, _)| self.document.link(next_run) != link);
                let keep = if link_closes {
                    Formatting::default()
                } else {
                    kept
                };
                self.close_formatting(&mut open, keep);
                if link_closes && open_link.is_some() {
                    self.sink.event(Event::End(TagEnd::Link));
                    open_link = None;
                }
                if !trailing.is_empty() {
                    self.sink.event(Event::Text(Cow::Borrowed(trailing)));
                }
            }
        }
        self.run_scratch = runs;
        self.mark_scratch = open;
    }

    /// Whether the paragraph hides its runs' text, before any run has its
    /// say: `Document::effective_run`'s `hidden` up to the paragraph's own
    /// character formatting, from the cached style chains. A paragraph
    /// without a style takes the document's default style here, as there.
    #[inline(never)]
    fn paragraph_hidden(&mut self, paragraph: &Paragraph) -> Option<bool> {
        let own = self.document.paragraph_run_properties(paragraph).hidden;
        if own.is_some() {
            return own;
        }
        let style = paragraph.style.or(self.document.styles.default_paragraph)?;
        self.paragraph_run(style).hidden
    }

    /// Whether a run is hidden text: its own formatting, then its
    /// character style, then what `paragraph_hidden` found.
    #[inline(never)]
    fn run_hidden(&mut self, run: &Run, paragraph_hidden: Option<bool>) -> bool {
        let mut hidden = self.document.run_properties(run).hidden;
        if hidden.is_none()
            && let Some(style) = run.style
        {
            hidden = self.character_run(style).hidden;
        }
        hidden.or(paragraph_hidden) == Some(true)
    }

    fn paragraph_run(&mut self, style: usize) -> RunProperties {
        if let Some(Some(cached)) = self.paragraph_runs.get(style) {
            return *cached;
        }
        let resolved = self.document.paragraph_style_run(style);
        if let Some(slot) = self.paragraph_runs.get_mut(style) {
            *slot = Some(resolved);
        }
        resolved
    }

    fn character_run(&mut self, style: usize) -> RunProperties {
        if let Some(Some(cached)) = self.character_runs.get(style) {
            return *cached;
        }
        let resolved = self.document.character_style_run(style);
        if let Some(slot) = self.character_runs.get_mut(style) {
            *slot = Some(resolved);
        }
        resolved
    }

    /// A paragraph's effective paragraph formatting, with the style's
    /// share cached.
    fn effective_paragraph(&mut self, paragraph: &Paragraph) -> ParagraphProperties {
        let mut properties = match paragraph.style {
            Some(style) => {
                if let Some(Some(cached)) = self.paragraph_formats.get(style) {
                    *cached
                } else {
                    let resolved = self.document.paragraph_style_properties(style);
                    if let Some(slot) = self.paragraph_formats.get_mut(style) {
                        *slot = Some(resolved);
                    }
                    resolved
                }
            }
            None => ParagraphProperties::default(),
        };
        properties.overlay(&self.document.paragraph_properties(paragraph));
        properties
    }

    /// Closes the formatting tags that `wanted` no longer has, innermost
    /// first, along with anything nested inside them.
    /// Closes open tags, innermost first, until every one left is wanted.
    fn close_formatting(&mut self, open: &mut Vec<Mark>, wanted: Formatting) {
        while open.iter().any(|mark| !wanted.has(*mark)) {
            let Some(mark) = open.pop() else {
                break;
            };
            self.sink.event(mark.end());
        }
    }

    /// Opens what is wanted and not yet open, inside what is: first the
    /// marks the next run keeps, so they end up outermost and survive the
    /// change, then the rest.
    fn open_formatting(&mut self, open: &mut Vec<Mark>, wanted: Formatting, kept: Formatting) {
        const ORDER: [Mark; 3] = [Mark::Strong, Mark::Emphasis, Mark::Strike];
        for mark in ORDER {
            if wanted.has(mark) && kept.has(mark) && !open.contains(&mark) {
                self.sink.event(mark.start());
                open.push(mark);
            }
        }
        for mark in ORDER {
            if wanted.has(mark) && !open.contains(&mark) {
                self.sink.event(mark.start());
                open.push(mark);
            }
        }
    }

    fn run(&mut self, run: &'a Run) {
        match run.content {
            Inline::Text(span) if run.link.is_none() => {
                self.text_with_bare_links(self.document.text(span));
            }
            Inline::Text(span) => self
                .sink
                .event(Event::Text(Cow::Borrowed(self.document.text(span)))),
            Inline::LineBreak => self.sink.event(Event::HardBreak),
            Inline::Tab => self.sink.event(Event::Text(Cow::Borrowed("\t"))),
            Inline::Footnote(note) => {
                self.sink
                    .event(Event::FootnoteReference(Cow::Owned((note + 1).to_string())));
            }
            Inline::Image(id) => {
                if let Some(image) = self.document.image(id) {
                    self.image(image.media, image.description.as_deref());
                }
            }
            Inline::Math(span) => self.sink.event(Event::Code(Cow::Owned(mathml_text(
                self.document.text(span),
            )))),
            // A comment is a note of its own, referred to where its text
            // ends (Markdown has no comments).
            Inline::CommentEnd(id) => {
                self.sink
                    .event(Event::FootnoteReference(Cow::Owned(format!("c{}", id + 1))));
            }
            // Floating objects are written after the body.
            Inline::PageBreak
            | Inline::ColumnBreak
            | Inline::PageNumber
            | Inline::PageCount
            | Inline::Anchor(_)
            | Inline::CommentStart(_) => {}
        }
    }

    /// Text whose bare web addresses and email addresses become links,
    /// as a reader would expect them to be clickable.
    fn text_with_bare_links(&mut self, text: &'a str) {
        if !may_hold_address(text.as_bytes()) {
            if !text.is_empty() {
                self.sink.event(Event::Text(Cow::Borrowed(text)));
            }
            return;
        }
        let mut rest = text;
        while let Some((before, address, after)) = next_bare_address(rest) {
            if !before.is_empty() {
                self.sink.event(Event::Text(Cow::Borrowed(before)));
            }
            let destination = if address.contains_ascii(b'@') {
                Cow::Owned(format!("mailto:{address}"))
            } else if address.starts_with("www.") {
                Cow::Owned(format!("http://{address}"))
            } else {
                Cow::Borrowed(address)
            };
            self.sink.event(Event::Start(Tag::Link {
                destination,
                title: Cow::Borrowed(""),
            }));
            self.sink.event(Event::Text(Cow::Borrowed(address)));
            self.sink.event(Event::End(TagEnd::Link));
            rest = after;
        }
        if !rest.is_empty() {
            self.sink.event(Event::Text(Cow::Borrowed(rest)));
        }
    }

    /// An image by its media file name, with the description as its text.
    fn image(&mut self, media: usize, description: Option<&'a str>) {
        let Some(file) = self.document.media.get(media) else {
            return;
        };
        let embedded = web_picture_type(&file.name).filter(|_| {
            let embeds = self.embeds.as_mut();
            embeds.is_some_and(|embeds| embeds.take(media, file.bytes.len()))
        });
        let destination = match embedded {
            Some(kind) => {
                let mut uri = format!("data:{kind};base64,");
                crate::io::base64::encode(&file.bytes, &mut uri);
                Cow::Owned(uri)
            }
            None if self.by_path && !file.path.is_empty() => Cow::Owned(path_reference(&file.path)),
            None => Cow::Borrowed(file.name.as_str()),
        };
        self.sink.event(Event::Start(Tag::Image {
            destination,
            title: Cow::Borrowed(""),
        }));
        if let Some(description) = description {
            self.sink.event(Event::Text(Cow::Borrowed(description)));
        }
        self.sink.event(Event::End(TagEnd::Image));
    }

    /// A table as a Markdown table: the header rows (or the first row when
    /// there is none) as the head, merged cells as empty cells to keep the
    /// grid, each cell's paragraphs on one line.
    /// A chart as the table of its data: a column per series, a row per
    /// category.
    fn chart(&mut self, chart: &super::Chart) {
        let columns = chart.series.len() + 1;
        self.sink
            .event(Event::Start(Tag::Table(vec![Alignment::None; columns])));
        for (index, row) in chart.rows().enumerate() {
            let (start, end) = match index {
                0 => (Tag::TableHead, TagEnd::TableHead),
                _ => (Tag::TableRow, TagEnd::TableRow),
            };
            self.sink.event(Event::Start(start));
            for text in row {
                self.sink.event(Event::Start(Tag::TableCell));
                if !text.is_empty() {
                    self.sink.event(Event::Text(Cow::Owned(text)));
                }
                self.sink.event(Event::End(TagEnd::TableCell));
            }
            self.sink.event(Event::End(end));
        }
        self.sink.event(Event::End(TagEnd::Table));
    }

    fn table(&mut self, table: &'a Table) {
        let Some(first) = table.rows.first() else {
            return;
        };
        let columns = table
            .rows
            .iter()
            .map(|row| row.cells.len())
            .max()
            .unwrap_or(0)
            .max(table.columns.len());
        let alignments: Vec<Alignment> = (0..columns)
            .map(|column| {
                let alignment = first
                    .cells
                    .get(column)
                    .and_then(|cell| cell.blocks.first())
                    .and_then(|block| match block {
                        Block::Paragraph(paragraph) => {
                            self.document.effective_paragraph(paragraph).alignment
                        }
                        Block::Table(_) => None,
                    });
                match alignment {
                    Some(super::Alignment::Center) => Alignment::Center,
                    Some(super::Alignment::Right) => Alignment::Right,
                    Some(super::Alignment::Left | super::Alignment::Justify) => Alignment::Left,
                    None => Alignment::None,
                }
            })
            .collect();
        self.sink.event(Event::Start(Tag::Table(alignments)));
        let head_rows = (table.header_rows as usize).clamp(1, table.rows.len());
        self.sink.event(Event::Start(Tag::TableHead));
        for row in &table.rows[..head_rows] {
            if head_rows > 1 {
                self.sink.event(Event::Start(Tag::TableRow));
            }
            self.cells(&row.cells, columns, true);
            if head_rows > 1 {
                self.sink.event(Event::End(TagEnd::TableRow));
            }
        }
        self.sink.event(Event::End(TagEnd::TableHead));
        for row in &table.rows[head_rows..] {
            self.sink.event(Event::Start(Tag::TableRow));
            self.cells(&row.cells, columns, false);
            self.sink.event(Event::End(TagEnd::TableRow));
        }
        self.sink.event(Event::End(TagEnd::Table));
    }

    fn cells(&mut self, cells: &'a [super::Cell], columns: usize, header: bool) {
        for column in 0..columns {
            self.sink.event(Event::Start(Tag::TableCell));
            if let Some(cell) = cells.get(column)
                && cell.merge == Merge::Origin
            {
                let mut paragraphs = Vec::new();
                cell_paragraphs(&cell.blocks, &mut paragraphs);
                for (index, paragraph) in paragraphs.into_iter().enumerate() {
                    if index > 0 {
                        self.sink.event(Event::Text(Cow::Borrowed(" ")));
                    }
                    self.inlines(paragraph, header);
                }
            }
            self.sink.event(Event::End(TagEnd::TableCell));
        }
    }
}

/// A path as a reference to it, which decodes to the path: the characters
/// that mean something in a reference are escaped (the writer of the
/// reference escapes the others it must).
fn path_reference(path: &str) -> String {
    let mut reference = String::with_capacity(path.len());
    for character in path.chars() {
        match character {
            '%' => reference.push_str("%25"),
            '#' => reference.push_str("%23"),
            '?' => reference.push_str("%3F"),
            other => reference.push(other),
        }
    }
    reference
}

/// A cell's paragraphs in order. A nested table has no Markdown form, so
/// its cells' paragraphs flow into the outer cell.
fn cell_paragraphs<'a>(blocks: &'a [Block], out: &mut Vec<&'a Paragraph>) {
    for block in blocks {
        match block {
            Block::Paragraph(paragraph) => out.push(paragraph),
            Block::Table(table) => {
                for cell in table.rows.iter().flat_map(|row| &row.cells) {
                    if cell.merge == Merge::Origin {
                        cell_paragraphs(&cell.blocks, out);
                    }
                }
            }
        }
    }
}

/// Whitespace Markdown does not want inside a delimiter run.
fn is_space(ch: char) -> bool {
    ch == ' ' || ch == '\t' || ch == '\u{a0}'
}

/// The first bare web or email address in `text`: the text before it, the
/// address, and the text after it. An address is a whitespace-delimited
/// word starting with `http://`, `https://`, or `www.`, or holding one `@`
/// with a dot after it, less any trailing punctuation.
/// The GFM autolink rules for an email address: letters, digits, and a
/// few marks in the user part; letters, digits, hyphens, underscores, and
/// dots in the host, which ends in a letter or digit.
fn is_email_user(user: &str) -> bool {
    !user.is_empty()
        && user
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_' | '+'))
}

fn is_email_host(host: &str) -> bool {
    host.contains_ascii(b'.')
        && host
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
        && host.ends_with(|ch: char| ch.is_ascii_alphanumeric())
}

/// Whether `text` can hold an address at all: an `@`, a `://`, or `www.`
/// somewhere in it. One pass over the bytes, so that ordinary prose is
/// never split into words; `next_bare_address` decides what is one.
fn may_hold_address(text: &[u8]) -> bool {
    let mut from = 0usize;
    while let Some(relative) = scan::find_address_hint(&text[from..]) {
        let at = from + relative;
        let found = match text[at] {
            b'@' => true,
            b':' => text[at + 1..].starts_with(b"//"),
            _ => text[at..].starts_with(b"www."),
        };
        if found {
            return true;
        }
        from = at + 1;
    }
    false
}

fn next_bare_address(text: &str) -> Option<(&str, &str, &str)> {
    let ends_word = |ch: char| ch.is_whitespace() || ch == '|' || ch == '(' || ch == '<';
    let mut position = 0usize;
    // Each piece is a word and the character that ends it, which may be
    // wider than a byte (a non-breaking or ideographic space).
    for piece in text.split_inclusive(ends_word) {
        let word = piece.strip_suffix(ends_word).unwrap_or(piece);
        let start = position;
        position += piece.len();
        let trimmed = word.trim_end_matches(['.', ',', ';', ':', ')', '>', '!', '?', '"', '\'']);
        if trimmed.is_empty() {
            continue;
        }
        let is_web = trimmed.starts_with("http://")
            || trimmed.starts_with("https://")
            || trimmed.starts_with("www.");
        let is_email = !is_web
            && trimmed.matches('@').count() == 1
            && trimmed
                .split_once_ascii(b'@')
                .is_some_and(|(user, host)| is_email_user(user) && is_email_host(host));
        if (is_web && trimmed.len() > 8) || is_email {
            let end = start + trimmed.len();
            return Some((&text[..start], &text[start..end], &text[end..]));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{CharacterStyle, ParagraphStyle, Section};

    fn hidden(value: bool) -> RunProperties {
        RunProperties {
            hidden: Some(value),
            ..RunProperties::default()
        }
    }

    /// A document with a paragraph for every way a paragraph can hide its
    /// text or not (its style, a parent style, its own formatting), each
    /// with a run for every way a run can (a character style, its own).
    fn layered(default_paragraph: Option<usize>, code: bool) -> Document {
        let mut document = Document::default();
        let name = |plain: &str| {
            if code {
                "Source Code".to_string()
            } else {
                plain.to_string()
            }
        };
        document.styles.paragraph = vec![
            ParagraphStyle {
                name: "Concealed".to_string(),
                run: hidden(true),
                ..ParagraphStyle::default()
            },
            ParagraphStyle {
                name: name("Child"),
                parent: Some(0),
                ..ParagraphStyle::default()
            },
            ParagraphStyle {
                name: name("Plain"),
                ..ParagraphStyle::default()
            },
        ];
        document.styles.character = vec![
            CharacterStyle {
                name: "Shown".to_string(),
                run: hidden(false),
                ..CharacterStyle::default()
            },
            CharacterStyle {
                name: "Hidden".to_string(),
                parent: Some(0),
                run: hidden(true),
            },
        ];
        document.styles.default_paragraph = default_paragraph;
        let shown = document.intern_run_properties(hidden(false));
        let concealed = document.intern_run_properties(hidden(true));
        let mut blocks = Vec::new();
        for style in [None, Some(1), Some(2)] {
            for paragraph_own in [None, shown, concealed] {
                let mut paragraph = Paragraph {
                    style,
                    run_properties: paragraph_own,
                    ..Paragraph::default()
                };
                for run_style in [None, Some(0), Some(1)] {
                    for run_own in [None, shown, concealed] {
                        let text = format!("[{}.{}]", blocks.len(), paragraph.runs.len());
                        let span = document.push_text(&text);
                        paragraph.runs.push(Run {
                            style: run_style,
                            properties: run_own,
                            link: None,
                            revision: None,
                            content: Inline::Text(span),
                        });
                    }
                }
                blocks.push(Block::Paragraph(paragraph));
            }
        }
        document.sections.push(Section {
            blocks,
            ..Section::default()
        });
        document
    }

    #[test]
    fn hidden_text_is_what_effective_run_says_is_hidden() {
        for default_paragraph in [None, Some(0), Some(2)] {
            for code in [false, true] {
                let document = layered(default_paragraph, code);
                let mut expected = String::new();
                let mut hidden_runs = 0;
                for block in &document.sections[0].blocks {
                    let Block::Paragraph(paragraph) = block else {
                        continue;
                    };
                    for run in &paragraph.runs {
                        if document.effective_run(paragraph, run).hidden == Some(true) {
                            hidden_runs += 1;
                        } else if let Inline::Text(span) = run.content {
                            expected.push_str(document.text(span));
                        }
                    }
                }
                assert!(hidden_runs > 0 && !expected.is_empty());
                let mut events = Vec::new();
                emit_events(&document, &mut events);
                let mut emitted = String::new();
                for event in &events {
                    if let Event::Text(text) = event {
                        emitted.push_str(text.trim_end_matches('\n'));
                    }
                }
                assert_eq!(emitted, expected, "{default_paragraph:?} code {code}");
            }
        }
    }

    #[test]
    fn an_address_is_found_after_a_space_wider_than_a_byte() {
        // A non-breaking space, an ideographic space, an em space.
        for space in ['\u{a0}', '\u{3000}', '\u{2003}', ' '] {
            let text = format!("see{space}www.example.com, or{space}me@example.com.");
            let (before, address, after) = next_bare_address(&text).expect("an address");
            assert_eq!(before, format!("see{space}"));
            assert_eq!(address, "www.example.com");
            let (before, address, after) = next_bare_address(after).expect("an address");
            assert_eq!(before, format!(", or{space}"));
            assert_eq!(address, "me@example.com");
            assert_eq!(after, ".");
        }
    }

    #[test]
    fn text_that_cannot_hold_an_address_holds_none() {
        let samples = [
            "",
            "plain prose, with a full stop. And: a colon; no address",
            "mail me@example.com today",
            "see http://example.com/a and https://example.org.",
            "at www.example.com, or (www.example.org)",
            "www without a dot, http: without slashes, a lone @",
            "ftp://example.com is no web address but has ://",
            "an @ at the end @",
            "x.www.y and w.w.w. and ...www",
            "caf\u{e9} \u{2014} na\u{ef}ve@example.com \u{2603}",
            ":",
            ".",
            "://",
        ];
        for sample in samples {
            let found = next_bare_address(sample).is_some();
            assert!(may_hold_address(sample.as_bytes()) || !found, "{sample:?}");
        }
        assert!(!may_hold_address(b"plain prose. No address: none"));
        assert!(may_hold_address(b"me@example.com"));
        assert!(may_hold_address(b"http://example.com"));
        assert!(may_hold_address(b"www.example.com"));
    }

    /// The prefilter says what its definition says (an `@`, a `://`, or a
    /// `www.`) wherever the marker falls in the eight-byte words it is
    /// searched by, and with runs of `w` around it.
    #[test]
    fn the_address_prefilter_matches_its_definition_at_every_offset() {
        let holds = |text: &[u8]| {
            text.contains(&b'@')
                || text.windows(3).any(|window| window == b"://")
                || text.windows(4).any(|window| window == b"www.")
        };
        let pieces: [&[u8]; 12] = [
            b"@", b"://", b"www.", b"ww.", b"wwww.", b"w", b"ww", b"www", b":/", b".", b"w.w", b":",
        ];
        for piece in pieces {
            for before in 0..20 {
                for after in [0usize, 1, 7, 9] {
                    for filler in *b"aw" {
                        let mut text = vec![b'a'; before];
                        text.extend_from_slice(piece);
                        text.extend(std::iter::repeat_n(filler, after));
                        assert_eq!(may_hold_address(&text), holds(&text), "{text:?}");
                        let mut text = vec![b'w'; before];
                        text.extend_from_slice(piece);
                        text.extend(std::iter::repeat_n(b'a', after));
                        assert_eq!(may_hold_address(&text), holds(&text), "{text:?}");
                    }
                }
            }
        }
    }
}
