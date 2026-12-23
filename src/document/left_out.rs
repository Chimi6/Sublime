//! What a conversion leaves out, counted by kind and said once each.
//!
//! A reader counts what it meets and the model cannot hold
//! (`Document::left_out`); `of` adds what the model holds and the target
//! cannot. `LeftOut::report` then says each kind in one line with its
//! count. The rule for what is a loss, what a warning, and what is not
//! said at all is in `DOCS/CONTRIBUTING.md`, What to report.

use crate::converter::Location;
use crate::document::markdown::Pictures;
use crate::document::{Block, Document, FloatingContent, Inline, PageVariants, RevisionKind};
use crate::event::Context;

/// Words, data or pictures gone, or something said about them: a loss.
/// Anything else worth a line is a warning.
const LOSS: bool = true;
const WARNING: bool = false;

macro_rules! items {
    ($($(#[$doc:meta])* $name:ident, $weight:ident, $one:literal, $many:literal;)*) => {
        /// A kind of thing that may be left out.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Item {
            $($(#[$doc])* $name,)*
        }

        /// Per item: whether it is a loss, and what became of one and of
        /// many, after the count.
        static WORDS: &[(bool, &str, &str)] = &[$(($weight, $one, $many),)*];

        const ITEMS: usize = [$(Item::$name),*].len();
    };
}

items! {
    DeletedText, LOSS, "tracked deletion was applied: the deleted text is left out", "tracked deletions were applied: the deleted text is left out";
    Comment, LOSS, "comment was left out", "comments were left out";
    PageText, LOSS, "header or footer was left out", "headers and footers were left out";
    HiddenText, LOSS, "piece of hidden text was left out", "pieces of hidden text were left out";
    Picture, LOSS, "picture was left out", "pictures were left out";
    /// A picture whose file name or path stays in the text.
    PictureNamed, LOSS, "picture was left out: the text gives only its name", "pictures were left out: the text gives only their names";
    Chart, LOSS, "chart was left out", "charts were left out";
    Drawing, LOSS, "drawing was left out", "drawings were left out";
    /// A diagram (SmartArt) of which the words were kept.
    Diagram, LOSS, "diagram was left out, but its text is kept", "diagrams were left out, but their text is kept";
    /// An embedded file (an OLE object), whose preview may be a picture.
    Embedded, LOSS, "embedded object was left out, but for any picture of it", "embedded objects were left out, but for any pictures of them";
    /// A form's field with what was filled in.
    Field, LOSS, "form field was left out, with what was filled in", "form fields were left out, with what was filled in";
    Player, LOSS, "video, sound or embedded page was left out", "videos, sounds or embedded pages were left out";
    EquationLost, LOSS, "equation was left out", "equations were left out";
    Formula, LOSS, "formula was saved as its value", "formulas were saved as their values";
    /// A formula with no result stored: its cell comes out empty.
    UnvaluedFormula, LOSS, "formula has no value stored in the file: its cell is empty", "formulas have no value stored in the file: their cells are empty";
    /// Shown by the output, which has no way to say it was hidden.
    HiddenSheet, LOSS, "hidden sheet is written like the others, no longer hidden", "hidden sheets are written like the others, no longer hidden";
    HiddenRow, LOSS, "hidden row is written like the others, no longer hidden", "hidden rows are written like the others, no longer hidden";
    HiddenColumn, LOSS, "hidden column is written like the others, no longer hidden", "hidden columns are written like the others, no longer hidden";
    /// A key given twice, of which the last value stands.
    RepeatedKey, LOSS, "repeated key was dropped: the last value given is kept", "repeated keys were dropped: the last value given is kept";

    Insertion, WARNING, "tracked insertion was applied: it is ordinary text now", "tracked insertions were applied: they are ordinary text now";
    Highlight, WARNING, "piece of highlighted text is kept without its highlight", "pieces of highlighted text are kept without their highlight";
    TextBox, WARNING, "text box is written after the body text", "text boxes are written after the body text";
    Shape, WARNING, "drawn shape without text was left out", "drawn shapes without text were left out";
    Equation, WARNING, "equation is written as plain text", "equations are written as plain text";
    ChartTable, WARNING, "chart is written as a table of its numbers", "charts are written as tables of their numbers";
    FieldText, WARNING, "form field is written as plain text", "form fields are written as plain text";
    MarkupComment, WARNING, "HTML comment was left out", "HTML comments were left out";
    Tag, WARNING, "raw HTML tag was left out, the text around it kept", "raw HTML tags were left out, the text around them kept";
    Conditional, WARNING, "conditional format was left out: the cells keep their values", "conditional formats were left out: the cells keep their values";
    Validation, WARNING, "data validation rule was left out: the cells keep their values", "data validation rules were left out: the cells keep their values";
    Documents, WARNING, "document is written as an array of one", "documents in one file are written as one array";
}

/// How many of each item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut([u32; ITEMS]);

impl Default for LeftOut {
    fn default() -> Self {
        LeftOut([0; ITEMS])
    }
}

impl LeftOut {
    pub fn add(&mut self, item: Item) {
        self.add_many(item, 1);
    }

    pub fn add_many(&mut self, item: Item, count: usize) {
        let slot = &mut self.0[item as usize];
        *slot = slot.saturating_add(u32::try_from(count).unwrap_or(u32::MAX));
    }

    pub fn count(&self, item: Item) -> u32 {
        self.0[item as usize]
    }

    pub fn add_all(&mut self, other: &LeftOut) {
        for (slot, count) in self.0.iter_mut().zip(other.0) {
            *slot = slot.saturating_add(count);
        }
    }

    /// Says each kind once with its count, losses first.
    #[inline(never)]
    pub fn report(&self, converter: &'static str, context: &mut Context<'_>) {
        for (count, (is_loss, one, many)) in self.0.iter().zip(WORDS) {
            if *count == 0 {
                continue;
            }
            let words = if *count == 1 { one } else { many };
            let message = format!("{count} {words}");
            if *is_loss {
                context.loss(converter, Location::default(), message);
            } else {
                context.warning(message);
            }
        }
    }
}

/// The format a document is written in, for what it cannot hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Written from the Markdown event stream (`document::markdown`).
    Markdown,
    Html(Pictures),
    Text,
    Pdf,
    /// Written from the model.
    Docx,
    Odt,
    Rtf,
    Pages,
    Epub,
}

impl Target {
    fn is_from_events(self) -> bool {
        matches!(
            self,
            Target::Markdown | Target::Html(_) | Target::Text | Target::Pdf
        )
    }

    /// Whether a picture of this file name's kind is carried.
    fn holds_picture(self, name: &str) -> bool {
        let extension = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        let extension = extension.as_str();
        match self {
            Target::Markdown | Target::Text => false,
            Target::Html(Pictures::Embedded) | Target::Epub => web_picture_type(name).is_some(),
            Target::Html(_) => false,
            Target::Rtf => matches!(extension, "png" | "jpg" | "jpeg" | "emf" | "wmf" | "bmp"),
            // The PDF composer says which it could not set.
            Target::Pdf | Target::Docx | Target::Odt | Target::Pages => true,
        }
    }
}

/// The media type of a picture browsers and book readers show, by its
/// file name.
pub fn web_picture_type(name: &str) -> Option<&'static str> {
    let extension = name.rsplit('.').next()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "svg" => Some("image/svg+xml"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// Reports what is left out of `document` when it is written as `target`.
pub fn report(
    document: &Document,
    target: Target,
    converter: &'static str,
    context: &mut Context<'_>,
) {
    of(document, target).report(converter, context);
}

/// What the reader left out, and what `target` cannot hold of the rest.
pub fn of(document: &Document, target: Target) -> LeftOut {
    let mut left_out = document.left_out.clone();
    let from_events = target.is_from_events();
    let drops_pages = from_events || target == Target::Epub;
    if drops_pages {
        for section in &document.sections {
            for variants in [&section.headers, &section.footers] {
                left_out.add_many(Item::PageText, parts_with_text(variants));
            }
        }
    }
    if target == Target::Epub {
        left_out.add_many(Item::Comment, document.comments.len());
    }
    let mut pictures = 0;
    for image in &document.images {
        pictures += usize::from(!holds_media(document, target, image.media));
    }
    for object in &document.floating {
        match &object.content {
            FloatingContent::Image(media) => {
                pictures += usize::from(!holds_media(document, target, *media));
            }
            FloatingContent::Chart(_) => match target {
                Target::Docx | Target::Odt => {}
                Target::Rtf => left_out.add(Item::Chart),
                _ => left_out.add(Item::ChartTable),
            },
            FloatingContent::TextBox { blocks, .. } => {
                let has_text = has_content(blocks);
                if from_events && has_text {
                    left_out.add(Item::TextBox);
                } else if drops_pages && !has_text {
                    left_out.add(Item::Shape);
                }
            }
        }
    }
    let named = matches!(target, Target::Markdown | Target::Html(_));
    let item = if named {
        Item::PictureNamed
    } else {
        Item::Picture
    };
    left_out.add_many(item, pictures);
    count_runs(document, target, &mut left_out);
    left_out
}

fn holds_media(document: &Document, target: Target, media: usize) -> bool {
    document
        .media
        .get(media)
        .is_some_and(|media| target.holds_picture(&media.name))
}

/// The variants of a header or footer that say something: a page number
/// alone is the page's, not the document's.
fn parts_with_text(variants: &PageVariants) -> usize {
    [&variants.default, &variants.first, &variants.even]
        .into_iter()
        .flatten()
        .filter(|blocks| has_content(blocks))
        .count()
}

/// Whether blocks hold text or a picture.
fn has_content(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| match block {
        Block::Paragraph(paragraph) => paragraph.runs.iter().any(|run| match run.content {
            Inline::Text(span) => span.start != span.end,
            Inline::Image(_) | Inline::Math(_) | Inline::Footnote(_) => true,
            _ => false,
        }),
        Block::Table(table) => table
            .rows
            .iter()
            .flat_map(|row| &row.cells)
            .any(|cell| has_content(&cell.blocks)),
    })
}

/// Counts what is told by the runs: tracked changes, hidden and
/// highlighted text, and equations, where the target does not hold them. The runs are walked
/// only when the document's tables say there is something to find.
fn count_runs(document: &Document, target: Target, left_out: &mut LeftOut) {
    let drops_changes = target.is_from_events() || target == Target::Epub;
    let drops_hidden = drops_changes || target == Target::Pages;
    let hides = drops_hidden && {
        let paragraph = document.styles.paragraph.iter().map(|style| &style.run);
        let character = document.styles.character.iter().map(|style| &style.run);
        paragraph
            .chain(character)
            .chain(&document.run_properties)
            .any(|properties| properties.hidden == Some(true))
    };
    let highlights = target.is_from_events()
        && document
            .run_properties
            .iter()
            .any(|properties| properties.highlight.is_some());
    let has_changes = !document.revisions.is_empty();
    let mut walk = RunWalk {
        document,
        left_out,
        changes: drops_changes && has_changes,
        // Pages tracks changes in the body's text alone.
        cell_changes: (drops_changes || target == Target::Pages) && has_changes,
        hidden: hides,
        highlights,
        equations: document.has_equations && !matches!(target, Target::Odt | Target::Epub),
    };
    if !(walk.cell_changes || walk.hidden || walk.highlights || walk.equations) {
        return;
    }
    for section in &document.sections {
        walk.blocks(&section.blocks);
    }
    walk.changes = walk.cell_changes;
    for object in &document.floating {
        if let FloatingContent::TextBox { blocks, .. } = &object.content {
            walk.blocks(blocks);
        }
    }
    for note in &document.footnotes {
        walk.blocks(&note.blocks);
    }
}

struct RunWalk<'d, 'l> {
    document: &'d Document,
    left_out: &'l mut LeftOut,
    /// Count tracked changes here, and in table cells.
    changes: bool,
    cell_changes: bool,
    hidden: bool,
    highlights: bool,
    equations: bool,
}

impl RunWalk<'_, '_> {
    /// Runs of one change, or hidden one after the other, are one piece.
    /// Depth is the reader's, which its own limit bounds.
    fn blocks(&mut self, blocks: &[Block]) {
        for block in blocks {
            let paragraph = match block {
                Block::Paragraph(paragraph) => paragraph,
                Block::Table(table) => {
                    let outside = std::mem::replace(&mut self.changes, self.cell_changes);
                    for cell in table.rows.iter().flat_map(|row| &row.cells) {
                        self.blocks(&cell.blocks);
                    }
                    self.changes = outside;
                    continue;
                }
            };
            let mut last_change = None;
            let mut was_hidden = false;
            let mut was_marked = false;
            for run in &paragraph.runs {
                if self.equations && matches!(run.content, Inline::Math(_)) {
                    self.left_out.add(Item::Equation);
                }
                if self.changes && run.revision != last_change {
                    last_change = run.revision;
                    match self.document.revision(run).map(|revision| revision.kind) {
                        Some(RevisionKind::Deletion) => self.left_out.add(Item::DeletedText),
                        Some(RevisionKind::Insertion) => self.left_out.add(Item::Insertion),
                        None => {}
                    }
                }
                if self.highlights && matches!(run.content, Inline::Text(_)) {
                    let is_marked = self.document.run_properties(run).highlight.is_some();
                    if is_marked && !was_marked {
                        self.left_out.add(Item::Highlight);
                    }
                    was_marked = is_marked;
                }
                if self.hidden && matches!(run.content, Inline::Text(_)) {
                    let properties = self.document.effective_run(paragraph, run);
                    let is_hidden =
                        properties.hidden == Some(true) && !self.document.is_deleted(run);
                    if is_hidden && !was_hidden {
                        self.left_out.add(Item::HiddenText);
                    }
                    was_hidden = is_hidden;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::converter::ConvertOptions;
    use crate::event::{CollectingSink, Event};

    #[test]
    fn each_kind_is_said_once_with_its_count() {
        let mut left_out = LeftOut::default();
        left_out.add(Item::Shape);
        left_out.add_many(Item::Comment, 3);
        left_out.add(Item::Formula);
        let options = ConvertOptions::default();
        let mut sink = CollectingSink::new();
        left_out.report("fake", &mut Context::new(&mut sink, &options));
        let said: Vec<String> = sink
            .events()
            .iter()
            .map(|event| match event {
                Event::LossDetected { description, .. } => format!("loss: {description}"),
                Event::Warning { message } => format!("warning: {message}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            said,
            [
                "loss: 3 comments were left out",
                "loss: 1 formula was saved as its value",
                "warning: 1 drawn shape without text was left out",
            ]
        );
    }
}
