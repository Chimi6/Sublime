//! The document model: the structure and formatting that document formats
//! share. Readers (Pages, later HTML and Word) fill it; writers (Word,
//! later PDF) render it; the Markdown event stream is a projection of it.
//! It is the hub between document formats, kept to what those formats can
//! all express, with every property optional so "not set" means "inherit".
//!
//! Layout: the document owns the tables, and paragraphs and runs hold
//! indices into them. Text is one arena the runs point into by byte range;
//! run and paragraph properties, links, revisions, images, and strings
//! (fonts, languages) are interned once and shared, so a run is a few
//! words and a document of 170,000 runs is a few megabytes.
//!
//! Units: points for lengths and font sizes, sRGB bytes for colors.

use crate::io::digits::Digits;
use std::collections::HashMap;

pub mod from_events;
pub mod left_out;
pub mod markdown;

/// Index of a style in its table.
pub type StyleId = usize;
/// Index of a footnote in `Document::footnotes`.
pub type NoteId = usize;
/// Index of a media file in `Document::media`.
pub type MediaId = usize;
/// Index into one of the document's interned tables.
pub type Id = u32;

/// A byte range of `Document::text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

/// Not `Clone` or comparable as a whole: a document is built once and
/// read; the parts that tests compare carry their own derives.
#[derive(Default)]
pub struct Document {
    pub styles: StyleTable,
    pub sections: Vec<Section>,
    pub footnotes: Vec<Note>,
    /// Reviewers' comments, each on the text between its
    /// `Inline::CommentStart` and `Inline::CommentEnd` runs.
    pub comments: Vec<Comment>,
    /// The colour the pages are filled with, when not white.
    pub page_color: Option<Color>,
    pub media: Vec<Media>,
    /// Font files the document carries (Word's and OpenDocument's
    /// embedded fonts), for fonts the reader's machine may not have.
    pub fonts: Vec<EmbeddedFont>,
    /// Objects placed on pages rather than in the text flow.
    pub floating: Vec<FloatingObject>,
    /// Every run's text, in reading order; runs hold spans of it.
    pub text: String,
    /// Interned strings: font names and language tags.
    pub strings: Vec<String>,
    string_ids: HashMap<String, usize>,
    /// Link targets, interned.
    pub links: Vec<String>,
    link_ids: HashMap<String, usize>,
    pub revisions: Vec<Revision>,
    pub images: Vec<InlineImage>,
    /// Direct run formatting, interned; `None` on a run means none.
    pub run_properties: Vec<RunProperties>,
    pub paragraph_properties: Vec<ParagraphProperties>,
    /// Sets of tab stops paragraphs name by index.
    pub tab_sets: Vec<Vec<TabStop>>,
    /// Shape outlines floating shapes name by index.
    pub paths: Vec<ShapePath>,
    /// What the reader met and this model has no place for.
    pub left_out: left_out::LeftOut,
    /// Set by `push_math`: some run is an equation.
    has_equations: bool,
}

/// A tab stop: where it is, how text aligns to it, and what fills the gap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TabStop {
    /// From the left margin, in points.
    pub position: f32,
    pub alignment: TabAlignment,
    /// The character repeated across the gap (a dot leader), if any.
    pub leader: Option<char>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabAlignment {
    Left,
    Center,
    Right,
    /// On the decimal point.
    Decimal,
}

/// A text box, shape with text, or image placed on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct FloatingObject {
    /// Zero-based page of the document.
    pub page: u32,
    /// Position of the top-left corner from the page's top-left, in points.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub content: FloatingContent,
    /// Moves with the text: anchored by an `Inline::Anchor` run, `y` then
    /// measured from the top of the anchoring paragraph (`x` stays from the
    /// page's left edge, and `page` is only an estimate).
    pub follows_text: bool,
    /// How the text flows around it.
    pub wrap: TextWrap,
    /// Drawn on every page a header or footer is on, from that header or
    /// footer (its position then on each such page); `None` on one page.
    pub repeats: Option<PagePart>,
    /// Drawn behind the text rather than over it.
    pub behind: bool,
}

/// A header or footer: which, and on which pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PagePart {
    pub footer: bool,
    pub pages: PageKind,
}

/// The pages a header or footer variant is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    /// Every page but those with a variant of their own.
    Default,
    First,
    Even,
}

/// How text flows around a floating object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextWrap {
    /// Beside it, on either side.
    #[default]
    Around,
    /// Above and below it only.
    TopAndBottom,
    /// Not at all: it sits over (or under) the text.
    None,
    /// In the text line, like a character, at its anchor (which it moves
    /// with); its position is unused.
    Inline,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FloatingContent {
    Image(MediaId),
    /// A chart: its data and how it is drawn.
    Chart(Chart),
    /// A drawn shape, with or without text (a text box is a rectangle).
    TextBox {
        blocks: Vec<Block>,
        fill: Option<Color>,
        /// Its outline, when drawn.
        line: Option<Border>,
        geometry: ShapeGeometry,
        /// Mirrored left-right, top-bottom.
        flip: (bool, bool),
        /// Marks at a line's start and end.
        ends: (Option<LineEnd>, Option<LineEnd>),
    },
}

/// A chart's data: its series of values over shared categories.
#[derive(Debug, Clone, PartialEq)]
pub struct Chart {
    pub kind: ChartKind,
    pub categories: Vec<String>,
    pub series: Vec<ChartSeries>,
}

impl Chart {
    /// The chart as a table: a row naming the series, then one of each
    /// category's name and values.
    pub fn rows(&self) -> impl Iterator<Item = Vec<String>> + '_ {
        let names = self.series.iter().map(|series| series.name.clone());
        let head = std::iter::once(String::new()).chain(names).collect();
        let body = self.categories.iter().enumerate().map(|(index, category)| {
            let values = self.series.iter().map(move |series| {
                let value = series.values.get(index).copied().flatten();
                value.map(|value| value.to_string()).unwrap_or_default()
            });
            std::iter::once(category.clone()).chain(values).collect()
        });
        std::iter::once(head).chain(body)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChartSeries {
    pub name: String,
    /// One per category; `None` where the series has no value.
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartKind {
    /// Vertical bars.
    Column,
    /// Horizontal bars.
    Bar,
    Line,
    Area,
    Pie,
    Scatter,
}

/// A mark drawn at the end of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineEnd {
    Arrow,
    OpenArrow,
    Diamond,
    Circle,
}

/// A shape's outline, from Word's preset shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ShapeGeometry {
    #[default]
    Rectangle,
    RoundedRectangle,
    Ellipse,
    Triangle,
    RightTriangle,
    Diamond,
    Pentagon,
    Hexagon,
    Octagon,
    Star,
    RightArrow,
    LeftArrow,
    UpArrow,
    DownArrow,
    /// An open line from the top-left corner to the bottom-right.
    Line,
    /// Any other outline: an index into `Document::paths`.
    Path(u32),
}

/// A shape's outline drawn in its own box (`width` x `height` points).
#[derive(Debug, Clone, PartialEq)]
pub struct ShapePath {
    pub width: f32,
    pub height: f32,
    pub steps: Vec<PathStep>,
}

/// One step of an outline, in points within the shape's box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathStep {
    Move(f32, f32),
    Line(f32, f32),
    /// A cubic curve: two control points, then the end.
    Curve([(f32, f32); 3]),
    Close,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StyleTable {
    pub paragraph: Vec<ParagraphStyle>,
    pub character: Vec<CharacterStyle>,
    pub list: Vec<ListStyle>,
    /// The paragraph style a paragraph without one of its own takes (Word's
    /// `w:default="1"` style, usually Normal), if the source names one.
    pub default_paragraph: Option<StyleId>,
}

impl StyleTable {
    pub fn paragraph_named(&self, name: &str) -> Option<StyleId> {
        self.paragraph.iter().position(|style| style.name == name)
    }
}

/// The level of a built-in heading style's name (`heading 2`, `Heading 2`):
/// Word's headings carry their outline level, and writers that leave it
/// out (Google Docs) still name them.
pub fn heading_number(name: &str) -> Option<u8> {
    let lower = name.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("heading")?.trim();
    let level: u8 = rest.unsigned()?;
    (1..=9).contains(&level).then_some(level)
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParagraphStyle {
    pub name: String,
    pub parent: Option<StyleId>,
    pub paragraph: ParagraphProperties,
    pub run: RunProperties,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CharacterStyle {
    pub name: String,
    pub parent: Option<StyleId>,
    pub run: RunProperties,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ListStyle {
    pub name: String,
    /// One entry per nesting level, outermost first.
    pub levels: Vec<ListLevel>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ListLevel {
    pub label: ListLabel,
    /// Indent of the paragraph text from the margin.
    pub indent: f32,
    /// Indent of the label; usually less than `indent`.
    pub label_indent: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum ListLabel {
    #[default]
    None,
    /// A literal marker such as a bullet character.
    Text(String),
    Number(NumberFormat),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberFormat {
    pub kind: NumberKind,
    /// Text around the number, with `%1` standing for it, e.g. `%1.`.
    pub pattern: String,
    /// The number follows its parent levels' numbers (1.2.3), as a Word
    /// multi-level list writes it.
    pub tiered: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumberKind {
    Decimal,
    LowerLetter,
    UpperLetter,
    LowerRoman,
    UpperRoman,
}

impl NumberFormat {
    /// The label for `number`, e.g. `3.` or `(c)`.
    pub fn label(&self, number: u32) -> String {
        self.pattern.replace("%1", &self.kind.format(number))
    }
}

impl NumberKind {
    /// `number` in this style: 4, d, D, iv, IV. Letters run a..z, then aa..zz
    /// as Word counts them. Past what each style can write in reason (780,
    /// thirty `z`s; 3,999, `mmmcmxcix`) a number is decimal, as in Word, so
    /// a start value from the file cannot make a label of millions.
    pub fn format(self, number: u32) -> String {
        let too_long = match self {
            NumberKind::Decimal => false,
            NumberKind::LowerLetter | NumberKind::UpperLetter => number > 780,
            NumberKind::LowerRoman | NumberKind::UpperRoman => number > 3999,
        };
        if too_long {
            return number.to_string();
        }
        match self {
            NumberKind::Decimal => number.to_string(),
            NumberKind::LowerLetter | NumberKind::UpperLetter => {
                let base = if self == NumberKind::LowerLetter {
                    b'a'
                } else {
                    b'A'
                };
                let index = number.max(1) - 1;
                let letter = (base + (index % 26) as u8) as char;
                letter.to_string().repeat(index as usize / 26 + 1)
            }
            NumberKind::LowerRoman | NumberKind::UpperRoman => {
                let mut rest = number.max(1);
                let mut out = String::new();
                for (value, digits) in [
                    (1000, "m"),
                    (900, "cm"),
                    (500, "d"),
                    (400, "cd"),
                    (100, "c"),
                    (90, "xc"),
                    (50, "l"),
                    (40, "xl"),
                    (10, "x"),
                    (9, "ix"),
                    (5, "v"),
                    (4, "iv"),
                    (1, "i"),
                ] {
                    while rest >= value {
                        out.push_str(digits);
                        rest -= value;
                    }
                }
                if self == NumberKind::UpperRoman {
                    out.to_uppercase()
                } else {
                    out
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Section {
    pub page: PageSetup,
    pub columns: u16,
    /// The space between equal columns, in points, when stated.
    pub column_gap: Option<f32>,
    /// Columns of their own widths: each one's width and the gap after it,
    /// in points (empty when the columns are equal).
    pub column_widths: Vec<(f32, f32)>,
    /// How the section begins relative to the previous one.
    pub start: SectionStart,
    pub headers: PageVariants,
    pub footers: PageVariants,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SectionStart {
    /// On a new page.
    #[default]
    NewPage,
    /// Where the previous section ended, as for a column change.
    Continuous,
}

/// A header or footer, with the pages it may differ on. `default` is the
/// odd pages when `even` is set, and every page otherwise.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PageVariants {
    pub default: Option<Vec<Block>>,
    pub first: Option<Vec<Block>>,
    pub even: Option<Vec<Block>>,
}

impl PageVariants {
    pub fn is_empty(&self) -> bool {
        self.default.is_none() && self.first.is_none() && self.even.is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PageSetup {
    pub width: f32,
    pub height: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub margin_left: f32,
    pub margin_right: f32,
    /// Distance of the header from the top edge, and of the footer from
    /// the bottom edge.
    pub header_distance: f32,
    pub footer_distance: f32,
    /// The number the section's pages start counting from, when it restarts.
    pub page_number_start: Option<u32>,
}

impl Default for PageSetup {
    /// US Letter with one-inch margins.
    fn default() -> Self {
        PageSetup {
            width: 612.0,
            height: 792.0,
            margin_top: 72.0,
            margin_bottom: 72.0,
            margin_left: 72.0,
            margin_right: 72.0,
            header_distance: 36.0,
            footer_distance: 36.0,
            page_number_start: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Paragraph),
    /// Boxed: a table carries far more than a paragraph, and every block
    /// would otherwise be as large as one.
    Table(Box<Table>),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Paragraph {
    pub style: Option<StyleId>,
    /// Direct formatting on top of the style (`Document::paragraph_properties`).
    pub properties: Option<Id>,
    /// Direct character formatting set on the whole paragraph, under
    /// each run's own (`Document::run_properties`).
    pub run_properties: Option<Id>,
    /// The paragraph mark's own character formatting (Word's `pPr/rPr`),
    /// over the paragraph's: it sizes the paragraph's end (an empty
    /// paragraph's whole line) and does not apply to its text.
    pub mark: Option<Id>,
    pub list: Option<ListItem>,
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListItem {
    pub style: StyleId,
    /// Nesting level, zero-based.
    pub level: u8,
    /// This item starts a new list (numbering restarts).
    pub starts_list: bool,
    /// The number the list starts at when this item starts it.
    pub start: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ParagraphProperties {
    pub alignment: Option<Alignment>,
    /// From the left margin, as Pages measures it.
    pub first_line_indent: Option<f32>,
    pub left_indent: Option<f32>,
    pub right_indent: Option<f32>,
    pub space_before: Option<f32>,
    pub space_after: Option<f32>,
    pub line_spacing: Option<LineSpacing>,
    pub keep_with_next: Option<bool>,
    pub keep_lines_together: Option<bool>,
    pub widow_control: Option<bool>,
    pub outline_level: Option<u8>,
    pub background: Option<Color>,
    /// No space between this paragraph and a neighbour of the same style
    /// (Word's contextual spacing).
    pub contextual_spacing: Option<bool>,
    /// A rule or box around the paragraph.
    pub border: Option<ParagraphBorder>,
    /// Its tab stops, an index into `Document::tab_sets`.
    pub tabs: Option<u32>,
    /// Starts on a new page.
    pub page_break_before: Option<bool>,
}

/// The lines around a paragraph: which sides, drawn with one line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParagraphBorder {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
    pub line: Border,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alignment {
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineSpacing {
    /// A multiple of the font's line height.
    Relative(f32),
    /// Points, at least.
    Minimum(f32),
    /// Points, exactly.
    Exact(f32),
}

/// Character formatting. Fonts and languages are interned strings
/// (`Document::string`), so the whole struct is a few words and copies.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RunProperties {
    pub font: Option<Id>,
    pub size: Option<f32>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub color: Option<Color>,
    pub highlight: Option<Color>,
    pub baseline: Option<Baseline>,
    pub caps: Option<Caps>,
    pub language: Option<Id>,
    /// Text the source hides (Word's hidden text): kept, but not shown.
    pub hidden: Option<bool>,
    /// Raised (positive) or lowered text, in points.
    pub shift: Option<f32>,
    /// Extra space between letters (negative to condense), in points.
    pub letter_spacing: Option<f32>,
    /// Letters stretched (over 100) or narrowed, in percent of their width.
    pub width_scale: Option<f32>,
}

impl RunProperties {
    /// `other` on top of `self`: set fields win.
    #[inline(never)]
    pub fn overlay(&mut self, other: &RunProperties) {
        macro_rules! take {
            ($($field:ident),*) => {
                $( if other.$field.is_some() { self.$field = other.$field; } )*
            };
        }
        take!(
            font,
            size,
            bold,
            italic,
            underline,
            strike,
            color,
            highlight,
            baseline,
            caps,
            language,
            hidden,
            shift,
            letter_spacing,
            width_scale
        );
    }

    pub fn is_empty(&self) -> bool {
        *self == RunProperties::default()
    }
}

impl ParagraphProperties {
    #[inline(never)]
    pub fn overlay(&mut self, other: &ParagraphProperties) {
        macro_rules! take {
            ($($field:ident),*) => {
                $( if other.$field.is_some() { self.$field = other.$field; } )*
            };
        }
        take!(
            alignment,
            first_line_indent,
            left_indent,
            right_indent,
            space_before,
            space_after,
            line_spacing,
            keep_with_next,
            keep_lines_together,
            widow_control,
            outline_level,
            background,
            contextual_spacing,
            border,
            tabs,
            page_break_before
        );
    }

    pub fn is_empty(&self) -> bool {
        *self == ParagraphProperties::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Baseline {
    Superscript,
    Subscript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caps {
    All,
    Small,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl Color {
    pub fn hex(&self) -> String {
        format!("{:02X}{:02X}{:02X}", self.red, self.green, self.blue)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    /// Named character style, if any.
    pub style: Option<StyleId>,
    /// Direct formatting on top of the style and the paragraph's
    /// (`Document::run_properties`).
    pub properties: Option<Id>,
    /// The run is part of a link to this target (`Document::links`).
    pub link: Option<Id>,
    /// The run is a tracked change (`Document::revisions`).
    pub revision: Option<Id>,
    pub content: Inline,
}

/// A tracked change on a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    pub kind: RevisionKind,
    pub author: Option<String>,
    /// When the change was made, as `YYYY-MM-DDTHH:MM:SSZ`.
    pub date: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevisionKind {
    Insertion,
    Deletion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inline {
    Text(Span),
    LineBreak,
    Tab,
    /// A page break; usually the only content of its paragraph.
    PageBreak,
    /// A column break: what follows starts the next column.
    ColumnBreak,
    /// An equation, as MathML (a span of the text arena).
    Math(Span),
    Footnote(NoteId),
    /// An image (`Document::images`).
    Image(Id),
    /// The current page number, as a field.
    PageNumber,
    /// The number of pages, as a field.
    PageCount,
    /// Where a floating object (`Document::floating`) that moves with the
    /// text is anchored.
    Anchor(Id),
    /// Where the text a comment (`Document::comments`) is on begins.
    CommentStart(Id),
    /// Where it ends.
    CommentEnd(Id),
}

#[derive(Debug, Clone, PartialEq)]
pub struct InlineImage {
    pub media: MediaId,
    pub width: f32,
    pub height: f32,
    pub description: Option<String>,
    pub placement: Placement,
    /// The share of the picture cut from each edge (left, top, right,
    /// bottom; 0.1 is a tenth), when it is cropped.
    pub crop: Option<[f32; 4]>,
}

/// Where an image sits: in the text line, or floating beside it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Placement {
    #[default]
    Inline,
    /// Anchored to the paragraph, with text wrapping around it.
    Floating {
        horizontal: Anchor,
        vertical: Anchor,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchor {
    pub from: AnchorBase,
    /// Offset in points from `from`.
    pub offset: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorBase {
    Page,
    Margin,
    /// The line the image is anchored in (vertical only).
    Line,
}

/// A reviewer's comment.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Comment {
    pub author: String,
    pub initials: Option<String>,
    /// When it was made, as ISO 8601 (`2026-09-23T12:00:00Z`).
    pub date: Option<String>,
    /// Its text, paragraphs separated by newlines.
    pub text: String,
    /// The comment this one replies to, in a thread; a reply shares its
    /// parent's text range and has no markers of its own.
    pub reply_to: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Note {
    pub blocks: Vec<Block>,
}

/// One face of an embedded font family: a TrueType or OpenType file.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbeddedFont {
    pub family: String,
    pub bold: bool,
    pub italic: bool,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Media {
    /// File name inside the package, unique.
    pub name: String,
    /// Its path in the source; empty when it is no file of its own there
    /// (RTF, `data:` URIs).
    pub path: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Table {
    pub rows: Vec<Row>,
    pub header_rows: u32,
    /// Column widths in points.
    pub columns: Vec<f32>,
    /// The table's grid lines, when the source states them (`None` leaves a
    /// writer's own default).
    pub borders: Option<TableBorders>,
    /// The space between a cell's edges and its text, when the source states it.
    pub cell_margins: Option<CellMargins>,
    /// Where the table sits across the text column, when stated.
    pub alignment: Option<Alignment>,
    /// Its indent from the left margin, in points, when stated.
    pub indent: Option<f32>,
}

/// Cell padding in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CellMargins {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

/// A table's outer edges and inner grid lines; `None` on a side is no line.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TableBorders {
    pub top: Option<Border>,
    pub bottom: Option<Border>,
    pub left: Option<Border>,
    pub right: Option<Border>,
    pub inside_horizontal: Option<Border>,
    pub inside_vertical: Option<Border>,
}

/// One drawn line: its width in points and colour (black when unset).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: f32,
    pub color: Option<Color>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Row {
    /// One cell per grid column, merged ones included.
    pub cells: Vec<Cell>,
    /// Minimum height in points.
    pub height: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cell {
    pub blocks: Vec<Block>,
    /// Columns covered, at least one, when this cell is not `Merge::Left`.
    pub column_span: u32,
    pub row_span: u32,
    pub background: Option<Color>,
    pub merge: Merge,
    /// The cell's own edges, over the table's grid lines.
    pub borders: CellBorders,
    /// Where the cell's content sits between its top and bottom edges, when
    /// the source says.
    pub vertical_alignment: Option<VerticalAlignment>,
    /// The cell's own margins (top, bottom, left, right) in points, over the
    /// table's.
    pub margins: [Option<f32>; 4],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VerticalAlignment {
    Top,
    Center,
    Bottom,
}

/// A cell's edges as the source states them: `None` leaves the table's line,
/// `Some(None)` removes it, `Some(Some(line))` draws that line.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CellBorders {
    pub top: Option<Option<Border>>,
    pub bottom: Option<Option<Border>>,
    pub left: Option<Option<Border>>,
    pub right: Option<Option<Border>>,
}

/// A cell's part in a merged region: the grid keeps every cell, and the
/// covered ones say which way their origin lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Merge {
    /// A cell of its own, or the top-left of a merged region.
    #[default]
    Origin,
    /// Covered by a cell to the left in the same row.
    Left,
    /// Covered by a cell above; the first column of a region's lower rows.
    Above,
}

impl Document {
    // ----- the arena and the interned tables -----

    /// Appends text to the arena and returns its span.
    pub fn push_text(&mut self, text: &str) -> Span {
        let start = self.text.len() as u32;
        self.text.push_str(text);
        Span {
            start,
            end: self.text.len() as u32,
        }
    }

    /// Appends an equation's MathML to the arena, as a run's content.
    pub fn push_math(&mut self, mathml: &str) -> Inline {
        self.has_equations = true;
        Inline::Math(self.push_text(mathml))
    }

    pub fn text(&self, span: Span) -> &str {
        self.text
            .get(span.start as usize..span.end as usize)
            .unwrap_or("")
    }

    /// Interns a font name or language tag.
    pub fn intern_string(&mut self, text: &str) -> Id {
        intern(&mut self.strings, &mut self.string_ids, text)
    }

    pub fn string(&self, id: Id) -> &str {
        self.strings.get(id as usize).map_or("", String::as_str)
    }

    /// Keeps a set of tab stops, returning its index (an equal set is shared).
    pub fn intern_tabs(&mut self, tabs: Vec<TabStop>) -> u32 {
        if let Some(index) = self.tab_sets.iter().position(|set| *set == tabs) {
            return index as u32;
        }
        self.tab_sets.push(tabs);
        (self.tab_sets.len() - 1) as u32
    }

    /// A paragraph's tab stops by their index.
    pub fn tab_set(&self, index: Option<u32>) -> &[TabStop] {
        index
            .and_then(|index| self.tab_sets.get(index as usize))
            .map_or(&[], Vec::as_slice)
    }

    pub fn intern_link(&mut self, target: &str) -> Id {
        intern(&mut self.links, &mut self.link_ids, target)
    }

    pub fn link(&self, run: &Run) -> Option<&str> {
        run.link
            .and_then(|id| self.links.get(id as usize))
            .map(String::as_str)
    }

    pub fn push_revision(&mut self, revision: Revision) -> Id {
        self.revisions.push(revision);
        (self.revisions.len() - 1) as Id
    }

    pub fn revision(&self, run: &Run) -> Option<&Revision> {
        run.revision.and_then(|id| self.revisions.get(id as usize))
    }

    /// The run is deleted text under tracked changes.
    pub fn is_deleted(&self, run: &Run) -> bool {
        self.revision(run)
            .is_some_and(|revision| revision.kind == RevisionKind::Deletion)
    }

    pub fn push_image(&mut self, image: InlineImage) -> Id {
        self.images.push(image);
        (self.images.len() - 1) as Id
    }

    pub fn image(&self, id: Id) -> Option<&InlineImage> {
        self.images.get(id as usize)
    }

    /// Interns direct run formatting; empty formatting is `None`.
    pub fn intern_run_properties(&mut self, properties: RunProperties) -> Option<Id> {
        if properties.is_empty() {
            return None;
        }
        self.run_properties.push(properties);
        Some((self.run_properties.len() - 1) as Id)
    }

    pub fn intern_paragraph_properties(&mut self, properties: ParagraphProperties) -> Option<Id> {
        if properties.is_empty() {
            return None;
        }
        self.paragraph_properties.push(properties);
        Some((self.paragraph_properties.len() - 1) as Id)
    }

    /// A run's own direct formatting.
    pub fn run_properties(&self, run: &Run) -> RunProperties {
        self.run_properties_at(run.properties)
    }

    /// A paragraph's direct paragraph formatting.
    pub fn paragraph_properties(&self, paragraph: &Paragraph) -> ParagraphProperties {
        paragraph
            .properties
            .and_then(|id| self.paragraph_properties.get(id as usize))
            .copied()
            .unwrap_or_default()
    }

    /// A paragraph's direct character formatting, under its runs' own.
    pub fn paragraph_run_properties(&self, paragraph: &Paragraph) -> RunProperties {
        self.run_properties_at(paragraph.run_properties)
    }

    /// A paragraph mark's own formatting (`Paragraph::mark`).
    pub fn paragraph_mark_properties(&self, paragraph: &Paragraph) -> RunProperties {
        self.run_properties_at(paragraph.mark)
    }

    fn run_properties_at(&self, id: Option<Id>) -> RunProperties {
        id.and_then(|id| self.run_properties.get(id as usize))
            .copied()
            .unwrap_or_default()
    }

    // ----- styles -----

    /// A paragraph style's run properties with its ancestors applied,
    /// nearest last.
    pub fn paragraph_style_run(&self, style: StyleId) -> RunProperties {
        let mut chain = Vec::new();
        let mut current = Some(style);
        while let Some(id) = current {
            let style = &self.styles.paragraph[id];
            chain.push(id);
            current = style.parent;
            if chain.len() > 64 {
                break;
            }
        }
        let mut run = RunProperties::default();
        for id in chain.into_iter().rev() {
            run.overlay(&self.styles.paragraph[id].run);
        }
        run
    }

    /// A paragraph style's paragraph properties with its ancestors applied.
    pub fn paragraph_style_properties(&self, style: StyleId) -> ParagraphProperties {
        let mut chain = Vec::new();
        let mut current = Some(style);
        while let Some(id) = current {
            chain.push(id);
            current = self.styles.paragraph[id].parent;
            if chain.len() > 64 {
                break;
            }
        }
        let mut properties = ParagraphProperties::default();
        for id in chain.into_iter().rev() {
            properties.overlay(&self.styles.paragraph[id].paragraph);
        }
        properties
    }

    /// A character style's run properties with its ancestors applied.
    pub fn character_style_run(&self, style: StyleId) -> RunProperties {
        let mut chain = Vec::new();
        let mut current = Some(style);
        while let Some(id) = current {
            chain.push(id);
            current = self.styles.character[id].parent;
            if chain.len() > 64 {
                break;
            }
        }
        let mut run = RunProperties::default();
        for id in chain.into_iter().rev() {
            run.overlay(&self.styles.character[id].run);
        }
        run
    }

    /// A paragraph's effective paragraph formatting: its style's, then its
    /// own.
    pub fn effective_paragraph(&self, paragraph: &Paragraph) -> ParagraphProperties {
        let mut properties = match paragraph.style.or(self.styles.default_paragraph) {
            Some(style) => self.paragraph_style_properties(style),
            None => ParagraphProperties::default(),
        };
        properties.overlay(&self.paragraph_properties(paragraph));
        properties
    }

    /// What a run looks like: paragraph style, then the paragraph's own
    /// character formatting, then character style, then the run's own.
    #[inline(never)]
    pub fn effective_run(&self, paragraph: &Paragraph, run: &Run) -> RunProperties {
        let mut properties = match paragraph.style.or(self.styles.default_paragraph) {
            Some(style) => self.paragraph_style_run(style),
            None => RunProperties::default(),
        };
        properties.overlay(&self.paragraph_run_properties(paragraph));
        if let Some(style) = run.style {
            properties.overlay(&self.character_style_run(style));
        }
        properties.overlay(&self.run_properties(run));
        properties
    }

    // ----- text -----

    /// A paragraph's text with tracked changes accepted: deleted runs left
    /// out.
    #[inline(never)]
    pub fn paragraph_text(&self, paragraph: &Paragraph) -> String {
        let mut text = String::new();
        for run in &paragraph.runs {
            if self.is_deleted(run) {
                continue;
            }
            match run.content {
                Inline::Text(span) => text.push_str(self.text(span)),
                Inline::LineBreak => text.push('\n'),
                Inline::Tab => text.push('\t'),
                Inline::Math(span) => text.push_str(&mathml_text(self.text(span))),
                Inline::PageBreak
                | Inline::ColumnBreak
                | Inline::Footnote(_)
                | Inline::Image(_)
                | Inline::PageNumber
                | Inline::PageCount
                | Inline::Anchor(_)
                | Inline::CommentStart(_)
                | Inline::CommentEnd(_) => {}
            }
        }
        text
    }

    /// Every paragraph's text, one string per paragraph, for tests and
    /// simple projections. Tables are included in order.
    pub fn paragraph_texts(&self) -> Vec<String> {
        let mut texts = Vec::new();
        for section in &self.sections {
            self.collect_texts(&section.blocks, &mut texts);
        }
        texts
    }

    fn collect_texts(&self, blocks: &[Block], texts: &mut Vec<String>) {
        for block in blocks {
            match block {
                Block::Paragraph(paragraph) => texts.push(self.paragraph_text(paragraph)),
                Block::Table(table) => {
                    for row in &table.rows {
                        for cell in &row.cells {
                            self.collect_texts(&cell.blocks, texts);
                        }
                    }
                }
            }
        }
    }
}

/// The plain text of a MathML equation: its element text in order,
/// which reads as the equation on one line (`E=mc2`).
pub fn mathml_text(mathml: &str) -> String {
    let mut text = String::new();
    for event in crate::io::xml::XmlReader::new(mathml) {
        if let crate::io::xml::XmlEvent::Text(piece) = event {
            // Indentation between elements is not part of the formula.
            if piece.trim().is_empty() {
                continue;
            }
            text.push_str(&piece);
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Adds `text` to `table` once and returns its index.
#[inline(never)]
fn intern(table: &mut Vec<String>, ids: &mut HashMap<String, usize>, text: &str) -> Id {
    if let Some(id) = ids.get(text) {
        return *id as Id;
    }
    let id = table.len();
    table.push(text.to_string());
    ids.insert(text.to_string(), id);
    id as Id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_labelled_as_word_counts() {
        let label = |kind, pattern: &str, number| {
            NumberFormat {
                kind,
                pattern: pattern.to_string(),
                tiered: false,
            }
            .label(number)
        };
        assert_eq!(label(NumberKind::Decimal, "%1.", 12), "12.");
        assert_eq!(label(NumberKind::LowerLetter, "(%1)", 3), "(c)");
        assert_eq!(label(NumberKind::UpperLetter, "%1)", 28), "BB)");
        assert_eq!(label(NumberKind::LowerRoman, "%1.", 14), "xiv.");
        assert_eq!(label(NumberKind::UpperRoman, "%1", 1994), "MCMXCIV");
    }
}
