//! Reads a Pages package into the document model: body text with its
//! paragraph and character styles resolved through the stylesheet, lists,
//! links, footnotes, breaks, tables, images, page-number fields, and the
//! sections with their page setup, columns, headers, and footers.

use crate::map::HashMap;
use std::borrow::Cow;

use super::format::{self as cell_format, CustomFormat, Format};
use super::package::{Entry, Package, Stream};
use crate::document::left_out::{Item, LeftOut};
use crate::document::{
    Alignment, Anchor, AnchorBase, Baseline, Block, Caps, Cell, CharacterStyle, Color, Document,
    Inline, InlineImage, LineSpacing, ListItem, ListLabel, ListLevel, ListStyle, Media, MediaId,
    Merge, Note, NumberFormat, NumberKind, PageSetup, PageVariants, Paragraph, ParagraphProperties,
    ParagraphStyle, Placement, Row, Run, RunProperties, Section, SectionStart, StyleId, Table,
};
use crate::document::{FloatingContent, FloatingObject, Id, Revision, RevisionKind};
use crate::io::protobuf::reader::{FieldReader, Value, read_varint};
use crate::io::protobuf::schema::Kind;
use crate::io::protobuf::tree::{Node, Tree, reference_identifier};
use crate::io::scan;

/// The most cells a document table builds (each is a full cell) and a
/// sheet emits: the declared row and column counts are each capped, but
/// their product would be billions.
const TABLE_CELLS: usize = 1 << 20;
const SHEET_CELLS: usize = 1 << 27;

/// The widest digit run and longest custom format a number format keeps.
const FORMAT_WIDTH: u32 = 64;
const FORMAT_LENGTH: usize = 1024;

/// Pages marks a line break, a page break, and an attachment with these.
const LINE_SEPARATOR: char = '\u{2028}';
const PAGE_BREAK: char = '\u{5}';
const ATTACHMENT: char = '\u{FFFC}';
const FOOTNOTE_MARK: char = '\u{E}';
/// A section break and a layout (column) break each lead the first
/// paragraph of the new section, as a paragraph of their own without a
/// newline.
const SECTION_BREAK: char = '\u{4}';
const LAYOUT_BREAK: char = '\u{C}';

/// Where an object lives.
#[derive(Clone, Copy)]
struct Location {
    stream: usize,
    object: usize,
}

/// A view of the package with objects indexed by identifier.
struct Graph<'p> {
    streams: Vec<&'p Stream>,
    index: HashMap<u64, Location>,
    /// The graph this one lies over: what it does not hold itself is
    /// looked for there (a table's objects over the document's).
    under: Option<&'p Graph<'p>>,
}

/// A message of an object: its tree and the first entry of its chain.
#[derive(Clone, Copy)]
struct Message<'p> {
    tree: &'p Tree,
    first: u32,
}

impl<'p> Graph<'p> {
    fn new(package: &'p Package) -> Graph<'p> {
        let mut streams = Vec::new();
        let mut index = HashMap::new();
        for entry in &package.entries {
            if let Entry::Stream(stream) = entry {
                let stream_index = streams.len();
                streams.push(stream);
                for (object_index, object) in stream.objects.iter().enumerate() {
                    index.insert(
                        object.identifier,
                        Location {
                            stream: stream_index,
                            object: object_index,
                        },
                    );
                }
            }
        }
        Graph {
            streams,
            index,
            under: None,
        }
    }

    fn object(&self, identifier: u64) -> Option<Message<'p>> {
        let Some(location) = self.index.get(&identifier) else {
            return self.under?.object(identifier);
        };
        let stream = self.streams[location.stream];
        let object = &stream.objects[location.object];
        let message = object.messages.first()?;
        Some(Message {
            tree: &stream.tree,
            first: message.first,
        })
    }

    fn object_type(&self, identifier: u64) -> Option<u32> {
        let Some(location) = self.index.get(&identifier) else {
            return self.under?.object_type(identifier);
        };
        let object = &self.streams[location.stream].objects[location.object];
        Some(object.messages.first()?.message_type)
    }

    fn objects_of_type(&self, message_type: u32) -> Vec<(u64, Message<'p>)> {
        let mut found = match self.under {
            Some(under) => under.objects_of_type(message_type),
            None => Vec::new(),
        };
        for stream in &self.streams {
            for object in &stream.objects {
                if let Some(message) = object.messages.first()
                    && message.message_type == message_type
                {
                    found.push((
                        object.identifier,
                        Message {
                            tree: &stream.tree,
                            first: message.first,
                        },
                    ));
                }
            }
        }
        found
    }
}

/// Field access over a chain, by schema name.
#[derive(Clone, Copy)]
struct View<'p> {
    tree: &'p Tree,
    first: u32,
}

impl<'p> View<'p> {
    fn of(message: Message<'p>) -> View<'p> {
        View {
            tree: message.tree,
            first: message.first,
        }
    }

    fn entries<'a>(&'a self, name: &'a str) -> impl Iterator<Item = Node> + 'a {
        self.tree
            .chain(self.first)
            .filter(move |(_, entry)| self.tree.field_is(entry, name))
            .map(|(_, entry)| entry.value)
    }

    /// The encoded bytes of field `number` where the schema does not
    /// describe the message (the Numbers archives).
    fn raw_bytes(&self, number: u32) -> impl Iterator<Item = &'p [u8]> + '_ {
        let tree = self.tree;
        tree.chain(self.first)
            .filter(move |(_, entry)| entry.number == number)
            .filter_map(move |(_, entry)| match entry.value {
                Node::RawBytes(span) => Some(tree.bytes(span)),
                _ => None,
            })
    }

    /// One copy of the chain walk for every single-valued accessor.
    #[inline(never)]
    fn node(&self, name: &str) -> Option<Node> {
        self.entries(name).next()
    }

    fn message(&self, name: &str) -> Option<View<'p>> {
        match self.node(name)? {
            Node::Message(first) => Some(View {
                tree: self.tree,
                first,
            }),
            _ => None,
        }
    }

    fn messages(&self, name: &str) -> Vec<View<'p>> {
        self.entries(name)
            .filter_map(|node| match node {
                Node::Message(first) => Some(View {
                    tree: self.tree,
                    first,
                }),
                _ => None,
            })
            .collect()
    }

    fn reference(&self, name: &str) -> Option<u64> {
        match self.node(name)? {
            Node::Reference(identifier) => Some(identifier),
            _ => None,
        }
    }

    fn references(&self, name: &str) -> Vec<u64> {
        self.entries(name)
            .filter_map(|node| match node {
                Node::Reference(identifier) => Some(identifier),
                _ => None,
            })
            .collect()
    }

    fn bytes(&self, name: &str) -> Option<&'p [u8]> {
        match self.node(name)? {
            Node::Bytes(span) => Some(self.tree.bytes(span)),
            _ => None,
        }
    }

    /// A nested message the package kept encoded (`Tree::deferred`).
    fn deferred_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'p [u8]> + 'a {
        self.entries(name).filter_map(|node| match node {
            Node::Deferred(span) => Some(self.tree.bytes(span)),
            _ => None,
        })
    }

    fn deferred(&self, name: &str) -> Option<&'p [u8]> {
        match self.node(name)? {
            Node::Deferred(span) => Some(self.tree.bytes(span)),
            _ => None,
        }
    }

    fn string(&self, name: &str) -> Option<&'p str> {
        match self.node(name)? {
            Node::Str(span) => Some(self.tree.str(span)),
            _ => None,
        }
    }

    fn strings(&self, name: &str) -> Vec<&'p str> {
        self.entries(name)
            .filter_map(|node| match node {
                Node::Str(span) => Some(self.tree.str(span)),
                _ => None,
            })
            .collect()
    }

    /// A number field at full precision (a double, or a float widened).
    fn double(&self, name: &str) -> Option<f64> {
        match self.node(name)? {
            Node::Double(value) => Some(value),
            Node::Float(value) => Some(f64::from(value)),
            _ => None,
        }
    }

    fn float(&self, name: &str) -> Option<f32> {
        match self.node(name)? {
            Node::Float(value) => Some(value),
            Node::Double(value) => Some(value as f32),
            _ => None,
        }
    }

    fn floats(&self, name: &str) -> Vec<f32> {
        self.entries(name)
            .filter_map(|node| match node {
                Node::Float(value) => Some(value),
                _ => None,
            })
            .collect()
    }

    fn integer(&self, name: &str) -> Option<i64> {
        match self.node(name)? {
            Node::Int(value) => Some(value),
            Node::Uint(value) => Some(value as i64),
            _ => None,
        }
    }

    fn integers(&self, name: &str) -> Vec<i64> {
        self.entries(name)
            .filter_map(|node| match node {
                Node::Int(value) => Some(value),
                Node::Uint(value) => Some(value as i64),
                _ => None,
            })
            .collect()
    }

    fn boolean(&self, name: &str) -> Option<bool> {
        match self.node(name)? {
            Node::Bool(value) => Some(value),
            _ => None,
        }
    }
}

/// A run of an attribute table: from `start` to the next entry.
struct Span {
    /// UTF-16 unit offset the entry starts at.
    start: u32,
    /// The entry's object; Pages never uses identifier zero.
    object: Option<std::num::NonZeroU64>,
}

impl Span {
    fn object(&self) -> Option<u64> {
        self.object.map(std::num::NonZeroU64::get)
    }
}

#[inline(never)]
fn attribute_table(view: &View<'_>, name: &str) -> Vec<Span> {
    if let Some(bytes) = view.deferred(name) {
        return parse_attribute_table(bytes);
    }
    let table = match view.message(name) {
        Some(table) => table,
        None => return Vec::new(),
    };
    table
        .messages("entries")
        .iter()
        .map(|entry| Span {
            start: entry.integer("character_index").unwrap_or(0) as u32,
            object: entry
                .reference("object")
                .and_then(std::num::NonZeroU64::new),
        })
        .collect()
}

/// `TSWP.ObjectAttributeTable` from its encoded bytes: entries (field 1)
/// of `character_index` (1) and `object` (2, a reference whose field 1
/// is the identifier). Twelve bytes an entry instead of three tree
/// entries.
#[inline(never)]
fn parse_attribute_table(bytes: &[u8]) -> Vec<Span> {
    let mut spans = Vec::with_capacity(bytes.len() / 8);
    let canonical = attribute_entries(bytes, &mut |index, object| {
        spans.push(Span {
            start: index.unwrap_or(0) as usize as u32,
            object: object.and_then(std::num::NonZeroU64::new),
        });
    });
    if canonical {
        return spans;
    }
    // Any other encoding is read by the general field reader, from the
    // start of the table.
    spans.clear();
    for field in FieldReader::new(bytes).flatten() {
        let Value::Bytes(entry) = field.value else {
            continue;
        };
        if field.number != 1 {
            continue;
        }
        let mut start = 0usize;
        let mut object = None;
        for inner in FieldReader::new(entry).flatten() {
            match (inner.number, inner.value) {
                (1, Value::Varint(index)) => start = index as usize,
                (2, Value::Bytes(reference)) => {
                    object = FieldReader::new(reference).flatten().find_map(|field| {
                        match (field.number, field.value) {
                            (1, Value::Varint(identifier)) => Some(identifier),
                            _ => None,
                        }
                    });
                }
                _ => {}
            }
        }
        spans.push(Span {
            start: start as u32,
            object: object.and_then(std::num::NonZeroU64::new),
        });
    }
    spans
}

/// A cursor over an attribute table's bytes in the encoding every writer
/// produces: the fields of an entry in schema order, each once, read in a
/// straight line. A `None` from it is any other encoding.
struct CanonicalEntries<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl CanonicalEntries<'_> {
    #[inline]
    fn varint(&mut self) -> Option<u64> {
        let first = *self.bytes.get(self.position)?;
        if first < 0x80 {
            self.position += 1;
            return Some(u64::from(first));
        }
        let (value, length) = read_varint(self.bytes, self.position).ok()?;
        self.position += length;
        Some(value)
    }

    /// Enters the length-delimited field that must come next with `tag`,
    /// inside `limit`: where it ends.
    #[inline]
    fn enter(&mut self, tag: u8, limit: usize) -> Option<usize> {
        if *self.bytes.get(self.position)? != tag {
            return None;
        }
        self.position += 1;
        let length = usize::try_from(self.varint()?).ok()?;
        let end = self.position.checked_add(length)?;
        (end <= limit).then_some(end)
    }

    /// The varint field with `tag` when it comes next before `end`.
    #[inline]
    fn optional(&mut self, tag: u8, end: usize) -> Option<Option<u64>> {
        if self.position >= end || self.bytes.get(self.position) != Some(&tag) {
            return Some(None);
        }
        self.position += 1;
        self.varint().map(Some)
    }
}

/// The entries of a `TSWP.ObjectAttributeTable` in canonical bytes, each
/// handed to `each` as its `character_index` and its `object`'s
/// identifier, where present: `0A length`, then `08 index` and
/// `12 length 08 identifier`, either of which may be absent. `false` at
/// the first byte that is anything else, with the entries before it
/// already handed over.
pub(super) fn attribute_entries(
    bytes: &[u8],
    each: &mut dyn FnMut(Option<u64>, Option<u64>),
) -> bool {
    let mut walk = || {
        let mut entries = CanonicalEntries { bytes, position: 0 };
        while entries.position < bytes.len() {
            let end = entries.enter(0x0A, bytes.len())?;
            let index = entries.optional(0x08, end)?;
            let mut object = None;
            if entries.position < end {
                let reference_end = entries.enter(0x12, end)?;
                object = Some(entries.optional(0x08, reference_end)??);
                if entries.position != reference_end {
                    return None;
                }
            }
            if entries.position != end {
                return None;
            }
            each(index, object);
        }
        Some(())
    };
    walk().is_some()
}

/// `TSWP.ParaDataAttributeTable` from its encoded bytes: entries of
/// `character_index` (1), `first` (2), `second` (3).
#[inline(never)]
fn parse_paragraph_data(bytes: &[u8]) -> Vec<(usize, u32, u32)> {
    let mut entries = Vec::with_capacity(bytes.len() / 6);
    for field in FieldReader::new(bytes).flatten() {
        let Value::Bytes(entry) = field.value else {
            continue;
        };
        if field.number != 1 {
            continue;
        }
        let (mut start, mut first, mut second) = (0usize, 0u32, 0u32);
        for inner in FieldReader::new(entry).flatten() {
            match (inner.number, inner.value) {
                (1, Value::Varint(value)) => start = value as usize,
                (2, Value::Varint(value)) => first = value as u32,
                (3, Value::Varint(value)) => second = value as u32,
                _ => {}
            }
        }
        entries.push((start, first, second));
    }
    entries
}

/// The paragraph data table: `(start, (level, starts_list))` per entry.
fn paragraph_data(view: &View<'_>) -> Vec<(usize, (u8, bool))> {
    if let Some(bytes) = view.deferred("table_para_data") {
        return parse_paragraph_data(bytes)
            .into_iter()
            .map(|(start, first, second)| (start, (first as u8, second != 0)))
            .collect();
    }
    let table = match view.message("table_para_data") {
        Some(table) => table,
        None => return Vec::new(),
    };
    table
        .messages("entries")
        .iter()
        .map(|entry| {
            (
                entry.integer("character_index").unwrap_or(0) as usize,
                (
                    entry.integer("first").unwrap_or(0) as u8,
                    entry.integer("second").unwrap_or(0) != 0,
                ),
            )
        })
        .collect()
}

/// The paragraph starts table: `(start, first number)` per entry, the
/// number a list starts at for the paragraph that starts it.
fn paragraph_starts(view: &View<'_>) -> Vec<(usize, u32)> {
    if let Some(bytes) = view.deferred("table_para_starts") {
        return parse_paragraph_data(bytes)
            .into_iter()
            .map(|(start, first, _)| (start, first))
            .collect();
    }
    let table = match view.message("table_para_starts") {
        Some(table) => table,
        None => return Vec::new(),
    };
    table
        .messages("entries")
        .iter()
        .map(|entry| {
            (
                entry.integer("character_index").unwrap_or(0) as usize,
                entry
                    .integer("first")
                    .unwrap_or(0)
                    .clamp(0, i64::from(u32::MAX)) as u32,
            )
        })
        .collect()
}

/// A position in one attribute table. Runs are produced in text order,
/// so the entry covering the next position is at or just after the one
/// covering the last: the cursor steps forward and never searches.
#[derive(Clone, Copy, Default)]
struct Cursor {
    /// Number of entries whose start is at or before the last position.
    index: usize,
}

impl Cursor {
    #[inline(never)]
    fn at(&mut self, spans: &[Span], position: usize) -> Option<u64> {
        while self.index < spans.len() && spans[self.index].start as usize <= position {
            self.index += 1;
        }
        spans.get(self.index.wrapping_sub(1)).and_then(Span::object)
    }

    #[inline(never)]
    fn at_data<T: Copy>(&mut self, entries: &[(usize, T)], position: usize) -> Option<T> {
        while self.index < entries.len() && entries[self.index].0 <= position {
            self.index += 1;
        }
        entries
            .get(self.index.wrapping_sub(1))
            .map(|(_, value)| *value)
    }
}

/// The cursors of the storage being read, one per table.
#[derive(Clone, Copy, Default)]
struct Cursors {
    paragraph_style: Cursor,
    character_style: Cursor,
    list_style: Cursor,
    smart_field: Cursor,
    insertion: Cursor,
    deletion: Cursor,
    data: Cursor,
    starts: Cursor,
    /// Boundary collection per paragraph, over the six run-splitting tables.
    boundaries: [Cursor; 6],
}

/// The object of the last entry of a table that starts at `start`.
/// `cursor` is where the last call stopped: when the table is `ordered`
/// and the calls come with `start` never decreasing, each entry is passed
/// once; an unordered table is searched as `within` does.
fn starting_at(spans: &[Span], cursor: &mut usize, start: usize, ordered: bool) -> Option<u64> {
    if !ordered {
        return within(spans, start, start + 1)
            .last()
            .and_then(Span::object);
    }
    while *cursor < spans.len() && (spans[*cursor].start as usize) < start {
        *cursor += 1;
    }
    let mut last = None;
    let mut probe = *cursor;
    while probe < spans.len() && spans[probe].start as usize == start {
        last = Some(&spans[probe]);
        probe += 1;
    }
    last.and_then(Span::object)
}

/// A few recent lookups of a map from object identifiers to indices:
/// each identifier has one slot, by its low bits and some higher ones, and
/// a slot holds the last identifier that used it. A miss costs a compare
/// and the map's own lookup; identifier zero, which Pages never uses,
/// marks an empty slot.
#[derive(Clone, Copy, Default)]
struct Recent {
    slots: [(u64, u32); 16],
}

impl Recent {
    fn slot(object: u64) -> usize {
        ((object ^ (object >> 4)) & 15) as usize
    }

    fn get(&self, object: u64) -> Option<usize> {
        let (held, index) = self.slots[Recent::slot(object)];
        (held == object && object != 0).then_some(index as usize)
    }

    fn set(&mut self, object: u64, index: usize) {
        if let Ok(index) = u32::try_from(index) {
            self.slots[Recent::slot(object)] = (object, index);
        }
    }
}

const RECENT_LIST: usize = 0;
const RECENT_PARAGRAPH: usize = 1;
const RECENT_CHARACTER: usize = 2;

/// The entries of a table that start inside `[from, to)`.
fn within(spans: &[Span], from: usize, to: usize) -> &[Span] {
    let first = spans.partition_point(|span| (span.start as usize) < from);
    let end = spans.partition_point(|span| (span.start as usize) < to);
    &spans[first..end.max(first)]
}

mod direct;
#[cfg(test)]
pub(crate) use direct::is_simple as reads_back_as_itself;
pub use direct::{Cells, Models, Outline, Tables, outline};

pub struct Reader<'p> {
    /// The document lays one full-width header and footer, not three zones.
    single_header_footer: bool,
    package: &'p Package<'p>,
    graph: Graph<'p>,
    document: Document,
    /// Pages style object -> model style, per table.
    paragraph_styles: HashMap<u64, StyleId>,
    character_styles: HashMap<u64, StyleId>,
    list_styles: HashMap<u64, Option<StyleId>>,
    /// The last paragraph style object seen, for entries without one.
    last_paragraph_style: Option<u64>,
    /// Style objects resolved before: the named style and the interned
    /// direct formatting of the variation chain.
    /// The maps share one key and value type so the binary carries one
    /// hash map instantiation for them all.
    resolved_paragraph: HashMap<u64, usize>,
    resolved_paragraphs: Vec<ResolvedParagraph>,
    resolved_character: HashMap<u64, usize>,
    resolved_characters: Vec<(Option<StyleId>, Option<Id>)>,
    /// The style objects looked up last, in front of the three maps above
    /// (list, paragraph, character): a document's runs name a handful of
    /// styles over and over, and hashing the identifier was a twentieth
    /// of reading one.
    recent_styles: [Recent; 3],
    /// Change objects -> interned revisions.
    revision_ids: HashMap<u64, usize>,
    /// Run boundaries of the paragraph being split, reused.
    boundary_scratch: Vec<usize>,
    /// Where the storage being read sits in the text arena.
    storage_base: u32,
    /// The storage's comment edges, by UTF-16 offset, in order.
    comment_marks: Vec<(usize, Inline)>,
    /// How many of them are already placed.
    comment_marks_done: usize,
    /// Highlight objects -> the model's comments.
    comment_ids: HashMap<u64, Id>,
    /// Which drawable each run of floating objects came from.
    floating_sources: Vec<(u64, std::ops::Range<usize>)>,
    /// Positions into the storage's tables, advanced as the text is
    /// walked, so each lookup is a step rather than a search.
    cursors: Cursors,
    /// Tables met inside the paragraph being read; they go before it.
    pending_blocks: Vec<Block>,
    /// Table of contents entries met inside the paragraph; they follow it.
    following_blocks: Vec<Block>,
    /// Data identifier -> media, for images used more than once.
    media: HashMap<u64, MediaId>,
    /// Data identifier -> file name under `Data/`, from the package
    /// metadata, built on first use.
    data_files: Option<HashMap<u64, String>>,
    /// Merge owner UUID -> merged regions, from the calculation engine,
    /// built on first use.
    merges: Option<Merges>,
    /// Cell style object -> the fill it states and where it sets text,
    /// each read through the style's parents once.
    cell_styles: HashMap<u64, CellLook>,
    /// When set, a table with cells is not read: its model is listed
    /// here and a table of one cell, the model's place in the list,
    /// stands for it (`direct`).
    stand_ins: Option<Vec<u64>>,
    /// A picture's file was asked for.
    asked_data_files: bool,
}

/// What a cell takes from its own style: the stated fill (`Some(None)` an
/// empty one) and the vertical alignment.
type CellLook = (
    Option<Option<Color>>,
    Option<crate::document::VerticalAlignment>,
);

/// A paragraph style object resolved: the named style, the interned
/// paragraph properties, and the interned run properties of its chain.
type ResolvedParagraph = (Option<StyleId>, Option<Id>, Option<Id>);

/// A merged cell region: origin and size.
#[derive(Clone, Copy)]
struct Region {
    row: usize,
    column: usize,
    rows: usize,
    columns: usize,
}

/// Reads the document the package holds.
#[inline(never)]
pub fn read_document(package: &Package) -> Document {
    let mut reader = Reader::new(package);
    reader.read();
    // Taken, not moved out: the reader is then dropped as one.
    std::mem::take(&mut reader.document)
}

impl<'p> Reader<'p> {
    #[inline(never)]
    fn new(package: &'p Package) -> Reader<'p> {
        Reader {
            package,
            graph: Graph::new(package),
            document: Document::default(),
            paragraph_styles: HashMap::new(),
            character_styles: HashMap::new(),
            list_styles: HashMap::new(),
            last_paragraph_style: None,
            resolved_paragraph: HashMap::new(),
            resolved_paragraphs: Vec::new(),
            resolved_character: HashMap::new(),
            resolved_characters: Vec::new(),
            recent_styles: [Recent::default(); 3],
            revision_ids: HashMap::new(),
            boundary_scratch: Vec::new(),
            storage_base: 0,
            comment_marks: Vec::new(),
            comment_marks_done: 0,
            comment_ids: HashMap::new(),
            floating_sources: Vec::new(),
            cursors: Cursors::default(),
            pending_blocks: Vec::new(),
            following_blocks: Vec::new(),
            media: HashMap::new(),
            data_files: None,
            merges: None,
            cell_styles: HashMap::new(),
            single_header_footer: false,
            stand_ins: None,
            asked_data_files: false,
        }
    }
}

/// Type ids of the messages the reader looks for.
const DOCUMENT_ARCHIVE: u32 = 10000;
const STORAGE_ARCHIVE: u32 = 2001;
const CALCULATION_ENGINE: u32 = 4000;
/// `TSCE.ASTNodeArrayArchive` node type of a range (`A1:B2`).
const COLON_TRACT_NODE: i64 = 67;
const PACKAGE_METADATA: u32 = 11006;

/// Cell storage: the flag bits of the fields a cell record carries, in
/// the order they appear after the 12-byte header.
const CELL_FIELDS: [(u32, usize); 21] = [
    (0x1, 16),     // decimal128
    (0x2, 8),      // double
    (0x4, 8),      // seconds since 2001
    (0x8, 4),      // string id
    (0x10, 4),     // rich text id
    (0x20, 4),     // cell style id
    (0x40, 4),     // text style id
    (0x80, 4),     // conditional style id
    (0x100, 4),    // conditional rule style id
    (0x200, 4),    // formula id
    (0x400, 4),    // control id
    (0x800, 4),    // formula error id
    (0x1000, 4),   // suggestion id
    (0x2000, 4),   // number format id
    (0x4000, 4),   // currency format id
    (0x8000, 4),   // date format id
    (0x10000, 4),  // duration format id
    (0x20000, 4),  // text format id
    (0x40000, 4),  // boolean format id
    (0x80000, 4),  // comment id
    (0x100000, 4), // import warning id
];

/// What a cell record says.
#[derive(Default)]
struct CellRecord {
    kind: u8,
    /// A number stored as decimal128, written out exactly.
    decimal: Option<String>,
    double: Option<f64>,
    seconds: Option<f64>,
    string: Option<u32>,
    rich_text: Option<u32>,
    cell_style: Option<u32>,
    text_style: Option<u32>,
    formula: bool,
    comment: bool,
    /// A formula's result whose date format is Numbers' automatic one (the
    /// record's explicit-format mask, byte 6, leaves out dates: 0x08).
    automatic_date: bool,
    /// The format kind the cell shows (`0x1000`): 1 a number, 2 a
    /// currency, 3 a date, 5 text.
    shown_kind: Option<u32>,
    /// Keys into the table's format table, by kind.
    number_format: Option<u32>,
    currency_format: Option<u32>,
    date_format: Option<u32>,
    duration_format: Option<u32>,
    text_format: Option<u32>,
    bool_format: Option<u32>,
}

/// The text of a cell that holds a value: a string, a number, a boolean,
/// a date, or a duration. Rich text is read from its own storage.
fn record_text<'a>(record: &'a CellRecord, lists: &TableLists<'a>) -> Option<Cow<'a, str>> {
    let made = match record.kind {
        3 => {
            let text = record.string.and_then(|id| lists.strings.get(id))?;
            return Some(Cow::Borrowed(text));
        }
        2 | 10 => match &record.decimal {
            Some(decimal) => return Some(Cow::Borrowed(decimal)),
            None => record.double.map(format_number),
        },
        6 => record.double.map(|value| {
            if value != 0.0 {
                "TRUE".to_string()
            } else {
                "FALSE".to_string()
            }
        }),
        5 => record.seconds.map(format_date),
        7 => record.double.map(format_duration),
        _ => None,
    };
    made.map(Cow::Owned)
}

impl CellRecord {
    /// Counts the cell's formula and comment, of which its value says
    /// nothing.
    fn leave_out(&self, left_out: &mut LeftOut) {
        if self.formula {
            left_out.add(Item::Formula);
        }
        if self.comment {
            left_out.add(Item::Comment);
        }
    }
}

/// Decodes one cell record (storage version 5).
fn cell_record(bytes: &[u8]) -> Option<CellRecord> {
    if bytes.len() < 12 || bytes[0] != 5 {
        return None;
    }
    let flags = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let mut record = CellRecord {
        kind: bytes[1],
        formula: flags & 0x200 != 0,
        comment: flags & 0x80000 != 0,
        automatic_date: flags & 0x200 != 0 && bytes[6] & 0x08 == 0,
        ..CellRecord::default()
    };
    let mut offset = 12usize;
    for (flag, size) in CELL_FIELDS {
        if flags & flag == 0 {
            continue;
        }
        let field = bytes.get(offset..offset + size)?;
        match flag {
            0x1 => record.decimal = decimal128_text(field),
            0x2 => record.double = Some(f64::from_le_bytes(field.try_into().ok()?)),
            0x4 => record.seconds = Some(f64::from_le_bytes(field.try_into().ok()?)),
            0x8 => record.string = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x10 => record.rich_text = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x20 => record.cell_style = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x40 => record.text_style = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x1000 => record.shown_kind = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x2000 => record.number_format = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x4000 => record.currency_format = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x8000 => record.date_format = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x10000 => record.duration_format = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x20000 => record.text_format = Some(u32::from_le_bytes(field.try_into().ok()?)),
            0x40000 => record.bool_format = Some(u32::from_le_bytes(field.try_into().ok()?)),
            _ => {}
        }
        offset += size;
    }
    Some(record)
}

/// A cell's decimal128 number (as Pages stores it: a binary mantissa and a
/// biased power of ten) as exact decimal text, e.g. `42.5` or `-3`.
pub(crate) fn decimal128_text(bytes: &[u8]) -> Option<String> {
    let bytes: [u8; 16] = bytes.try_into().ok()?;
    let negative = bytes[15] & 0x80 != 0;
    let exponent = ((i32::from(bytes[15] & 0x7F) << 7) | i32::from(bytes[14] >> 1)) - 0x1820;
    let mut mantissa = u128::from(bytes[14] & 1);
    for byte in bytes[..14].iter().rev() {
        mantissa = mantissa * 256 + u128::from(*byte);
    }
    let digits = mantissa.to_string();
    // Far from 1, the number in scientific notation, as a spreadsheet
    // shows it, rather than hundreds of zeros: the leading digit's power
    // of ten decides, at the bounds JavaScript prints plainly within.
    let power = digits.len() as i32 - 1 + exponent;
    if mantissa != 0 && !(-7..21).contains(&power) {
        let significant = digits.trim_end_matches('0');
        let (lead, rest) = significant.split_at(1);
        let sign = if negative { "-" } else { "" };
        let point = if rest.is_empty() { "" } else { "." };
        let exponent_sign = if power < 0 { '-' } else { '+' };
        return Some(format!(
            "{sign}{lead}{point}{rest}E{exponent_sign}{}",
            power.unsigned_abs()
        ));
    }
    let mut text = if exponent >= 0 {
        if mantissa == 0 {
            "0".to_string()
        } else {
            digits + &"0".repeat(exponent as usize)
        }
    } else {
        let shift = (-exponent) as usize;
        let padded = format!("{digits:0>width$}", width = shift + 1);
        let (whole, fraction) = padded.split_at(padded.len() - shift);
        let fraction = fraction.trim_end_matches('0');
        if fraction.is_empty() {
            whole.to_string()
        } else {
            format!("{whole}.{fraction}")
        }
    };
    if negative && text != "0" {
        text.insert(0, '-');
    }
    Some(text)
}

/// A table's strings by key, as slices of the package: nothing is copied
/// until a cell takes its text.
#[derive(Default)]
struct StringTable<'p> {
    /// In key order, one entry a key.
    entries: Vec<(u32, &'p str)>,
}

impl<'p> StringTable<'p> {
    fn new(mut entries: Vec<(u32, &'p str)>) -> StringTable<'p> {
        let ascending = entries.windows(2).all(|pair| pair[0].0 < pair[1].0);
        if !ascending {
            // A key given twice keeps its last string, as a map would.
            // Sorted as words of key and place, the sort every list of
            // numbers shares.
            let mut order: Vec<u64> = entries
                .iter()
                .enumerate()
                .map(|(place, entry)| u64::from(entry.0) << 32 | place as u64 & 0xFFFF_FFFF)
                .collect();
            order.sort_unstable();
            let mut sorted: Vec<(u32, &'p str)> = Vec::with_capacity(order.len());
            for packed in order {
                let entry = entries[(packed & 0xFFFF_FFFF) as usize];
                match sorted.last_mut() {
                    Some(last) if last.0 == entry.0 => *last = entry,
                    _ => sorted.push(entry),
                }
            }
            entries = sorted;
        }
        StringTable { entries }
    }

    fn get(&self, key: u32) -> Option<&'p str> {
        // Pages and Numbers number a list's keys upward without gaps, so
        // the key says where its entry is; any other list is searched.
        let first = self.entries.first()?.0;
        let guess = key.wrapping_sub(first) as usize;
        if let Some((found, text)) = self.entries.get(guess)
            && *found == key
        {
            return Some(text);
        }
        let index = self
            .entries
            .binary_search_by_key(&key, |entry| entry.0)
            .ok()?;
        Some(self.entries[index].1)
    }
}

/// The field numbers of a `TST.TableDataList.ListEntry`'s key and of its
/// field `name`, when the schema gives the key as a plain varint and the
/// field as `kind`: what `list_entry_pair` reads without a tree.
fn list_entry_numbers(name: &str, kind: Kind) -> Option<(u32, u32)> {
    let entry = super::schema::SCHEMA.message("TST.TableDataList.ListEntry")?;
    let (_, key) = entry.slot_named("key")?;
    let (_, value) = entry.slot_named(name)?;
    let plain_key = matches!(key.kind, Kind::Uint | Kind::Int | Kind::Enum);
    if !plain_key || value.kind != kind || key.repeated || value.repeated {
        return None;
    }
    Some((key.number, value.number))
}

/// An encoded list entry's key and the bytes of its field `value`: the
/// first of each with the right wire type, as a lookup by name finds
/// them in a decoded entry. An entry that does not parse has neither.
fn list_entry_pair(bytes: &[u8], key: u32, value: u32) -> Option<(u32, &[u8])> {
    let mut found_key = None;
    let mut found_value = None;
    for field in FieldReader::new(bytes) {
        let field = field.ok()?;
        match field.value {
            Value::Varint(number) if field.number == key && found_key.is_none() => {
                found_key = Some(number as u32);
            }
            Value::Bytes(held) if field.number == value && found_value.is_none() => {
                found_value = Some(held);
            }
            _ => {}
        }
    }
    Some((found_key?, found_value?))
}

/// The lookup tables of one table's data store.
struct TableLists<'p> {
    strings: StringTable<'p>,
    /// Rich text id -> its storage object.
    rich_text: HashMap<u32, u64>,
    /// Style id -> the style object (a cell style or a paragraph style).
    styles: HashMap<u32, u64>,
    /// Format id -> the format (read for workbooks, which show cells as
    /// Numbers does), with the custom format it stands for.
    formats: HashMap<u32, std::rc::Rc<CellFormat>>,
}

impl<'p> Reader<'p> {
    fn read(&mut self) {
        let root = self
            .graph
            .objects_of_type(DOCUMENT_ARCHIVE)
            .into_iter()
            .next()
            .map(|(_, message)| message);
        let page = root
            .map(|root| page_setup(View::of(root)))
            .unwrap_or_default();
        self.single_header_footer = root
            .and_then(|root| View::of(root).boolean("uses_single_header_footer"))
            .unwrap_or(false);
        let body = root
            .and_then(|root| View::of(root).reference("body_storage"))
            .and_then(|identifier| self.graph.object(identifier))
            .or_else(|| {
                // Without a root, the first in-document body storage.
                self.graph
                    .objects_of_type(STORAGE_ARCHIVE)
                    .into_iter()
                    .map(|(_, message)| message)
                    .find(|message| {
                        let view = View::of(*message);
                        view.integer("kind").unwrap_or(0) == 0
                            && view.boolean("in_document").unwrap_or(false)
                    })
            });
        let Some(body) = body else {
            self.document.sections.push(Section {
                page,
                columns: 1,
                ..Section::default()
            });
            return;
        };
        let storage = View::of(body);
        let section_starts = attribute_table(&storage, "table_section");
        let layout_starts = attribute_table(&storage, "table_layout_style");
        let mut starts = Vec::new();
        let blocks = self.storage_paragraphs(storage, Some(&mut starts));
        // The blocks go to their sections in order, a section's at once
        // when it ends: `placed` of them have gone.
        let mut blocks = blocks.into_iter();
        let mut placed = 0usize;
        // Sections start at the entries of the section table (a new
        // page) and at the entries of the layout table (continuous, for
        // a column change). Both tables cover the whole text from 0.
        // Blocks come in text order, so each table is walked once.
        let ordered = section_starts.is_sorted_by_key(|span| span.start)
            && layout_starts.is_sorted_by_key(|span| span.start);
        let mut section_cursor = 0usize;
        let mut layout_cursor = 0usize;
        let mut sections: Vec<Section> = Vec::new();
        let mut current = Section {
            page: page.clone(),
            columns: 1,
            ..Section::default()
        };
        let mut boundary_done = usize::MAX;
        for (index, start) in starts.iter().copied().enumerate() {
            let section_here = starting_at(&section_starts, &mut section_cursor, start, ordered);
            let layout_here = starting_at(&layout_starts, &mut layout_cursor, start, ordered);
            let is_boundary =
                (section_here.is_some() || layout_here.is_some()) && boundary_done != start;
            if is_boundary {
                boundary_done = start;
                let first = sections.is_empty() && index == 0;
                if !first {
                    current.blocks.extend(blocks.by_ref().take(index - placed));
                    placed = index;
                    let mut next = Section {
                        page: page.clone(),
                        columns: current.columns,
                        start: SectionStart::Continuous,
                        column_gap: None,
                        column_widths: Vec::new(),
                        headers: current.headers.clone(),
                        footers: current.footers.clone(),
                        blocks: Vec::new(),
                    };
                    if section_here.is_some() {
                        next.start = SectionStart::NewPage;
                    }
                    sections.push(std::mem::replace(&mut current, next));
                }
                if let Some(section_object) = section_here {
                    let previous = sections.last();
                    let (headers, footers) =
                        self.section_page_text(section_object, previous, page.height);
                    current.headers = headers;
                    current.footers = footers;
                    // Page numbering that restarts (kind 1) at a number.
                    if let Some(section) = self.graph.object(section_object) {
                        let section = View::of(section);
                        // A section's background colour fills the pages.
                        if let Some(fill) = section
                            .message("background_fill")
                            .and_then(|fill| fill.message("color"))
                            .and_then(color)
                            .filter(|fill| (fill.red, fill.green, fill.blue) != (255, 255, 255))
                        {
                            self.document.page_color = Some(fill);
                        }
                        if section.integer("section_page_number_kind") == Some(1) {
                            current.page.page_number_start = section
                                .integer("section_page_number_start")
                                .map(|start| start.max(0) as u32);
                        }
                    }
                }
                if let Some(layout_object) = layout_here {
                    let text_width = page.width - page.margin_left - page.margin_right;
                    let (count, gap, widths) = self.column_layout(layout_object, text_width);
                    current.columns = count;
                    current.column_gap = gap;
                    current.column_widths = widths;
                }
            }
        }
        // A document of one section keeps the vector the blocks were read
        // into.
        current.blocks = blocks.collect();
        sections.push(current);
        self.document.sections = sections;
        if let Some(floating) = root.and_then(|root| View::of(root).reference("floating_drawables"))
        {
            self.floating_drawables(floating);
        }
        // Drawables the z-order lists before the body text are behind it.
        if let Some(root) = root {
            let root = View::of(root);
            let body = root.reference("body_storage");
            let order = root
                .reference("drawables_zorder")
                .and_then(|zorder| self.graph.object(zorder))
                .map(|zorder| View::of(zorder).references("drawables"))
                .unwrap_or_default();
            if let Some(body_at) = body.and_then(|body| order.iter().position(|id| *id == body)) {
                for (drawable, range) in std::mem::take(&mut self.floating_sources) {
                    if order
                        .iter()
                        .position(|id| *id == drawable)
                        .is_some_and(|at| at < body_at)
                    {
                        for object in &mut self.document.floating[range] {
                            object.behind = true;
                        }
                    }
                }
            }
        }
    }

    /// `TP.FloatingDrawablesArchive`: the objects placed on pages.
    #[inline(never)]
    fn floating_drawables(&mut self, archive: u64) {
        let Some(message) = self.graph.object(archive) else {
            return;
        };
        for group in View::of(message).messages("page_groups") {
            let page = group.integer("page_index").unwrap_or(0).max(0) as u32;
            for entry in group.messages("drawables") {
                if let Some(drawable) = entry.reference("drawable") {
                    let before = self.document.floating.len();
                    self.floating_object(drawable, page, 0.0, 0.0);
                    self.floating_sources
                        .push((drawable, before..self.document.floating.len()));
                }
            }
        }
    }

    /// One placed drawable, told apart by its fields: a group's children
    /// are placed relative to it, an image by its data, a shape by the
    /// text it owns. Lines, charts, and empty shapes are left out.
    #[inline(never)]
    fn floating_object(&mut self, drawable: u64, page: u32, offset_x: f32, offset_y: f32) {
        let Some(message) = self.graph.object(drawable) else {
            return;
        };
        let view = View::of(message);
        // The drawable base sits one `super` down for images and groups,
        // two for shapes.
        let base = view
            .message("super")
            .filter(|base| base.message("geometry").is_some())
            .or_else(|| {
                view.message("super")
                    .and_then(|shape| shape.message("super"))
            });
        let geometry = base.and_then(|base| base.message("geometry"));
        let position = geometry.and_then(|geometry| geometry.message("position"));
        let size = geometry.and_then(|geometry| geometry.message("size"));
        let x = offset_x + position.and_then(|p| p.float("x")).unwrap_or(0.0);
        let y = offset_y + position.and_then(|p| p.float("y")).unwrap_or(0.0);
        let width = size.and_then(|s| s.float("width")).unwrap_or(0.0);
        let height = size.and_then(|s| s.float("height")).unwrap_or(0.0);
        let wrap = match base
            .and_then(|base| base.message("exterior_text_wrap"))
            .and_then(|wrap| wrap.integer("type"))
        {
            Some(2) => crate::document::TextWrap::TopAndBottom,
            Some(5) => crate::document::TextWrap::None,
            _ => crate::document::TextWrap::Around,
        };
        let children = view.references("children");
        if !children.is_empty() {
            for child in children {
                self.floating_object(child, page, x, y);
            }
            return;
        }
        // A chart: its data grid, series by row (or by column).
        if let Some(unity) = view.message("unity")
            && let Some(grid) = unity.message("grid")
        {
            if width > 0.0 && height > 0.0 {
                let chart = chart_from_grid(unity, grid);
                if !chart.series.is_empty() {
                    self.document.floating.push(FloatingObject {
                        page,
                        x,
                        y,
                        width,
                        height,
                        content: FloatingContent::Chart(chart),
                        follows_text: false,
                        wrap,
                        repeats: None,
                        behind: false,
                    });
                }
            }
            return;
        }
        // A table placed on the page: a text box holding it.
        if let Some(model) = view.reference("tableModel") {
            let Some(table) = self.table(model) else {
                return;
            };
            if width > 0.0 && height > 0.0 {
                self.document.floating.push(FloatingObject {
                    page,
                    x,
                    y,
                    width,
                    height,
                    content: FloatingContent::TextBox {
                        blocks: vec![Block::Table(Box::new(table))],
                        fill: None,
                        line: None,
                        geometry: Default::default(),
                        flip: (false, false),
                        ends: (None, None),
                    },
                    follows_text: false,
                    wrap,
                    repeats: None,
                    behind: false,
                });
            }
            return;
        }
        let content = if let Some(data) = view.message("data") {
            let identifier = data.integer("identifier").unwrap_or(0) as u64;
            match self.media_for(identifier) {
                Some(media) => FloatingContent::Image(media),
                None => return,
            }
        } else if let Some(storage) = view.reference("owned_storage") {
            let Some(storage) = self.graph.object(storage) else {
                return;
            };
            let blocks = self.nested_blocks(View::of(storage));
            let has_text = blocks.iter().any(|block| match block {
                Block::Paragraph(paragraph) => !paragraph.runs.is_empty(),
                Block::Table(_) => true,
            });
            let shape = view.message("super");
            let style = shape.and_then(|shape| shape.reference("style"));
            let fill = style.and_then(|style| self.shape_fill(style));
            let line = style.and_then(|style| self.shape_stroke(style));
            // A shape that holds no text and draws nothing leaves no trace.
            if !has_text && fill.is_none() && line.is_none() {
                return;
            }
            let source = shape.and_then(|shape| shape.message("pathsource"));
            let flip = (
                source
                    .and_then(|s| s.boolean("horizontalFlip"))
                    .unwrap_or(false),
                source
                    .and_then(|s| s.boolean("verticalFlip"))
                    .unwrap_or(false),
            );
            let geometry = source
                .and_then(|source| source.message("bezier_path_source"))
                .and_then(|bezier| self.shape_path(bezier))
                .unwrap_or_default();
            FloatingContent::TextBox {
                blocks,
                fill,
                line,
                geometry,
                flip,
                ends: style.map_or((None, None), |style| self.shape_ends(style)),
            }
        } else {
            return;
        };
        // A flat (or upright) line has no height (or width); anything else
        // needs both.
        let is_line = matches!(
            content,
            FloatingContent::TextBox {
                geometry: crate::document::ShapeGeometry::Line,
                ..
            }
        );
        if width <= 0.0 && height <= 0.0 || !is_line && (width <= 0.0 || height <= 0.0) {
            return;
        }
        self.document.floating.push(FloatingObject {
            page,
            x,
            y,
            width,
            height,
            content,
            follows_text: false,
            wrap,
            repeats: None,
            behind: false,
        });
    }

    /// The solid fill of a shape style, through its parents.
    /// A shape style's outline, through its parents: a solid stroke's width
    /// and colour, or `None` when it draws none.
    fn shape_stroke(&self, style: u64) -> Option<crate::document::Border> {
        let mut current = Some(style);
        for _ in 0..64 {
            let message = self.graph.object(current?)?;
            let base = View::of(message).message("super")?;
            if let Some(stroke) = base
                .message("shape_properties")
                .and_then(|properties| properties.message("stroke"))
            {
                let solid = stroke
                    .message("pattern")
                    .and_then(|pattern| pattern.integer("type"))
                    == Some(1);
                let width = stroke.float("width").unwrap_or(0.0);
                return (solid && width > 0.0).then(|| crate::document::Border {
                    width,
                    color: stroke.message("color").and_then(color),
                });
            }
            current = base.message("super").and_then(|s| s.reference("parent"));
        }
        None
    }

    /// A shape style's line marks through its parents: (start, end), Pages'
    /// tail and head.
    fn shape_ends(
        &self,
        style: u64,
    ) -> (
        Option<crate::document::LineEnd>,
        Option<crate::document::LineEnd>,
    ) {
        let kind = |end: View<'_>| {
            let name = end.string("identifier").unwrap_or("").to_ascii_lowercase();
            if end.message("path").is_none() && name.is_empty() {
                return None;
            }
            Some(if name.contains("circle") {
                crate::document::LineEnd::Circle
            } else if name.contains("diamond") || name.contains("square") {
                crate::document::LineEnd::Diamond
            } else if name.contains("open") || name.contains("line") {
                crate::document::LineEnd::OpenArrow
            } else {
                crate::document::LineEnd::Arrow
            })
        };
        let (mut start, mut end) = (None, None);
        let mut current = Some(style);
        for _ in 0..64 {
            let Some(message) = current.and_then(|id| self.graph.object(id)) else {
                break;
            };
            let Some(base) = View::of(message).message("super") else {
                break;
            };
            if let Some(properties) = base.message("shape_properties") {
                if end.is_none() {
                    end = properties.message("head_line_end").and_then(kind);
                }
                if start.is_none() {
                    start = properties.message("tail_line_end").and_then(kind);
                }
            }
            current = base.message("super").and_then(|s| s.reference("parent"));
        }
        (start, end)
    }

    /// A shape's Bézier outline as model geometry: a plain rectangle or a
    /// line as such, any other path kept whole.
    fn shape_path(&mut self, bezier: View<'_>) -> Option<crate::document::ShapeGeometry> {
        use crate::document::{PathStep, ShapeGeometry, ShapePath};
        let size = bezier.message("naturalSize")?;
        let (width, height) = (size.float("width")?, size.float("height")?);
        let mut steps = Vec::new();
        for element in bezier.message("path")?.messages("elements") {
            let points: Vec<(f32, f32)> = element
                .messages("points")
                .into_iter()
                .map(|point| {
                    (
                        point.float("x").unwrap_or(0.0),
                        point.float("y").unwrap_or(0.0),
                    )
                })
                .collect();
            let step = match (element.integer("type")?, points.as_slice()) {
                (1, [p, ..]) => PathStep::Move(p.0, p.1),
                (2, [p, ..]) => PathStep::Line(p.0, p.1),
                (4, [a, b, c, ..]) => PathStep::Curve([*a, *b, *c]),
                (5, _) => PathStep::Close,
                _ => continue,
            };
            steps.push(step);
        }
        let lines = steps
            .iter()
            .filter(|step| matches!(step, PathStep::Line(..)))
            .count();
        let curves = steps.iter().any(|step| matches!(step, PathStep::Curve(_)));
        if !curves && lines == 1 && steps.len() == 2 {
            return Some(ShapeGeometry::Line);
        }
        let corners = [(0.0, 0.0), (width, 0.0), (width, height), (0.0, height)];
        let near =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5;
        let points: Vec<(f32, f32)> = steps
            .iter()
            .filter_map(|step| match *step {
                PathStep::Move(x, y) | PathStep::Line(x, y) => Some((x, y)),
                _ => None,
            })
            .collect();
        if !curves && points.len() >= 4 && points[..4].iter().zip(corners).all(|(a, b)| near(*a, b))
        {
            return Some(ShapeGeometry::Rectangle);
        }
        self.document.paths.push(ShapePath {
            width,
            height,
            steps,
        });
        Some(ShapeGeometry::Path((self.document.paths.len() - 1) as u32))
    }

    fn shape_fill(&self, style: u64) -> Option<Color> {
        let mut current = Some(style);
        let mut depth = 0;
        while let Some(identifier) = current {
            let message = self.graph.object(identifier)?;
            let view = View::of(message);
            let base = view.message("super")?;
            if let Some(fill) = base
                .message("shape_properties")
                .and_then(|properties| properties.message("fill"))
            {
                return fill.message("color").and_then(color);
            }
            current = base.message("super").and_then(|s| s.reference("parent"));
            depth += 1;
            if depth > 64 {
                break;
            }
        }
        None
    }

    /// The headers and footers of a section, from its page templates.
    #[inline(never)]
    fn section_page_text(
        &mut self,
        section: u64,
        previous: Option<&Section>,
        page_height: f32,
    ) -> (PageVariants, PageVariants) {
        let Some(message) = self.graph.object(section) else {
            return (PageVariants::default(), PageVariants::default());
        };
        let view = View::of(message);
        if view
            .boolean("inherit_previous_header_footer")
            .unwrap_or(false)
            && let Some(previous) = previous
        {
            return (previous.headers.clone(), previous.footers.clone());
        }
        let first_differs = view
            .boolean("section_template_first_page_different")
            .unwrap_or(false);
        let even_differs = view
            .boolean("section_template_even_odd_pages_different")
            .unwrap_or(false);
        let odd = view.reference("odd_section_template_page");
        let even = view.reference("even_section_template_page");
        let first = view.reference("first_section_template_page");
        let mut headers = PageVariants::default();
        let mut footers = PageVariants::default();
        if let Some(template) = odd {
            let (header, footer) = self.template_page_text(template);
            headers.default = header;
            footers.default = footer;
        }
        if even_differs && let Some(template) = even {
            let (header, footer) = self.template_page_text(template);
            headers.even = header;
            footers.even = footer;
        }
        if first_differs && let Some(template) = first {
            let (header, footer) = self.template_page_text(template);
            headers.first = header;
            footers.first = footer;
        }
        // What the templates draw on every page of theirs: a header's or a
        // footer's by the half of the page it sits in.
        use crate::document::{PageKind, PagePart};
        for (template, pages, used) in [
            (odd, PageKind::Default, true),
            (even, PageKind::Even, even_differs),
            (first, PageKind::First, first_differs),
        ] {
            let Some(template) = template.filter(|_| used) else {
                continue;
            };
            let drawables = self
                .graph
                .object(template)
                .map(|message| View::of(message).references("section_template_drawables"))
                .unwrap_or_default();
            for drawable in drawables {
                let before = self.document.floating.len();
                self.floating_object(drawable, 0, 0.0, 0.0);
                for object in &mut self.document.floating[before..] {
                    let footer = object.y + object.height / 2.0 > page_height / 2.0;
                    object.repeats = Some(PagePart { footer, pages });
                    // The part the drawing belongs to exists, if empty.
                    let variants = if footer { &mut footers } else { &mut headers };
                    let slot = match pages {
                        PageKind::Default => &mut variants.default,
                        PageKind::Even => &mut variants.even,
                        PageKind::First => &mut variants.first,
                    };
                    slot.get_or_insert_with(Vec::new);
                }
            }
        }
        (headers, footers)
    }

    /// A page template's header and footer: its left, center, and right
    /// storages joined, the empty ones dropped.
    #[inline(never)]
    fn template_page_text(&mut self, template: u64) -> (Option<Vec<Block>>, Option<Vec<Block>>) {
        let Some(message) = self.graph.object(template) else {
            return (None, None);
        };
        let view = View::of(message);
        let headers = view.references("headers");
        let footers = view.references("footers");
        (self.page_area(&headers), self.page_area(&footers))
    }

    #[inline(never)]
    fn page_area(&mut self, storages: &[u64]) -> Option<Vec<Block>> {
        let mut blocks = Vec::new();
        for (position, storage) in storages.iter().enumerate() {
            let Some(message) = self.graph.object(*storage) else {
                continue;
            };
            let mut area = self.nested_blocks(View::of(message));
            let has_text = area.iter().any(|block| match block {
                Block::Paragraph(paragraph) => !paragraph.runs.is_empty(),
                Block::Table(_) => true,
            });
            if !has_text {
                continue;
            }
            // The center and right areas align that way unless told otherwise;
            // a single full-width area takes its paragraphs' own alignment.
            let alignment = match position {
                _ if self.single_header_footer => None,
                1 => Some(Alignment::Center),
                2 => Some(Alignment::Right),
                _ => None,
            };
            if let Some(alignment) = alignment {
                for block in &mut area {
                    if let Block::Paragraph(paragraph) = block {
                        let mut properties = self.document.paragraph_properties(paragraph);
                        if properties.alignment.is_none() {
                            properties.alignment = Some(alignment);
                            paragraph.properties =
                                self.document.intern_paragraph_properties(properties);
                        }
                    }
                }
            }
            blocks.append(&mut area);
        }
        if blocks.is_empty() {
            None
        } else {
            Some(blocks)
        }
    }

    /// The column count of a column style, through its variation chain.
    #[inline(never)]
    /// A layout style's columns, through its parents: how many, the gap
    /// between equal ones, and each column's width and following gap when
    /// they differ (Pages stores them as shares of the text width).
    fn column_layout(&self, layout: u64, text_width: f32) -> (u16, Option<f32>, Vec<(f32, f32)>) {
        let mut current = Some(layout);
        for _ in 0..64 {
            let Some(message) = current.and_then(|identifier| self.graph.object(identifier)) else {
                break;
            };
            let view = View::of(message);
            let columns = view
                .message("column_properties")
                .and_then(|properties| properties.message("columns"));
            if let Some(columns) = columns {
                if let Some(equal) = columns.message("equal_columns") {
                    let count = equal.integer("count").unwrap_or(1).clamp(1, 64) as u16;
                    let gap = equal.float("gap").map(|share| share * text_width);
                    return (count, gap, Vec::new());
                }
                if let Some(unequal) = columns.message("non_equal_columns") {
                    let following = unequal.messages("following");
                    let mut widths = Vec::new();
                    let mut width = unequal.float("first").unwrap_or(0.0) * text_width;
                    for next in &following {
                        let gap = next.float("gap").unwrap_or(0.0) * text_width;
                        widths.push((width, gap));
                        width = next.float("width").unwrap_or(0.0) * text_width;
                    }
                    widths.push((width, 0.0));
                    return ((following.len() + 1).clamp(1, 64) as u16, None, widths);
                }
            }
            current = view.message("super").and_then(|s| s.reference("parent"));
        }
        (1, None, Vec::new())
    }

    /// The blocks of a storage read on its own: the running paragraph
    /// style and any pending tables of the enclosing text are kept apart.
    fn nested_blocks(&mut self, storage: View<'_>) -> Vec<Block> {
        let outer_style = self.last_paragraph_style.take();
        let outer_pending = std::mem::take(&mut self.pending_blocks);
        let outer_following = std::mem::take(&mut self.following_blocks);
        let outer_cursors = self.cursors;
        let outer_base = self.storage_base;
        let outer_marks = std::mem::take(&mut self.comment_marks);
        let outer_done = self.comment_marks_done;
        let blocks = self.storage_blocks(storage);
        self.comment_marks = outer_marks;
        self.comment_marks_done = outer_done;
        self.last_paragraph_style = outer_style;
        self.pending_blocks = outer_pending;
        self.following_blocks = outer_following;
        self.cursors = outer_cursors;
        self.storage_base = outer_base;
        blocks
    }

    /// The paragraphs of a text storage, in order.
    fn storage_blocks(&mut self, storage: View<'_>) -> Vec<Block> {
        self.storage_paragraphs(storage, None)
    }

    /// The blocks of a text storage with the UTF-16 offset of the
    /// paragraph each came from. A table sits before the paragraph that
    /// held its attachment, as Pages exports it.
    fn storage_paragraphs(
        &mut self,
        storage: View<'_>,
        mut block_units: Option<&mut Vec<usize>>,
    ) -> Vec<Block> {
        // A storage's text is one string; it is joined only when it is not.
        let parts = storage.strings("text");
        let joined: String;
        let text: &str = match parts.as_slice() {
            [single] => single,
            _ => {
                joined = parts.concat();
                &joined
            }
        };
        // The whole storage text goes into the arena once; runs point into
        // it by offset.
        self.storage_base = self.document.push_text(text).start;
        self.cursors = Cursors::default();
        let paragraph_styles = attribute_table(&storage, "table_para_style");
        let character_styles = attribute_table(&storage, "table_char_style");
        let list_styles = attribute_table(&storage, "table_list_style");
        let smart_fields = attribute_table(&storage, "table_smartfield");
        let attachments = attribute_table(&storage, "table_attachment");
        let footnotes = attribute_table(&storage, "table_footnote");
        let insertions = attribute_table(&storage, "table_insertion");
        let deletions = attribute_table(&storage, "table_deletion");
        let highlights = attribute_table(&storage, "table_highlight");
        self.comment_marks = if highlights.is_empty() {
            Vec::new()
        } else {
            self.comment_marks_of(&highlights, scan::utf16_units(text.as_bytes()))
        };
        // Comments kept as overlapping ranges, as current Pages writes them.
        let overlapping: Vec<(usize, usize, u64)> = storage
            .message("table_overlapping_highlight")
            .map(|table| table.messages("entries"))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| {
                let range = entry.message("range")?;
                let start = range.integer("location")?.max(0) as usize;
                let length = range.integer("length").unwrap_or(0).max(0) as usize;
                Some((start, start + length, entry.reference("field")?))
            })
            .collect();
        for (start, end, highlight) in overlapping {
            if let Some(comment) = self.comment_for(highlight) {
                self.comment_marks
                    .push((start, Inline::CommentStart(comment)));
                self.comment_marks.push((end, Inline::CommentEnd(comment)));
            }
        }
        crate::order::sort_by_key(&mut self.comment_marks, |(unit, mark)| {
            (*unit, matches!(mark, Inline::CommentStart(_)))
        });
        self.comment_marks_done = 0;
        let data = paragraph_data(&storage);
        let starts = paragraph_starts(&storage);
        let bytes = text.as_bytes();
        // Sized for a block per paragraph, which is all of them unless the
        // text holds tables or breaks: a body of a hundred thousand
        // paragraphs is megabytes, and growing to it by doubling would
        // copy it twice over; a table cell is a storage of one paragraph.
        let ends = scan::count_either(bytes, b'\n', b'\r');
        let mut blocks: Vec<Block> = Vec::with_capacity(ends + 1);
        if let Some(units) = block_units.as_deref_mut() {
            units.reserve_exact(ends + 1);
        }
        let mut push = |blocks: &mut Vec<Block>, unit: usize, block: Block| {
            blocks.push(block);
            if let Some(units) = block_units.as_deref_mut() {
                units.push(unit);
            }
        };
        let mut start = 0usize;
        // Character indices in Pages count UTF-16 units; they are tracked
        // paragraph by paragraph as the text is walked, each paragraph's
        // text counted once.
        let mut units_so_far = 0usize;
        loop {
            // Paragraphs end at a newline, or at a carriage return in
            // documents written by scripts. The one pass that finds the
            // end also says whether the paragraph is ASCII, its units
            // then being its bytes, and whether it holds any other
            // control character (a tab, a footnote mark, a break).
            let mut ascii = true;
            let mut controls = false;
            let mut probe = start;
            let end = loop {
                let (found, ascii_before) = scan::find_control(&bytes[probe..]);
                ascii &= ascii_before;
                match found {
                    None => break bytes.len(),
                    Some(relative) if matches!(bytes[probe + relative], b'\n' | b'\r') => {
                        break probe + relative;
                    }
                    Some(relative) => {
                        controls = true;
                        probe += relative + 1;
                    }
                }
            };
            let mut units = if ascii {
                end - start
            } else {
                scan::utf16_units(&bytes[start..end])
            };
            let mut start_units = units_so_far;
            // The next paragraph starts after this one's text and the
            // character that ends it.
            units_so_far += units + 1;
            // A break character is an empty paragraph of its own before
            // the paragraph it leads: a page break run, or the end of a
            // section.
            let leading = text[start..end].chars().next();
            if let Some(leading) = leading
                && matches!(leading, PAGE_BREAK | SECTION_BREAK | LAYOUT_BREAK)
            {
                let mut marker = self.break_paragraph(start_units, &paragraph_styles);
                let content = match leading {
                    PAGE_BREAK => Some(Inline::PageBreak),
                    LAYOUT_BREAK => Some(Inline::ColumnBreak),
                    _ => None,
                };
                if let Some(content) = content {
                    marker.runs.push(Run {
                        style: None,
                        properties: None,
                        link: None,
                        revision: None,
                        content,
                    });
                }
                push(&mut blocks, start_units, Block::Paragraph(marker));
                start += leading.len_utf8();
                start_units += 1;
                units -= 1;
            }
            let mut paragraph = self.paragraph(
                &text[start..end],
                units,
                controls,
                start,
                start_units,
                &paragraph_styles,
                &character_styles,
                &list_styles,
                &smart_fields,
                &attachments,
                &footnotes,
                &insertions,
                &deletions,
                &data,
                &starts,
            );
            // A paragraph without text is as tall as its mark: the font and
            // size of the newline that ends it.
            if end < bytes.len()
                && !paragraph
                    .runs
                    .iter()
                    .any(|run| matches!(run.content, Inline::Text(_)))
            {
                let end_units = start_units + units;
                if let (_, Some(id)) = self.run_formatting(end_units, &character_styles) {
                    let mark = self.document.run_properties(&Run {
                        style: None,
                        properties: Some(id),
                        link: None,
                        revision: None,
                        content: Inline::LineBreak,
                    });
                    if mark.size.is_some() || mark.font.is_some() {
                        paragraph.mark = self.document.intern_run_properties(RunProperties {
                            size: mark.size,
                            font: mark.font,
                            ..RunProperties::default()
                        });
                    }
                }
            }
            // A table takes its place from the paragraph holding it: that
            // paragraph's alignment and left indent, as Pages lays it.
            // (Resolved only when the paragraph holds a table: it walks the
            // style chain.)
            let holder = if self.pending_blocks.is_empty() {
                Default::default()
            } else {
                self.document.effective_paragraph(&paragraph)
            };
            for mut table in self.pending_blocks.drain(..) {
                if let Block::Table(table) = &mut table {
                    table.alignment = table.alignment.or(holder.alignment.filter(|alignment| {
                        matches!(alignment, Alignment::Center | Alignment::Right)
                    }));
                    table.indent = table
                        .indent
                        .or(holder.left_indent.filter(|indent| *indent > 0.0));
                }
                push(&mut blocks, start_units, table);
            }
            push(&mut blocks, start_units, Block::Paragraph(paragraph));
            for entry in self.following_blocks.drain(..) {
                push(&mut blocks, start_units, entry);
            }
            if end >= bytes.len() {
                break;
            }
            start = end + 1;
        }
        // A newline at the very end leaves an empty paragraph Pages does
        // not show; it is dropped, as Pages' own export drops it.
        if text.ends_with(['\n', '\r'])
            && let Some(Block::Paragraph(last)) = blocks.last()
            && last.runs.is_empty()
        {
            blocks.pop();
            if let Some(units) = block_units {
                units.pop();
            }
        }
        // A storage with tables or breaks outgrew the estimate.
        blocks.shrink_to_fit();
        blocks
    }

    /// The empty paragraph a break character stands for, in the style
    /// that covers it.
    fn break_paragraph(&mut self, unit: usize, paragraph_styles: &[Span]) -> Paragraph {
        let mut paragraph = Paragraph::default();
        let style_object = self
            .cursors
            .paragraph_style
            .at(paragraph_styles, unit)
            .or(self.last_paragraph_style);
        if let Some(style_object) = style_object {
            self.last_paragraph_style = Some(style_object);
            let (style, properties, run) = self.resolve_paragraph_style(style_object);
            paragraph.style = style;
            paragraph.properties = properties;
            paragraph.run_properties = run;
        }
        paragraph
    }

    #[allow(clippy::too_many_arguments)]
    fn paragraph(
        &mut self,
        text: &str,
        units: usize,
        controls: bool,
        byte_start: usize,
        unit_start: usize,
        paragraph_styles: &[Span],
        character_styles: &[Span],
        list_styles: &[Span],
        smart_fields: &[Span],
        attachments: &[Span],
        footnotes: &[Span],
        insertions: &[Span],
        deletions: &[Span],
        data: &[(usize, (u8, bool))],
        starts: &[(usize, u32)],
    ) -> Paragraph {
        let mut paragraph = Paragraph::default();
        // Paragraph style: the variation chain gives direct properties, the
        // named ancestor gives the style.
        // An entry without a style means the previous paragraph's style
        // continues, which is also how Pages exports it.
        let style_object = self
            .cursors
            .paragraph_style
            .at(paragraph_styles, unit_start)
            .or(self.last_paragraph_style);
        if let Some(style_object) = style_object {
            self.last_paragraph_style = Some(style_object);
            let (style, properties, run) = self.resolve_paragraph_style(style_object);
            paragraph.style = style;
            paragraph.properties = properties;
            paragraph.run_properties = run;
        }
        // List membership: a list style other than "None" plus the level.
        if let Some(list_object) = self.cursors.list_style.at(list_styles, unit_start)
            && let Some(list) = self.resolve_list_style(list_object)
        {
            let (level, starts_list) = self
                .cursors
                .data
                .at_data(data, unit_start)
                .unwrap_or((0, false));
            let start = self
                .cursors
                .starts
                .at_data(starts, unit_start)
                .unwrap_or(1)
                .max(1);
            paragraph.list = Some(ListItem {
                style: list,
                level,
                starts_list,
                start,
            });
        }
        // Split the text at every boundary of the character style, link,
        // attachment, and change tables, and at the special characters.
        // `units` counts the text's UTF-16 units: as many as its bytes
        // only when every character is ASCII.
        let ascii = units == text.len();
        let paragraph_unit_end = unit_start + units;
        let mut boundaries = std::mem::take(&mut self.boundary_scratch);
        boundaries.clear();
        let tables = [
            character_styles,
            smart_fields,
            attachments,
            footnotes,
            insertions,
            deletions,
        ];
        for (table, cursor) in tables.iter().zip(self.cursors.boundaries.iter_mut()) {
            // Paragraphs come in text order, so each table's cursor only
            // ever moves forward.
            while cursor.index < table.len() && table[cursor.index].start as usize <= unit_start {
                cursor.index += 1;
            }
            let mut probe = cursor.index;
            while probe < table.len() && (table[probe].start as usize) < paragraph_unit_end {
                boundaries.push(table[probe].start as usize);
                probe += 1;
            }
        }
        boundaries.extend(
            self.comment_marks
                .iter()
                .map(|(unit, _)| *unit)
                .filter(|unit| *unit > unit_start && *unit < paragraph_unit_end),
        );
        boundaries.sort_unstable();
        boundaries.dedup();
        paragraph.runs.reserve_exact(boundaries.len() + 1);
        self.place_comment_marks(&mut paragraph, unit_start);
        let tracked = !insertions.is_empty() || !deletions.is_empty();
        let bytes = text.as_bytes();
        if ascii {
            // Units are bytes; only tabs and footnote marks can be special.
            let mut piece_start = 0usize;
            let mut boundary_index = 0usize;
            let mut position = 0usize;
            // The next tab or footnote mark, found again only once the
            // walk has passed it: a paragraph is scanned once, not once
            // per run.
            let special_from = |from: usize| {
                scan::find_either(&bytes[from..], b'\t', 0x0E)
                    .map_or(usize::MAX, |relative| from + relative)
            };
            // `controls`: the paragraph holds a control character at all,
            // as the scan that found its end saw.
            let mut next_special = if controls {
                special_from(0)
            } else {
                usize::MAX
            };
            while position < bytes.len() {
                let next_boundary = boundaries
                    .get(boundary_index)
                    .map_or(usize::MAX, |unit| unit - unit_start);
                if next_special < position {
                    next_special = special_from(position);
                }
                let next = next_boundary.min(next_special);
                if next >= bytes.len() {
                    break;
                }
                if piece_start < next {
                    self.push_text_run(
                        &mut paragraph,
                        byte_start + piece_start..byte_start + next,
                        unit_start + piece_start,
                        character_styles,
                        smart_fields,
                    );
                    if tracked {
                        self.mark_revision(
                            &mut paragraph,
                            unit_start + piece_start,
                            insertions,
                            deletions,
                        );
                    }
                }
                if next == next_special {
                    let ch = char::from(bytes[next]);
                    self.place_comment_marks(&mut paragraph, unit_start + next);
                    let run = self.special_run(
                        ch,
                        unit_start + next,
                        character_styles,
                        smart_fields,
                        attachments,
                        footnotes,
                    );
                    if let Some(run) = run {
                        paragraph.runs.push(run);
                        if tracked {
                            self.mark_revision(
                                &mut paragraph,
                                unit_start + next,
                                insertions,
                                deletions,
                            );
                        }
                    }
                    piece_start = next + 1;
                } else {
                    piece_start = next;
                }
                position = piece_start.max(next);
                while boundary_index < boundaries.len()
                    && boundaries[boundary_index] - unit_start <= next
                {
                    boundary_index += 1;
                }
            }
            if piece_start < bytes.len() {
                self.push_text_run(
                    &mut paragraph,
                    byte_start + piece_start..byte_start + bytes.len(),
                    unit_start + piece_start,
                    character_styles,
                    smart_fields,
                );
                if tracked {
                    self.mark_revision(
                        &mut paragraph,
                        unit_start + piece_start,
                        insertions,
                        deletions,
                    );
                }
            }
            self.place_comment_marks(&mut paragraph, paragraph_unit_end);
            self.boundary_scratch = boundaries;
            return paragraph;
        }
        let mut position_units = unit_start;
        let mut piece_start = 0usize;
        let mut piece_start_units = unit_start;
        let mut boundary_index = 0usize;
        for (index, ch) in text.char_indices() {
            let unit = position_units;
            let at_boundary =
                boundary_index < boundaries.len() && boundaries[boundary_index] == unit;
            let special = matches!(ch, LINE_SEPARATOR | '\t' | ATTACHMENT | FOOTNOTE_MARK);
            if (at_boundary || special) && piece_start < index {
                self.push_text_run(
                    &mut paragraph,
                    byte_start + piece_start..byte_start + index,
                    piece_start_units,
                    character_styles,
                    smart_fields,
                );
                if tracked {
                    self.mark_revision(&mut paragraph, piece_start_units, insertions, deletions);
                }
                piece_start = index;
                piece_start_units = unit;
            }
            while boundary_index < boundaries.len() && boundaries[boundary_index] <= unit {
                boundary_index += 1;
            }
            if special {
                self.place_comment_marks(&mut paragraph, unit);
                let run = self.special_run(
                    ch,
                    unit,
                    character_styles,
                    smart_fields,
                    attachments,
                    footnotes,
                );
                if let Some(run) = run {
                    paragraph.runs.push(run);
                    if tracked {
                        self.mark_revision(&mut paragraph, unit, insertions, deletions);
                    }
                }
                piece_start = index + ch.len_utf8();
                piece_start_units = unit + ch.len_utf16();
            }
            position_units += ch.len_utf16();
        }
        if piece_start < text.len() {
            self.push_text_run(
                &mut paragraph,
                byte_start + piece_start..byte_start + text.len(),
                piece_start_units,
                character_styles,
                smart_fields,
            );
            if tracked {
                self.mark_revision(&mut paragraph, piece_start_units, insertions, deletions);
            }
        }
        self.place_comment_marks(&mut paragraph, paragraph_unit_end);
        self.boundary_scratch = boundaries;
        paragraph
    }

    /// Marks the paragraph's last run as a tracked change when the
    /// insertion or deletion table covers it.
    #[inline(never)]
    fn mark_revision(
        &mut self,
        paragraph: &mut Paragraph,
        unit: usize,
        insertions: &[Span],
        deletions: &[Span],
    ) {
        let change = self
            .cursors
            .deletion
            .at(deletions, unit)
            .map(|object| (RevisionKind::Deletion, object))
            .or_else(|| {
                self.cursors
                    .insertion
                    .at(insertions, unit)
                    .map(|object| (RevisionKind::Insertion, object))
            });
        let Some((kind, object)) = change else {
            return;
        };
        if paragraph.runs.is_empty() {
            return;
        }
        if let Some(id) = self.revision_ids.get(&object) {
            if let Some(run) = paragraph.runs.last_mut() {
                run.revision = Some(*id as Id);
            }
            return;
        }
        let change = self.graph.object(object).map(View::of);
        let author = change
            .and_then(|change| change.reference("session"))
            .and_then(|session| self.graph.object(session))
            .and_then(|session| View::of(session).reference("author"))
            .and_then(|author| self.graph.object(author))
            .and_then(|author| View::of(author).string("name"))
            .map(str::to_string);
        let date = change
            .and_then(|change| change.message("date"))
            .and_then(|date| date.float("seconds"))
            .map(|seconds| format_timestamp(f64::from(seconds)));
        let id = self.document.push_revision(Revision { kind, author, date });
        self.revision_ids.insert(object, id as usize);
        if let Some(run) = paragraph.runs.last_mut() {
            run.revision = Some(id);
        }
    }

    /// A text run for `bytes` (a byte range of the storage text), whose
    /// text is already in the arena at `storage_base`.
    /// The comment edges of a storage's highlight table: a start where a
    /// highlight begins, an end where the next entry begins (or the text
    /// ends); ends first at a shared offset.
    fn comment_marks_of(&mut self, highlights: &[Span], length: usize) -> Vec<(usize, Inline)> {
        let mut marks = Vec::new();
        for (index, span) in highlights.iter().enumerate() {
            let Some(object) = span.object() else {
                continue;
            };
            let Some(comment) = self.comment_for(object) else {
                continue;
            };
            let end = highlights
                .get(index + 1)
                .map_or(length, |next| next.start as usize);
            marks.push((span.start as usize, Inline::CommentStart(comment)));
            marks.push((end, Inline::CommentEnd(comment)));
        }
        crate::order::sort_by_key(&mut marks, |(unit, mark)| {
            (*unit, matches!(mark, Inline::CommentStart(_)))
        });
        marks
    }

    /// The model comment a highlight's comment storage holds.
    fn comment_for(&mut self, highlight: u64) -> Option<Id> {
        if let Some(id) = self.comment_ids.get(&highlight) {
            return Some(*id);
        }
        let view = View::of(self.graph.object(highlight)?);
        let storage = View::of(self.graph.object(view.reference("commentStorage")?)?);
        let author = storage
            .reference("author")
            .and_then(|author| self.graph.object(author))
            .and_then(|author| View::of(author).string("name").map(str::to_string))
            .unwrap_or_default();
        let date = storage
            .message("creation_date")
            .and_then(|date| date.double("seconds"))
            .map(iso_from_2001);
        let comment = crate::document::Comment {
            author,
            initials: None,
            date,
            text: storage.string("text").unwrap_or_default().to_string(),
            reply_to: None,
        };
        let id = self.document.comments.len() as Id;
        self.document.comments.push(comment);
        self.comment_ids.insert(highlight, id);
        // Its replies, in their thread.
        let mut replies = storage.references("replies");
        let mut seen = 0;
        while let Some(reply) = replies.first().copied() {
            replies.remove(0);
            seen += 1;
            if seen > 256 {
                break;
            }
            let Some(message) = self.graph.object(reply) else {
                continue;
            };
            let view = View::of(message);
            let author = view
                .reference("author")
                .and_then(|author| self.graph.object(author))
                .and_then(|author| View::of(author).string("name").map(str::to_string))
                .unwrap_or_default();
            self.document.comments.push(crate::document::Comment {
                author,
                initials: None,
                date: view
                    .message("creation_date")
                    .and_then(|date| date.double("seconds"))
                    .map(iso_from_2001),
                text: view.string("text").unwrap_or_default().to_string(),
                reply_to: Some(id),
            });
            replies.extend(view.references("replies"));
        }
        Some(id)
    }

    /// Places the comment edges at or before `unit` that are not yet placed.
    fn place_comment_marks(&mut self, paragraph: &mut Paragraph, unit: usize) {
        while let Some((at, mark)) = self.comment_marks.get(self.comment_marks_done).copied()
            && at <= unit
        {
            paragraph.runs.push(Run {
                style: None,
                properties: None,
                link: None,
                revision: None,
                content: mark,
            });
            self.comment_marks_done += 1;
        }
    }

    fn push_text_run(
        &mut self,
        paragraph: &mut Paragraph,
        bytes: std::ops::Range<usize>,
        unit: usize,
        character_styles: &[Span],
        smart_fields: &[Span],
    ) {
        self.place_comment_marks(paragraph, unit);
        let (style, properties) = self.run_formatting(unit, character_styles);
        let link = self.link_id(unit, smart_fields);
        let span = crate::document::Span {
            start: self.storage_base + bytes.start as u32,
            end: self.storage_base + bytes.end as u32,
        };
        paragraph.runs.push(Run {
            style,
            properties,
            link,
            revision: None,
            content: Inline::Text(span),
        });
    }

    fn special_run(
        &mut self,
        ch: char,
        unit: usize,
        character_styles: &[Span],
        smart_fields: &[Span],
        attachments: &[Span],
        footnotes: &[Span],
    ) -> Option<Run> {
        let (style, properties) = self.run_formatting(unit, character_styles);
        let content = match ch {
            LINE_SEPARATOR => Inline::LineBreak,
            '\t' => Inline::Tab,
            FOOTNOTE_MARK | ATTACHMENT => {
                let object = footnotes
                    .iter()
                    .chain(attachments)
                    .find(|span| span.start as usize == unit)
                    .and_then(Span::object)?;
                self.attachment(object)?
            }
            _ => return None,
        };
        let link = self.link_id(unit, smart_fields);
        Some(Run {
            style,
            properties,
            link,
            revision: None,
            content,
        })
    }

    fn link_id(&mut self, unit: usize, smart_fields: &[Span]) -> Option<Id> {
        let target = self.link_at(unit, smart_fields)?;
        Some(self.document.intern_link(&target))
    }

    fn link_at(&mut self, unit: usize, smart_fields: &[Span]) -> Option<String> {
        let object = self.cursors.smart_field.at(smart_fields, unit)?;
        let message = self.graph.object(object)?;
        let view = View::of(message);
        view.string("url_ref").map(str::to_string)
    }

    /// What an attachment object stands for, told apart by its fields: a
    /// footnote holds a storage, a drawable attachment a drawable, and a
    /// number attachment a page number or count.
    #[inline(never)]
    fn attachment(&mut self, object: u64) -> Option<Inline> {
        let message = self.graph.object(object)?;
        let view = View::of(message);
        if view.reference("contained_storage").is_some() {
            return self.footnote(object).map(Inline::Footnote);
        }
        // A table of contents attachment extends the drawable attachment,
        // so its drawable sits one level down.
        let drawable = view.reference("drawable").or_else(|| {
            view.message("super")
                .and_then(|base| base.reference("drawable"))
        });
        if let Some(drawable) = drawable {
            return self.drawable(drawable, view);
        }
        // A table of contents entry's page number is stored as text.
        if let Some(number) = view.string("page_number") {
            return Some(Inline::Text(self.document.push_text(number)));
        }
        if view.string("number_format_name").is_some() {
            let kind = view
                .message("super")
                .and_then(|textual| textual.integer("kind"))
                .unwrap_or(0);
            return Some(match kind {
                1 => Inline::PageCount,
                _ => Inline::PageNumber,
            });
        }
        None
    }

    /// A drawable in the text: a table becomes a pending block, an image
    /// an inline.
    #[inline(never)]
    fn drawable(&mut self, drawable: u64, attachment: View<'_>) -> Option<Inline> {
        let message = self.graph.object(drawable)?;
        let view = View::of(message);
        if let Some(model) = view.reference("tableModel") {
            let table = self.table(model)?;
            self.pending_blocks.push(Block::Table(Box::new(table)));
            return None;
        }
        // An equation is an image object carrying its MathML source.
        if let Some(mathml) = view.string("equation_source_text") {
            return Some(self.document.push_math(mathml));
        }
        if view.message("data").is_some() {
            let image = self.image(view, attachment)?;
            return Some(Inline::Image(self.document.push_image(image)));
        }
        // A shape in the text moves with it: in the line itself (wrap type
        // 0), or anchored here, measured from the paragraph's top (and the
        // page's left edge or its own position).
        let wrap_type = view
            .message("super")
            .and_then(|shape| shape.message("super"))
            .and_then(|base| base.message("exterior_text_wrap"))
            .and_then(|wrap| wrap.integer("type"));
        let v_offset = attachment
            .float("v_offset")
            .filter(|value| value.is_finite());
        if view
            .message("super")
            .and_then(|shape| shape.message("pathsource"))
            .is_some()
            && view.reference("toc_settings").is_none()
            && attachment.integer("v_offset_type").unwrap_or(0) == 0
            && (wrap_type == Some(0) || v_offset.is_some())
        {
            let index = self.document.floating.len();
            self.floating_object(drawable, 0, 0.0, 0.0);
            self.floating_sources
                .push((drawable, index..self.document.floating.len()));
            if self.document.floating.len() != index + 1 {
                self.document.floating.truncate(index);
                return None;
            }
            let object = &mut self.document.floating[index];
            object.follows_text = true;
            if wrap_type == Some(0) {
                object.wrap = crate::document::TextWrap::Inline;
                object.x = 0.0;
                object.y = 0.0;
                return Some(Inline::Anchor(index as crate::document::Id));
            }
            object.y = v_offset.unwrap_or(0.0);
            if attachment.integer("h_offset_type") == Some(2)
                && let Some(h_offset) = attachment
                    .float("h_offset")
                    .filter(|value| value.is_finite())
            {
                object.x = h_offset;
            }
            return Some(Inline::Anchor(index as crate::document::Id));
        }
        // A table of contents keeps its rendered entries in the storage
        // its shape owns; they follow the paragraph as text, as Pages
        // exports them.
        if view.reference("toc_settings").is_some() {
            let storage = view
                .message("super")
                .and_then(|shape| shape.reference("owned_storage"))
                .and_then(|storage| self.graph.object(storage))?;
            let entries = self.nested_blocks(View::of(storage));
            self.following_blocks.extend(entries);
            return None;
        }
        None
    }

    /// `TSD.ImageArchive` with its attachment's placement.
    #[inline(never)]
    fn image(&mut self, image: View<'_>, attachment: View<'_>) -> Option<InlineImage> {
        let data = image.message("data")?.integer("identifier")? as u64;
        let media = self.media_for(data)?;
        let drawable = image.message("super");
        let size = drawable
            .and_then(|drawable| drawable.message("geometry"))
            .and_then(|geometry| geometry.message("size"))
            .or_else(|| image.message("originalSize"));
        let width = size.and_then(|size| size.float("width")).unwrap_or(0.0);
        let height = size.and_then(|size| size.float("height")).unwrap_or(0.0);
        let description = drawable
            .and_then(|drawable| drawable.string("accessibility_description"))
            .filter(|text| !text.is_empty())
            .map(str::to_string);
        // An image sits in the text line when its wrap type is inline (0), as
        // Pages decides; older files also mark inline attachments with NaN
        // offsets.
        let inline_wrap = drawable
            .and_then(|drawable| drawable.message("exterior_text_wrap"))
            .and_then(|wrap| wrap.integer("type"))
            == Some(0);
        let horizontal = attachment
            .float("h_offset")
            .filter(|value| value.is_finite() && !inline_wrap);
        let placement = match horizontal {
            Some(offset) => Placement::Floating {
                horizontal: Anchor {
                    from: match attachment.integer("h_offset_type").unwrap_or(0) {
                        2 => AnchorBase::Page,
                        _ => AnchorBase::Margin,
                    },
                    offset,
                },
                vertical: Anchor {
                    from: match attachment.integer("v_offset_type").unwrap_or(0) {
                        2 => AnchorBase::Page,
                        1 => AnchorBase::Margin,
                        _ => AnchorBase::Line,
                    },
                    offset: attachment
                        .float("v_offset")
                        .filter(|value| value.is_finite())
                        .unwrap_or(0.0),
                },
            },
            None => Placement::Inline,
        };
        Some(InlineImage {
            media,
            width,
            height,
            description,
            placement,
            crop: None,
        })
    }

    /// The media entry for a data identifier, read from `Data/` on first
    /// use.
    #[inline(never)]
    fn media_for(&mut self, data: u64) -> Option<MediaId> {
        if let Some(id) = self.media.get(&data) {
            return Some(*id);
        }
        if self.data_files.is_none() {
            self.asked_data_files = true;
            self.data_files = Some(self.read_data_files());
        }
        let file_name = self.data_files.as_ref()?.get(&data)?.clone();
        let path = format!("Data/{file_name}");
        let bytes = self.package.entries.iter().find_map(|entry| match entry {
            Entry::File { name, bytes } if *name == path => Some(bytes.to_vec()),
            _ => None,
        })?;
        let id = self.document.media.len();
        self.document.media.push(Media {
            name: file_name,
            path,
            bytes,
        });
        self.media.insert(data, id);
        Some(id)
    }

    /// Data identifier -> file name, from `TSP.PackageMetadata.datas`.
    #[inline(never)]
    fn read_data_files(&self) -> HashMap<u64, String> {
        let mut files = HashMap::new();
        for (_, message) in self.graph.objects_of_type(PACKAGE_METADATA) {
            for data in View::of(message).messages("datas") {
                let identifier = data.integer("identifier").unwrap_or(0) as u64;
                let name = data.string("file_name").unwrap_or("");
                if !name.is_empty() {
                    files.insert(identifier, name.to_string());
                }
            }
        }
        files
    }

    // ----- tables -----

    /// `TST.TableModelArchive` to a table: the grid from the tiles' cell
    /// storage, column widths and row heights from the header buckets,
    /// merged regions from the calculation engine.
    #[inline(never)]
    fn table(&mut self, model: u64) -> Option<Table> {
        let message = self.graph.object(model)?;
        let view = View::of(message);
        let row_count = view.integer("number_of_rows")?.clamp(0, 1 << 20) as usize;
        let column_count = view.integer("number_of_columns")?.clamp(0, 1 << 16) as usize;
        // Every cell is built up front, so the declared size is capped.
        let row_count = row_count.min(TABLE_CELLS / column_count.max(1));
        let header_rows = view.integer("number_of_header_rows").unwrap_or(0) as u32;
        let store = view.message("base_data_store")?;
        if row_count > 0
            && column_count > 0
            && let Some(stand_ins) = &mut self.stand_ins
        {
            let place = stand_ins.len().to_string();
            stand_ins.push(model);
            return Some(self.stand_in(&place));
        }
        let mut columns = vec![view.float("default_column_width").unwrap_or(100.0); column_count];
        if let Some(bucket) = store.reference("columnHeaders") {
            self.header_sizes(bucket, &mut columns);
        }
        let mut heights: Vec<f32> =
            vec![view.float("default_row_height").unwrap_or(0.0); row_count];
        if let Some(row_headers) = store.message("rowHeaders") {
            for bucket in row_headers.references("buckets") {
                self.header_sizes(bucket, &mut heights);
            }
        }
        let lists = TableLists {
            strings: self.data_list_strings(store.reference("stringTable")),
            rich_text: self
                .data_list_references(store.reference("rich_text_table"), "rich_text_payload"),
            styles: self.data_list_references(store.reference("styleTable"), "reference"),
            formats: HashMap::new(),
        };
        let header_text_style = view.reference("header_row_text_style");
        let body_text_style = view.reference("body_text_style");
        let header_fill = view
            .reference("header_row_style")
            .and_then(|style| self.cell_fill(style));
        let body_fill = view
            .reference("body_cell_style")
            .and_then(|style| self.cell_fill(style));
        // The cells' padding, from the body cell style: Word's cell margins.
        // A Pages row's size includes it; a Word row's height does too, but
        // Word adds the margins it states, so the height leaves them out.
        let padding = view.reference("body_cell_style").and_then(|style| {
            self.cell_property(style, |properties| {
                let padding = properties.message("padding")?;
                Some(crate::document::CellMargins {
                    top: padding.float("top").unwrap_or(0.0),
                    bottom: padding.float("bottom").unwrap_or(0.0),
                    left: padding.float("left").unwrap_or(0.0),
                    right: padding.float("right").unwrap_or(0.0),
                })
            })
        });
        let vertical_padding = padding.map_or(0.0, |padding| padding.top + padding.bottom);
        let mut rows: Vec<Row> = (0..row_count)
            .map(|row| Row {
                cells: (0..column_count)
                    .map(|_| Cell {
                        column_span: 1,
                        row_span: 1,
                        background: if (row as u32) < header_rows {
                            header_fill
                        } else {
                            body_fill
                        },
                        ..Cell::default()
                    })
                    .collect(),
                height: Some(heights[row] - vertical_padding).filter(|height| *height > 0.0),
            })
            .collect();
        if let Some(tiles) = store.message("tiles") {
            let tile_size = tiles.integer("tile_size").unwrap_or(256).max(1) as usize;
            for tile in tiles.messages("tiles") {
                let base = tile.integer("tileid").unwrap_or(0).max(0) as usize * tile_size;
                let Some(tile) = tile.reference("tile").and_then(|id| self.graph.object(id)) else {
                    continue;
                };
                for info in tile_rows(View::of(tile)) {
                    let row = base + info.index;
                    if row >= row_count {
                        continue;
                    }
                    self.tile_row(
                        &info,
                        &mut rows[row].cells,
                        &lists,
                        if (row as u32) < header_rows {
                            header_text_style
                        } else {
                            body_text_style
                        },
                    );
                }
            }
        }
        for region in self.table_merges(view) {
            apply_merge(&mut rows, region);
        }
        Some(Table {
            rows,
            header_rows,
            columns,
            borders: None,
            cell_margins: padding,
            alignment: None,
            indent: None,
        })
    }

    /// One tile row: the cells at the offsets that are not empty.
    #[inline(never)]
    fn tile_row(
        &mut self,
        info: &TileRow<'_>,
        cells: &mut [Cell],
        lists: &TableLists<'_>,
        default_text_style: Option<u64>,
    ) {
        let (offsets, buffer, wide) = (info.offsets, info.buffer, info.wide);
        for (column, cell) in cells.iter_mut().enumerate() {
            let Some(pair) = offsets.get(column * 2..column * 2 + 2) else {
                break;
            };
            let offset = u16::from_le_bytes([pair[0], pair[1]]);
            if offset == u16::MAX {
                continue;
            }
            let mut offset = usize::from(offset);
            if wide {
                offset *= 4;
            }
            let Some(record) = buffer.get(offset..).and_then(cell_record) else {
                continue;
            };
            record.leave_out(&mut self.document.left_out);
            self.fill_cell(cell, &record, lists, default_text_style);
        }
    }

    #[inline(never)]
    fn fill_cell(
        &mut self,
        cell: &mut Cell,
        record: &CellRecord,
        lists: &TableLists<'_>,
        default_text_style: Option<u64>,
    ) {
        // The cell's own style decides its fill (an empty one is none, over
        // the table's) and where its text sits.
        if let Some(style) = record
            .cell_style
            .and_then(|id| lists.styles.get(&id))
            .copied()
        {
            let (fill, vertical_alignment) = match self.cell_styles.get(&style) {
                Some(look) => *look,
                None => {
                    let fill = self.cell_fill_stated(style);
                    let look = (fill, self.cell_vertical_alignment(style));
                    self.cell_styles.insert(style, look);
                    look
                }
            };
            if let Some(fill) = fill {
                cell.background = fill;
            }
            cell.vertical_alignment = vertical_alignment;
        }
        let text = match record.kind {
            // Rich text: a storage of its own.
            9 => {
                let storage = record
                    .rich_text
                    .and_then(|id| lists.rich_text.get(&id))
                    .and_then(|payload| self.graph.object(*payload))
                    .and_then(|payload| View::of(payload).reference("storage"))
                    .and_then(|storage| self.graph.object(storage));
                if let Some(storage) = storage {
                    cell.blocks = self.nested_blocks(View::of(storage));
                }
                return;
            }
            _ => record_text(record, lists),
        };
        let Some(text) = text else {
            return;
        };
        let style_object = record
            .text_style
            .and_then(|id| lists.styles.get(&id))
            .copied()
            .or(default_text_style);
        let numeric = matches!(record.kind, 2 | 5 | 7 | 10);
        self.plain_cell(cell, &text, style_object, numeric);
    }

    /// What stands for a table that is read apart from the document: one
    /// cell of one plain paragraph, `place`.
    fn stand_in(&mut self, place: &str) -> Table {
        let span = self.document.push_text(place);
        let paragraph = Paragraph {
            runs: vec![Run {
                style: None,
                properties: None,
                link: None,
                revision: None,
                content: Inline::Text(span),
            }],
            ..Paragraph::default()
        };
        let cell = Cell {
            column_span: 1,
            row_span: 1,
            blocks: vec![Block::Paragraph(paragraph)],
            ..Cell::default()
        };
        Table {
            rows: vec![Row {
                cells: vec![cell],
                height: None,
            }],
            header_rows: 1,
            columns: vec![100.0],
            ..Table::default()
        }
    }

    /// A cell of plain text: one paragraph in the text style `style_object`
    /// (the cell's own, or its row's), a number or a date against the
    /// right edge.
    fn plain_cell(
        &mut self,
        cell: &mut Cell,
        text: &str,
        style_object: Option<u64>,
        numeric: bool,
    ) {
        let mut paragraph = Paragraph::default();
        if let Some(style_object) = style_object {
            let (style, properties, run) = self.resolve_paragraph_style(style_object);
            paragraph.style = style;
            paragraph.properties = properties;
            paragraph.run_properties = run;
        }
        // Pages sets numbers and dates against the right edge unless the
        // cell's style aligns them.
        if numeric {
            let mut properties = self.document.paragraph_properties(&paragraph);
            if properties.alignment.is_none() {
                properties.alignment = Some(Alignment::Right);
                paragraph.properties = self.document.intern_paragraph_properties(properties);
            }
        }
        let span = self.document.push_text(text);
        paragraph.runs = vec![Run {
            style: None,
            properties: None,
            link: None,
            revision: None,
            content: Inline::Text(span),
        }];
        cell.blocks = vec![Block::Paragraph(paragraph)];
    }

    /// The fill a `TST.CellStyleArchive` states, through its parents: `None`
    /// when none does, `Some(None)` for a stated empty fill.
    fn cell_fill_stated(&self, style: u64) -> Option<Option<Color>> {
        self.cell_property(style, |properties| {
            properties
                .message("cell_fill")
                .map(|fill| fill.message("color").and_then(color))
        })
    }

    /// Where a `TST.CellStyleArchive` sets its text: centre (1) or bottom (2);
    /// top otherwise.
    fn cell_vertical_alignment(&self, style: u64) -> Option<crate::document::VerticalAlignment> {
        match self.cell_property(style, |properties| properties.integer("vertical_alignment"))? {
            1 => Some(crate::document::VerticalAlignment::Center),
            2 => Some(crate::document::VerticalAlignment::Bottom),
            _ => None,
        }
    }

    /// The first value `read` finds in a cell style's properties, through its
    /// parents.
    fn cell_property<T>(&self, style: u64, read: impl Fn(View<'_>) -> Option<T>) -> Option<T> {
        let mut current = Some(style);
        for _ in 0..64 {
            let message = self.graph.object(current?)?;
            let view = View::of(message);
            if let Some(value) = view.message("cell_properties").and_then(&read) {
                return Some(value);
            }
            current = view.message("super").and_then(|s| s.reference("parent"));
        }
        None
    }

    /// The fill color of a `TST.CellStyleArchive`, through its parents.
    fn cell_fill(&self, style: u64) -> Option<Color> {
        let mut current = Some(style);
        let mut depth = 0;
        while let Some(identifier) = current {
            let message = self.graph.object(identifier)?;
            let view = View::of(message);
            let fill = view
                .message("cell_properties")
                .and_then(|properties| properties.message("cell_fill"));
            if let Some(fill) = fill {
                return fill.message("color").and_then(color);
            }
            current = view.message("super").and_then(|s| s.reference("parent"));
            depth += 1;
            if depth > 64 {
                break;
            }
        }
        None
    }

    /// Sizes from a `TST.HeaderStorageBucket`, by index.
    fn header_sizes(&self, bucket: u64, sizes: &mut [f32]) {
        let Some(message) = self.graph.object(bucket) else {
            return;
        };
        for header in View::of(message).messages("headers") {
            let index = header.integer("index").unwrap_or(-1);
            if index < 0 || index as usize >= sizes.len() {
                continue;
            }
            if let Some(size) = header.float("size") {
                sizes[index as usize] = size;
            }
        }
    }

    /// A `TST.TableDataList`'s entries, each handed to `each`: decoded, or,
    /// as a document or workbook reads them, kept as their bytes (a table's
    /// strings are four fields each, and a large table has millions) and
    /// decoded one at a time into a scratch tree.
    fn data_list_entries(&self, list: Option<u64>, each: &mut dyn FnMut(View<'_>)) {
        let Some(message) = list.and_then(|id| self.graph.object(id)) else {
            return;
        };
        let view = View::of(message);
        for entry in view.messages("entries") {
            each(entry);
        }
        let Some(schema) = super::schema::SCHEMA.message("TST.TableDataList.ListEntry") else {
            return;
        };
        let mut scratch = Tree::new(&super::schema::SCHEMA);
        for bytes in view.deferred_all("entries") {
            scratch.entries.clear();
            scratch.text.clear();
            if let Ok(first) = scratch.decode(bytes, Some(schema)) {
                each(View {
                    tree: &scratch,
                    first,
                });
            }
        }
    }

    /// Key -> string of a `TST.TableDataList`: entries kept encoded are
    /// read for their key and string alone, straight from their bytes (a
    /// workbook's strings are most of what it reads).
    #[inline(never)]
    fn data_list_strings(&self, list: Option<u64>) -> StringTable<'p> {
        let Some(message) = list.and_then(|id| self.graph.object(id)) else {
            return StringTable::default();
        };
        let view = View::of(message);
        let mut strings: Vec<(u32, &'p str)> = Vec::new();
        for entry in view.messages("entries") {
            if let Some(key) = entry.integer("key")
                && let Some(text) = entry.string("string")
            {
                strings.push((key as u32, text));
            }
        }
        let Some((key, string)) = list_entry_numbers("string", Kind::String) else {
            return StringTable::new(strings);
        };
        for bytes in view.deferred_all("entries") {
            if let Some((key, text)) = list_entry_pair(bytes, key, string)
                && let Ok(text) = std::str::from_utf8(text)
            {
                strings.push((key, text));
            }
        }
        StringTable::new(strings)
    }

    /// Key -> referenced object of a `TST.TableDataList`, for the field
    /// that holds the reference.
    #[inline(never)]
    fn data_list_references(&self, list: Option<u64>, field: &str) -> HashMap<u32, u64> {
        let mut references = HashMap::new();
        if let Some((key, reference)) = list_entry_numbers(field, Kind::Reference)
            && let Some(message) = list.and_then(|id| self.graph.object(id))
        {
            let view = View::of(message);
            for entry in view.messages("entries") {
                if let Some(key) = entry.integer("key")
                    && let Some(reference) = entry.reference(field)
                {
                    references.insert(key as u32, reference);
                }
            }
            for bytes in view.deferred_all("entries") {
                if let Some((key, held)) = list_entry_pair(bytes, key, reference)
                    && let Some(reference) = reference_identifier(held)
                {
                    references.insert(key, reference);
                }
            }
            return references;
        }
        self.data_list_entries(list, &mut |entry| {
            if let Some(key) = entry.integer("key")
                && let Some(reference) = entry.reference(field)
            {
                references.insert(key as u32, reference);
            }
        });
        references
    }

    /// A format table's formats by key.
    fn data_list_formats(
        &self,
        list: Option<u64>,
        customs: &HashMap<(u64, u64), CustomFormat>,
    ) -> HashMap<u32, std::rc::Rc<CellFormat>> {
        let mut formats = HashMap::new();
        self.data_list_entries(list, &mut |entry| {
            if let Some(key) = entry.integer("key")
                && let Some(format) = entry.message("format")
            {
                let format = format_of(format);
                let custom = format.custom_uid.and_then(|uid| customs.get(&uid)).cloned();
                formats.insert(key as u32, std::rc::Rc::new(CellFormat { format, custom }));
            }
        });
        formats
    }

    /// A table's merged regions (`model` its `TST.TableModelArchive`), from
    /// the first source that has any, in the order numbers-parser reads
    /// them: the merge owner's formulas (each a range, as a colon tract),
    /// the calculation engine's dependencies on the merge owner, and an
    /// older document's merge region map.
    #[inline(never)]
    fn table_merges(&mut self, model: View<'_>) -> Vec<Region> {
        let owner = model.message("merge_owner");
        let mut regions = Vec::new();
        let formulas = owner
            .and_then(|owner| owner.message("formula_store"))
            .map(|store| store.messages("formulas"))
            .unwrap_or_default();
        for formula in formulas {
            let Some(node) = formula
                .message("formula")
                .and_then(|formula| formula.message("AST_node_array"))
                .and_then(|array| array.messages("AST_node").into_iter().next())
            else {
                continue;
            };
            if node.integer("AST_node_type") != Some(COLON_TRACT_NODE) {
                continue;
            }
            let Some(tract) = node.message("AST_colon_tract") else {
                continue;
            };
            // The first and last row (or column); a range of one leaves
            // its end out.
            let span = |name: &str| {
                let range = tract.messages(name).into_iter().next()?;
                let begin = range.integer("range_begin")?.max(0) as usize;
                let end = range
                    .integer("range_end")
                    .map_or(begin, |end| end.max(0) as usize);
                (end >= begin).then(|| (begin, end - begin + 1))
            };
            if let (Some((row, rows)), Some((column, columns))) =
                (span("absolute_row"), span("absolute_column"))
            {
                regions.push(Region {
                    row,
                    column,
                    rows,
                    columns,
                });
            }
        }
        if !regions.is_empty() {
            return regions;
        }
        if let Some(owner) = owner
            .and_then(|owner| owner.message("owner_id"))
            .and_then(uuid)
        {
            regions = self.merge_regions(owner);
            if !regions.is_empty() {
                return regions;
            }
        }
        let map = model
            .message("base_data_store")
            .and_then(|store| store.reference("merge_region_map"))
            .and_then(|map| self.graph.object(map));
        let packed = |view: Option<View<'_>>| match view?.node("packedData")? {
            Node::Fixed32(value) => Some(u64::from(value)),
            Node::Uint(value) => Some(value),
            _ => None,
        };
        for range in map
            .map(|map| View::of(map).messages("cell_range"))
            .unwrap_or_default()
        {
            // Each packs the column in its high half and the row in its low.
            if let (Some(origin), Some(size)) = (
                packed(range.message("origin")),
                packed(range.message("size")),
            ) {
                regions.push(Region {
                    row: (origin & 0xFFFF) as usize,
                    column: (origin >> 16) as usize,
                    rows: (size & 0xFFFF) as usize,
                    columns: (size >> 16) as usize,
                });
            }
        }
        regions
    }

    /// The merged regions a merge owner records, from the calculation
    /// engine's dependency tracker, where the owner's range dependencies
    /// are the regions.
    fn merge_regions(&mut self, owner: [u64; 4]) -> Vec<Region> {
        if self.merges.is_none() {
            self.merges = Some(self.read_merges());
        }
        self.merges
            .as_ref()
            .and_then(|merges| merges.get(&owner))
            .cloned()
            .unwrap_or_default()
    }

    #[inline(never)]
    fn read_merges(&self) -> Merges {
        let mut merges = Merges::new();
        for (_, message) in self.graph.objects_of_type(CALCULATION_ENGINE) {
            for owner in engine_owners(View::of(message), &mut merges) {
                if let Some(owner) = self.graph.object(owner) {
                    merge_owner(View::of(owner), "formula_owner_uid", &mut merges);
                }
            }
        }
        merges
    }

    /// A footnote reference attachment: its storage becomes a note.
    #[inline(never)]
    fn footnote(&mut self, attachment: u64) -> Option<usize> {
        let message = self.graph.object(attachment)?;
        let storage = View::of(message).reference("contained_storage")?;
        let storage = self.graph.object(storage)?;
        // A note is its own storage; the body's running style must not
        // leak in or out.
        let mut blocks = self.nested_blocks(View::of(storage));
        // The note's text starts with the mark placeholder; drop it.
        if let Some(Block::Paragraph(first)) = blocks.first_mut()
            && let Some(run) = first.runs.first_mut()
            && let Inline::Text(span) = &mut run.content
        {
            let text = self.document.text(*span);
            let kept = text.trim_start_matches(ATTACHMENT).trim_start().len();
            span.start = span.end - kept as u32;
        }
        self.document.footnotes.push(Note { blocks });
        Some(self.document.footnotes.len() - 1)
    }

    fn run_formatting(
        &mut self,
        unit: usize,
        character_styles: &[Span],
    ) -> (Option<StyleId>, Option<Id>) {
        match self.cursors.character_style.at(character_styles, unit) {
            Some(object) => self.resolve_character_style(object),
            None => (None, None),
        }
    }

    // ----- styles -----

    /// Walks the variation chain of a paragraph style object: unnamed
    /// styles become direct properties, the first named one is the style.
    #[inline(never)]
    fn resolve_paragraph_style(
        &mut self,
        object: u64,
    ) -> (Option<StyleId>, Option<Id>, Option<Id>) {
        if let Some(index) = self.recent_styles[RECENT_PARAGRAPH].get(object) {
            return self.resolved_paragraphs[index];
        }
        if let Some(index) = self.resolved_paragraph.get(&object) {
            self.recent_styles[RECENT_PARAGRAPH].set(object, *index);
            return self.resolved_paragraphs[*index];
        }
        let (style, properties, run) = self.resolve_paragraph_chain(object);
        let resolved = (
            style,
            self.document.intern_paragraph_properties(properties),
            self.document.intern_run_properties(run),
        );
        self.resolved_paragraph
            .insert(object, self.resolved_paragraphs.len());
        self.resolved_paragraphs.push(resolved);
        resolved
    }

    #[inline(never)]
    fn resolve_paragraph_chain(
        &mut self,
        object: u64,
    ) -> (Option<StyleId>, ParagraphProperties, RunProperties) {
        let mut properties = ParagraphProperties::default();
        let mut run = RunProperties::default();
        let mut current = Some(object);
        let mut overrides: Vec<(ParagraphProperties, RunProperties)> = Vec::new();
        let mut named = None;
        while let Some(identifier) = current {
            let message = match self.graph.object(identifier) {
                Some(message) => message,
                None => break,
            };
            let view = paragraph_style_view(View::of(message));
            let name = view
                .message("super")
                .and_then(|s| s.string("name"))
                .unwrap_or("");
            if !name.is_empty() {
                named = Some(self.paragraph_style_id(identifier));
                break;
            }
            let paragraph = view
                .message("para_properties")
                .map(|properties| self.paragraph_properties_with_tabs(properties))
                .unwrap_or_default();
            let characters = view
                .message("char_properties")
                .map(|properties| self.run_properties(properties))
                .unwrap_or_default();
            overrides.push((paragraph, characters));
            current = view.message("super").and_then(|s| s.reference("parent"));
        }
        // Outermost first, so inner overrides win.
        for (paragraph, characters) in overrides.into_iter().rev() {
            properties.overlay(&paragraph);
            run.overlay(&characters);
        }
        (named, properties, run)
    }

    #[inline(never)]
    fn resolve_character_style(&mut self, object: u64) -> (Option<StyleId>, Option<Id>) {
        if let Some(index) = self.recent_styles[RECENT_CHARACTER].get(object) {
            return self.resolved_characters[index];
        }
        if let Some(index) = self.resolved_character.get(&object) {
            self.recent_styles[RECENT_CHARACTER].set(object, *index);
            return self.resolved_characters[*index];
        }
        let (style, run) = self.resolve_character_chain(object);
        let resolved = (style, self.document.intern_run_properties(run));
        self.resolved_character
            .insert(object, self.resolved_characters.len());
        self.resolved_characters.push(resolved);
        resolved
    }

    #[inline(never)]
    fn resolve_character_chain(&mut self, object: u64) -> (Option<StyleId>, RunProperties) {
        let mut run = RunProperties::default();
        let mut current = Some(object);
        let mut overrides: Vec<RunProperties> = Vec::new();
        let mut named = None;
        while let Some(identifier) = current {
            let message = match self.graph.object(identifier) {
                Some(message) => message,
                None => break,
            };
            let view = View::of(message);
            let name = view
                .message("super")
                .and_then(|s| s.string("name"))
                .unwrap_or("");
            // Pages' default character style is named "None": no style.
            if !name.is_empty() && name != "None" {
                named = Some(self.character_style_id(identifier));
                break;
            }
            overrides.push(
                view.message("char_properties")
                    .map(|properties| self.run_properties(properties))
                    .unwrap_or_default(),
            );
            current = view.message("super").and_then(|s| s.reference("parent"));
        }
        for characters in overrides.into_iter().rev() {
            run.overlay(&characters);
        }
        (named, run)
    }

    /// The model style for a named Pages paragraph style, created on
    /// first use with its parent chain.
    #[inline(never)]
    /// A style's paragraph properties with its tab stops.
    fn paragraph_properties_with_tabs(&mut self, view: View<'_>) -> ParagraphProperties {
        let mut properties = paragraph_properties(view);
        let tabs: Vec<crate::document::TabStop> = view
            .message("tabs")
            .map(|tabs| {
                tabs.messages("tabs")
                    .into_iter()
                    .filter_map(|tab| {
                        Some(crate::document::TabStop {
                            position: tab.float("position")?,
                            alignment: match tab.integer("alignment").unwrap_or(0) {
                                1 => crate::document::TabAlignment::Center,
                                2 => crate::document::TabAlignment::Right,
                                3 => crate::document::TabAlignment::Decimal,
                                _ => crate::document::TabAlignment::Left,
                            },
                            leader: tab
                                .string("leader")
                                .and_then(|leader| leader.chars().next())
                                .filter(|leader| !leader.is_whitespace()),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !tabs.is_empty() {
            properties.tabs = Some(self.document.intern_tabs(tabs));
        }
        properties
    }

    fn paragraph_style_id(&mut self, object: u64) -> StyleId {
        if let Some(id) = self.paragraph_styles.get(&object) {
            return *id;
        }
        let id = self.document.styles.paragraph.len();
        self.document
            .styles
            .paragraph
            .push(ParagraphStyle::default());
        self.paragraph_styles.insert(object, id);
        let mut style = ParagraphStyle::default();
        if let Some(message) = self.graph.object(object) {
            let view = paragraph_style_view(View::of(message));
            let meta = view.message("super");
            style.name = meta
                .and_then(|m| m.string("name"))
                .unwrap_or("")
                .to_string();
            style.paragraph = view
                .message("para_properties")
                .map(|properties| self.paragraph_properties_with_tabs(properties))
                .unwrap_or_default();
            style.run = view
                .message("char_properties")
                .map(|properties| self.run_properties(properties))
                .unwrap_or_default();
            if let Some(parent) = meta.and_then(|m| m.reference("parent")) {
                style.parent = Some(self.paragraph_style_id(parent));
            }
        }
        self.document.styles.paragraph[id] = style;
        id
    }

    #[inline(never)]
    fn character_style_id(&mut self, object: u64) -> StyleId {
        if let Some(id) = self.character_styles.get(&object) {
            return *id;
        }
        let id = self.document.styles.character.len();
        self.document
            .styles
            .character
            .push(CharacterStyle::default());
        self.character_styles.insert(object, id);
        let mut style = CharacterStyle::default();
        if let Some(message) = self.graph.object(object) {
            let view = View::of(message);
            let meta = view.message("super");
            style.name = meta
                .and_then(|m| m.string("name"))
                .unwrap_or("")
                .to_string();
            style.run = view
                .message("char_properties")
                .map(|properties| self.run_properties(properties))
                .unwrap_or_default();
            if let Some(parent) = meta.and_then(|m| m.reference("parent")) {
                style.parent = Some(self.character_style_id(parent));
            }
        }
        self.document.styles.character[id] = style;
        id
    }

    /// The list style, unless it is the "no list" style.
    #[inline(never)]
    fn resolve_list_style(&mut self, object: u64) -> Option<StyleId> {
        // Held as the style plus one, zero for an object that is no list.
        if let Some(code) = self.recent_styles[RECENT_LIST].get(object) {
            return code.checked_sub(1);
        }
        if let Some(id) = self.list_styles.get(&object) {
            self.recent_styles[RECENT_LIST].set(object, id.map_or(0, |id| id + 1));
            return *id;
        }
        let message = self.graph.object(object)?;
        let view = View::of(message);
        let label_types = view.integers("label_types");
        let is_list = label_types.iter().any(|kind| *kind != 0);
        if !is_list {
            self.list_styles.insert(object, None);
            return None;
        }
        let name = view
            .message("super")
            .and_then(|m| m.string("name"))
            .unwrap_or("")
            .to_string();
        let number_types = view.integers("number_types");
        let strings = view.strings("strings");
        let indents = view.floats("indents");
        let text_indents = view.floats("text_indents");
        let tiered: Vec<bool> = view
            .entries("tiered_numbers")
            .map(|node| matches!(node, Node::Bool(true)))
            .collect();
        let mut levels = Vec::new();
        for (level, kind) in label_types.iter().enumerate() {
            let label = match kind {
                2 => ListLabel::Text(strings.get(level).map_or("\u{2022}", |s| s).to_string()),
                3 => ListLabel::Number(number_format(
                    number_types.get(level).copied().unwrap_or(0),
                    tiered.get(level).copied().unwrap_or(false),
                )),
                _ => ListLabel::None,
            };
            // `indents` places the label; `text_indents` is the gap from the
            // label to the text, in ems of the body text.
            let label_indent = indents.get(level).copied().unwrap_or(0.0);
            let gap = text_indents.get(level).copied().unwrap_or(0.0) * LIST_EM;
            levels.push(ListLevel {
                label,
                indent: label_indent + gap,
                label_indent,
            });
        }
        let id = self.document.styles.list.len();
        self.document.styles.list.push(ListStyle { name, levels });
        self.list_styles.insert(object, Some(id));
        Some(id)
    }
}

/// Converts `TSWP.ParagraphStylePropertiesArchive`.
fn paragraph_properties(view: View<'_>) -> ParagraphProperties {
    ParagraphProperties {
        alignment: view.integer("alignment").and_then(|value| match value {
            0 => Some(Alignment::Left),
            1 => Some(Alignment::Right),
            2 => Some(Alignment::Center),
            3 => Some(Alignment::Justify),
            _ => None, // 4 is "natural": the language's default
        }),
        first_line_indent: view.float("first_line_indent"),
        left_indent: view.float("left_indent"),
        right_indent: view.float("right_indent"),
        space_before: view.float("space_before"),
        space_after: view.float("space_after"),
        line_spacing: view.message("line_spacing").and_then(|spacing| {
            let amount = spacing.float("amount")?;
            Some(match spacing.integer("mode").unwrap_or(0) {
                1 => LineSpacing::Minimum(amount),
                2 => LineSpacing::Exact(amount),
                _ => LineSpacing::Relative(amount),
            })
        }),
        keep_with_next: view.boolean("keep_with_next"),
        keep_lines_together: view.boolean("keep_lines_together"),
        widow_control: view.boolean("widow_control"),
        // Pages stores "no outline level" as -1 in a uint32 field.
        outline_level: view
            .integer("outline_level")
            .filter(|level| (0..=8).contains(level))
            .map(|level| level as u8),
        background: view.message("fill").and_then(color),
        contextual_spacing: None,
        border: None,
        tabs: None,
        page_break_before: view.boolean("page_break_before"),
    }
}

impl Reader<'_> {
    /// Converts `TSWP.CharacterStylePropertiesArchive`, interning the font
    /// and language names.
    #[inline(never)]
    fn run_properties(&mut self, view: View<'_>) -> RunProperties {
        RunProperties {
            // A font the document asked for but the Mac lacked is kept
            // beside the substitute; the request is what the document means.
            font: view
                .string("compatibility_font_name")
                .or_else(|| view.string("font_name"))
                .map(|name| self.document.intern_string(name)),
            size: view.float("font_size"),
            bold: view.boolean("bold"),
            italic: view.boolean("italic"),
            underline: view.integer("underline").map(|value| value != 0),
            strike: view.integer("strikethru").map(|value| value != 0),
            color: view.message("font_color").and_then(color),
            highlight: view.message("background_color").and_then(color),
            baseline: view.integer("superscript").and_then(|value| match value {
                1 => Some(Baseline::Superscript),
                2 => Some(Baseline::Subscript),
                _ => None,
            }),
            caps: view
                .integer("capitalization")
                .and_then(|value| match value {
                    1 => Some(Caps::All),
                    2 => Some(Caps::Small),
                    _ => None,
                }),
            language: view
                .string("language")
                .map(|language| self.document.intern_string(language)),
            hidden: None,
            shift: view.float("baseline_shift").filter(|shift| *shift != 0.0),
            letter_spacing: None,
            width_scale: None,
        }
    }
}

/// The paragraph style inside a style object: a table of contents entry
/// style wraps one, so its `super` is the paragraph style rather than
/// the style's own name and parent.
fn paragraph_style_view(view: View<'_>) -> View<'_> {
    match view.message("super") {
        Some(base) if base.message("super").is_some() => base,
        _ => view,
    }
}

/// Merge owner -> merged regions, from the calculation engine.
type Merges = HashMap<[u64; 4], Vec<Region>>;

/// The regions a formula owner's range dependencies give, added under
/// the owner's identifier (field `id_field`).
fn merge_owner(owner: View<'_>, id_field: &str, merges: &mut Merges) {
    let Some(id) = owner.message(id_field).and_then(uuid) else {
        return;
    };
    let Some(dependencies) = owner.message("range_dependencies") else {
        return;
    };
    for dependency in dependencies.messages("back_dependency") {
        let range = dependency
            .message("internal_range_reference")
            .and_then(|reference| reference.message("range"));
        let Some(range) = range else {
            continue;
        };
        let left = range.integer("top_left_column").unwrap_or(0).max(0) as usize;
        let top = range.integer("top_left_row").unwrap_or(0).max(0) as usize;
        let right = range.integer("bottom_right_column").unwrap_or(0).max(0) as usize;
        let bottom = range.integer("bottom_right_row").unwrap_or(0).max(0) as usize;
        if right < left || bottom < top {
            continue;
        }
        merges.entry(id).or_default().push(Region {
            row: top,
            column: left,
            rows: bottom - top + 1,
            columns: right - left + 1,
        });
    }
}

/// The merged regions of the owners a calculation engine holds itself
/// (decoded, or kept as their bytes by a reader that takes the engine
/// in pieces), and the formula owner objects it names, whose regions
/// follow in that order.
fn engine_owners(engine: View<'_>, merges: &mut Merges) -> Vec<u64> {
    let Some(tracker) = engine.message("dependency_tracker") else {
        return Vec::new();
    };
    for owner in tracker.messages("formula_owner_info") {
        merge_owner(owner, "formula_owner_id", merges);
    }
    if let Some(schema) = super::schema::SCHEMA.message("TSCE.FormulaOwnerInfoArchive") {
        let mut scratch = Tree::new(&super::schema::SCHEMA);
        for bytes in tracker.deferred_all("formula_owner_info") {
            scratch.clear();
            if let Ok(first) = scratch.decode(bytes, Some(schema)) {
                let owner = View {
                    tree: &scratch,
                    first,
                };
                merge_owner(owner, "formula_owner_id", merges);
            }
        }
    }
    tracker.references("formula_owner_dependencies")
}

/// Marks the cells a merged region covers and sizes its origin.
fn apply_merge(rows: &mut [Row], region: Region) {
    let last_row = region.row + region.rows - 1;
    let last_column = region.column + region.columns - 1;
    if region.rows == 0 || region.columns == 0 || last_row >= rows.len() {
        return;
    }
    if rows[region.row].cells.len() <= last_column {
        return;
    }
    for (row, grid_row) in rows.iter_mut().enumerate() {
        if row < region.row || row > last_row {
            continue;
        }
        for (column, cell) in grid_row.cells.iter_mut().enumerate() {
            if column < region.column || column > last_column {
                continue;
            }
            if row == region.row && column == region.column {
                cell.column_span = region.columns as u32;
                cell.row_span = region.rows as u32;
            } else if column == region.column {
                cell.merge = Merge::Above;
                cell.column_span = region.columns as u32;
                cell.blocks.clear();
            } else {
                cell.merge = Merge::Left;
                cell.blocks.clear();
            }
        }
    }
}

/// `TSP.CFUUIDArchive` as four words.
fn uuid(view: View<'_>) -> Option<[u64; 4]> {
    Some([
        view.integer("uuid_w0")? as u64,
        view.integer("uuid_w1")? as u64,
        view.integer("uuid_w2")? as u64,
        view.integer("uuid_w3")? as u64,
    ])
}

/// The page of `TP.DocumentArchive`.
fn page_setup(root: View<'_>) -> PageSetup {
    let default = PageSetup::default();
    PageSetup {
        width: root.float("page_width").unwrap_or(default.width),
        height: root.float("page_height").unwrap_or(default.height),
        margin_top: root.float("top_margin").unwrap_or(default.margin_top),
        margin_bottom: root.float("bottom_margin").unwrap_or(default.margin_bottom),
        margin_left: root.float("left_margin").unwrap_or(default.margin_left),
        margin_right: root.float("right_margin").unwrap_or(default.margin_right),
        header_distance: root
            .float("header_margin")
            .unwrap_or(default.header_distance),
        footer_distance: root
            .float("footer_margin")
            .unwrap_or(default.footer_distance),
        page_number_start: None,
    }
}

/// A cell's number the short way: integers without a fraction, others
/// with the digits that round-trip.
fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else if value != 0.0 && !(1e-7..1e21).contains(&value.abs()) {
        // Scientific notation far from 1, as `decimal128_text` writes it.
        let text = format!("{value:E}");
        match text.split_once('E') {
            Some((mantissa, power)) if !power.starts_with('-') => format!("{mantissa}E+{power}"),
            _ => text,
        }
    } else {
        format!("{value}")
    }
}

/// A cell's date from seconds since 2001-01-01, as `YYYY-MM-DD`, with the
/// time when it has one.
fn format_date(seconds: f64) -> String {
    let total = seconds.floor() as i64;
    let days = total.div_euclid(86_400) + 730_791; // days from 0000-03-01 to 2001-01-01
    let seconds_of_day = total.rem_euclid(86_400);
    // Civil date from a day count (Howard Hinnant's algorithm).
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let mut text = format!("{year:04}-{month:02}-{day:02}");
    if seconds_of_day != 0 {
        let _ = std::fmt::Write::write_fmt(
            &mut text,
            format_args!(
                " {:02}:{:02}",
                seconds_of_day / 3600,
                seconds_of_day % 3600 / 60
            ),
        );
    }
    text
}

/// A cell's date from seconds since 2001-01-01 as ISO 8601, `YYYY-MM-DD`
/// or, with a time, `YYYY-MM-DDTHH:MM:SS`: the forms the Excel reader
/// writes, for a workbook's cells.
fn format_iso_datetime(seconds: f64) -> String {
    let total = seconds.floor() as i64;
    let of_day = total.rem_euclid(86_400);
    let date = format_date(seconds);
    let mut text = date.split(' ').next().unwrap_or_default().to_string();
    if of_day != 0 {
        let _ = std::fmt::Write::write_fmt(
            &mut text,
            format_args!(
                "T{:02}:{:02}:{:02}",
                of_day / 3600,
                of_day % 3600 / 60,
                of_day % 60
            ),
        );
    }
    text
}

/// Seconds since 2001-01-01 as an ISO 8601 UTC timestamp.
fn format_timestamp(seconds: f64) -> String {
    let total = seconds.floor() as i64;
    let date = format_date((total.div_euclid(86_400) * 86_400) as f64);
    let seconds_of_day = total.rem_euclid(86_400);
    format!(
        "{date}T{:02}:{:02}:{:02}Z",
        seconds_of_day / 3600,
        seconds_of_day % 3600 / 60,
        seconds_of_day % 60
    )
}

/// A cell's duration in seconds as weeks, days, hours, minutes, seconds,
/// the zero parts left out.
fn format_duration(seconds: f64) -> String {
    let mut remaining = seconds.round() as i64;
    let mut parts = Vec::new();
    for (unit, size) in [
        ("w", 604_800),
        ("d", 86_400),
        ("h", 3600),
        ("m", 60),
        ("s", 1),
    ] {
        let count = remaining / size;
        if count != 0 {
            parts.push(format!("{count}{unit}"));
            remaining -= count * size;
        }
    }
    if parts.is_empty() {
        "0s".to_string()
    } else {
        parts.join(" ")
    }
}

/// `TSP.Color` with an RGB model to sRGB bytes.
fn color(view: View<'_>) -> Option<Color> {
    let channel =
        |name: &str| (view.float(name).unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(Color {
        red: channel("r"),
        green: channel("g"),
        blue: channel("b"),
    })
}

/// `TSWP.ListStyleArchive.NumberType` to a format.
fn number_format(number_type: i64, tiered: bool) -> NumberFormat {
    let kind = match number_type {
        3..=5 => NumberKind::UpperRoman,
        6..=8 => NumberKind::LowerRoman,
        9..=11 => NumberKind::UpperLetter,
        12..=14 => NumberKind::LowerLetter,
        _ => NumberKind::Decimal,
    };
    let pattern = match number_type % 3 {
        1 => "(%1)",
        2 => "%1)",
        _ => "%1.",
    };
    NumberFormat {
        kind,
        pattern: pattern.to_string(),
        tiered,
    }
}

/// The em a list's label-to-text gap is measured in: Pages' body text size.
const LIST_EM: f32 = 11.0;

/// A Pages chart's data (`TSCH.ChartArchive` "unity" and its grid): each
/// grid row is a series over the column names, unless the chart takes its
/// series by column.
fn chart_from_grid(unity: View<'_>, grid: View<'_>) -> crate::document::Chart {
    use crate::document::{Chart, ChartKind, ChartSeries};
    let rows: Vec<String> = grid
        .strings("row_name")
        .iter()
        .map(|name| name.to_string())
        .collect();
    let columns: Vec<String> = grid
        .strings("column_name")
        .iter()
        .map(|name| name.to_string())
        .collect();
    let values: Vec<Vec<Option<f64>>> = grid
        .messages("grid_row")
        .into_iter()
        .map(|row| {
            row.messages("value")
                .into_iter()
                .map(|value| value.double("numeric_value"))
                .collect()
        })
        .collect();
    let by_column = unity.integer("series_direction") == Some(2);
    let (names, categories) = if by_column {
        (columns, rows)
    } else {
        (rows, columns)
    };
    let series = names
        .into_iter()
        .enumerate()
        .map(|(index, name)| ChartSeries {
            name,
            values: (0..categories.len())
                .map(|at| {
                    let (row, column) = if by_column { (at, index) } else { (index, at) };
                    values
                        .get(row)
                        .and_then(|row: &Vec<Option<f64>>| row.get(column))
                        .copied()
                        .flatten()
                })
                .collect(),
        })
        .collect();
    let kind = match unity.integer("chart_type").unwrap_or(1) {
        2 => ChartKind::Bar,
        3 => ChartKind::Line,
        4 => ChartKind::Area,
        5 => ChartKind::Pie,
        6 => ChartKind::Scatter,
        _ => ChartKind::Column,
    };
    Chart {
        kind,
        categories,
        series,
    }
}

/// Seconds since 2001-01-01 UTC (Pages' epoch) as ISO 8601.
fn iso_from_2001(seconds: f64) -> String {
    let total = seconds.round() as i64 + 11_323 * 86_400;
    let days = total.div_euclid(86_400);
    let rest = total.rem_euclid(86_400);
    // The civil date from days since 1970 (Howard Hinnant's algorithm).
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

// ----- Numbers -----

/// A Numbers sheet: its name and its tables, in order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkbookSheet {
    pub name: String,
    pub tables: Vec<WorkbookTable>,
    /// What lies on the sheet beside its tables, until one of them is read.
    beside: LeftOut,
}

/// A Numbers table: its name and its size (as Numbers shows it).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkbookTable {
    pub name: String,
    pub rows: usize,
    pub columns: usize,
    model: u64,
    /// A pivot table's layout, which places its stored cells and its
    /// summary's (the grand totals) as Numbers shows them.
    view: Option<std::rc::Rc<TableLayout>>,
}

/// A table laid out by its view (`TST.TableInfoArchive`
/// `view_column_row_uids`), which orders every row and column by its uid:
/// the model's stored grid and the summary model's (`data_store`) each map
/// a uid to their own row or column (`TST.ColumnRowUIDMapArchive`).
#[derive(Debug, PartialEq)]
struct TableLayout {
    /// The stored grid's rows and columns.
    base: (usize, usize),
    /// The summary model, and its grid's rows and columns.
    summary: u64,
    summary_size: (usize, usize),
    /// Per view row, its row in the stored grid and in the summary's.
    rows: Vec<(Option<usize>, Option<usize>)>,
    /// Per view column, likewise.
    columns: Vec<(Option<usize>, Option<usize>)>,
    /// Per view row, the category it heads, when it is a category's row
    /// (a group of a categorised table, no stored row of its own).
    groups: Vec<Option<Group>>,
    /// Per category level, the stored column it groups by.
    group_columns: Vec<Option<usize>>,
}

/// A categorised table's categories, by their uid.
type GroupsByUid = HashMap<(u64, u64), Group>;

/// A category of a categorised table: its level (0 the outermost) and the
/// value its rows share.
#[derive(Debug, Clone, PartialEq)]
struct Group {
    level: usize,
    value: GroupValue,
}

#[derive(Debug, Clone, PartialEq)]
enum GroupValue {
    Text(String),
    Number(f64, Format),
    /// Seconds since 2001 and the pattern the grouping shows (`yyyy`,
    /// `LLLL yyyy`, `yyyy-QQQ`, `EEEE`).
    Date(f64, String),
    Boolean(bool),
}

impl Group {
    /// The category's label, as Numbers shows it: a boolean grouping is
    /// named by its column (`Is “Edible”`, `Not “Edible”`).
    fn label(&self, column: &str) -> String {
        match &self.value {
            GroupValue::Text(text) => text.clone(),
            GroupValue::Number(value, format) => cell_format::number(*value, None, format, None),
            GroupValue::Date(seconds, pattern) => cell_format::date(*seconds, pattern, false),
            GroupValue::Boolean(true) => format!("Is \u{201c}{column}\u{201d}"),
            GroupValue::Boolean(false) => format!("Not \u{201c}{column}\u{201d}"),
        }
    }
}

/// A `TST.ColumnRowUIDMapArchive`: each uid's index, and the uids in
/// index order, of the rows and of the columns.
struct UidMap {
    row_index: HashMap<(u64, u64), usize>,
    column_index: HashMap<(u64, u64), usize>,
    rows: Vec<(u64, u64)>,
    columns: Vec<(u64, u64)>,
}

impl UidMap {
    fn of(view: View<'_>) -> UidMap {
        let side = |uids: &str, index_for: &str, for_index: &str| {
            let sorted: Vec<(u64, u64)> =
                view.messages(uids).into_iter().filter_map(uid_of).collect();
            let index: HashMap<(u64, u64), usize> = sorted
                .iter()
                .zip(view.integers(index_for))
                .map(|(uid, index)| (*uid, index.max(0) as usize))
                .collect();
            let ordered: Vec<(u64, u64)> = view
                .integers(for_index)
                .into_iter()
                .filter_map(|at| sorted.get(at.max(0) as usize).copied())
                .collect();
            (index, ordered)
        };
        let (row_index, rows) = side("sorted_row_uids", "row_index_for_uid", "row_uid_for_index");
        let (column_index, columns) = side(
            "sorted_column_uids",
            "column_index_for_uid",
            "column_uid_for_index",
        );
        UidMap {
            row_index,
            column_index,
            rows,
            columns,
        }
    }
}

/// `TN.DocumentArchive` and `TN.SheetArchive`: Numbers' own types, which
/// the Pages registry leaves out, so they are read by field number.
const NUMBERS_DOCUMENT: u32 = 1;
const NUMBERS_SHEET: u32 = 2;
const TABLE_INFO: u32 = 6000;
/// `TST.GroupByArchive`: a table's categories.
const GROUP_BY: u32 = 6373;

/// A Numbers document's sheets and tables, in the order the document
/// lists them, with each table's cells read on request a tile at a time
/// (a tile is 256 rows), so a table is never held whole. Cells come from
/// the same records Pages tables are read from.
pub struct WorkbookReader<'p> {
    reader: Reader<'p>,
    sheets: Vec<WorkbookSheet>,
    /// The document's custom formats by their list uuid.
    customs: HashMap<(u64, u64), CustomFormat>,
}

/// A cell's format: the format the cell names and, when that stands for a
/// custom format, the custom format.
#[derive(Debug, Clone, PartialEq)]
pub struct CellFormat {
    pub format: Format,
    pub custom: Option<CustomFormat>,
}

/// A cell's value by type.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum CellValue {
    #[default]
    Empty,
    Text,
    Number(f64),
    Boolean(bool),
    /// Seconds since 2001-01-01.
    Date(f64),
    /// Seconds.
    Duration(f64),
}

/// A workbook cell: its text as Numbers shows it, its value, and the
/// format the text came from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkbookCell {
    pub text: String,
    pub value: CellValue,
    pub format: Option<std::rc::Rc<CellFormat>>,
}

/// `TSK.CustomFormatListArchive`: the document's custom formats.
const CUSTOM_FORMAT_LIST: u32 = 222;

impl<'p> WorkbookReader<'p> {
    pub fn new(package: &'p Package) -> WorkbookReader<'p> {
        let reader = Reader::new(package);
        let mut sheets = Vec::new();
        let root = reader
            .graph
            .objects_of_type(NUMBERS_DOCUMENT)
            .into_iter()
            .next()
            .map(|(_, root)| root);
        let sheet_ids: Vec<u64> = root
            .map(|root| {
                View::of(root)
                    .raw_bytes(1)
                    .filter_map(raw_reference)
                    .collect()
            })
            .unwrap_or_default();
        for sheet_id in sheet_ids {
            if reader.graph.object_type(sheet_id) != Some(NUMBERS_SHEET) {
                continue;
            }
            let Some(sheet) = reader.graph.object(sheet_id) else {
                continue;
            };
            let view = View::of(sheet);
            let name = view
                .raw_bytes(1)
                .next()
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .unwrap_or_default();
            let mut models = Vec::new();
            let mut beside = LeftOut::default();
            for drawable in view.raw_bytes(2).filter_map(raw_reference) {
                reader.count_drawable(drawable, &mut beside, 0);
                reader.collect_table_models(drawable, &mut models, 0);
            }
            let tables = models
                .into_iter()
                .filter_map(|(info, model)| {
                    let view = View::of(reader.graph.object(model)?);
                    let rows = view.integer("number_of_rows")?.clamp(0, 1 << 20) as usize;
                    let columns = view.integer("number_of_columns")?.clamp(0, 1 << 16) as usize;
                    // Every row is emitted, empty ones too: the declared
                    // size is capped as a sheet's (`ods::reader`'s cap).
                    let rows = rows.min(SHEET_CELLS / columns.max(1));
                    let layout = reader.pivot_layout(info, view, (rows, columns));
                    Some(WorkbookTable {
                        name: view.string("table_name").unwrap_or_default().to_string(),
                        rows: layout.as_ref().map_or(rows, |layout| layout.rows.len()),
                        columns: layout
                            .as_ref()
                            .map_or(columns, |layout| layout.columns.len()),
                        model,
                        view: layout.map(std::rc::Rc::new),
                    })
                })
                .collect();
            sheets.push(WorkbookSheet {
                name,
                tables,
                beside,
            });
        }
        let mut customs = HashMap::new();
        for (_, list) in reader.graph.objects_of_type(CUSTOM_FORMAT_LIST) {
            let list = View::of(list);
            for (uid, custom) in list
                .messages("uuids")
                .into_iter()
                .zip(list.messages("custom_formats"))
            {
                let Some(uid) = uid_of(uid) else {
                    continue;
                };
                let Some(default) = custom.message("default_format") else {
                    continue;
                };
                let conditions = custom
                    .messages("conditions")
                    .into_iter()
                    .filter_map(|condition| {
                        Some(cell_format::Condition {
                            kind: condition.integer("condition_type").unwrap_or(-1) as u32,
                            value: condition
                                .double("condition_value_dbl")
                                .or_else(|| condition.float("condition_value").map(f64::from))
                                .unwrap_or(0.0),
                            format: format_of(condition.message("condition_format")?),
                        })
                    })
                    .collect();
                customs.insert(
                    uid,
                    CustomFormat {
                        format: format_of(default),
                        conditions,
                    },
                );
            }
        }
        WorkbookReader {
            reader,
            sheets,
            customs,
        }
    }

    pub fn sheets(&self) -> &[WorkbookSheet] {
        &self.sheets
    }

    /// What the tables read so far, and the sheets they are on, hold
    /// beside the values of their cells.
    pub fn left_out(&self) -> &LeftOut {
        &self.reader.document.left_out
    }

    /// A table's merged ranges as (row, column, rows, columns) from 0,
    /// from the calculation engine: none when the package was read without
    /// it (`Scope::Workbook` skips it).
    pub fn merges(&mut self, sheet: usize, table: usize) -> Vec<(usize, usize, usize, usize)> {
        let Some((model, size)) = self
            .sheets
            .get(sheet)
            .and_then(|sheet| sheet.tables.get(table))
            .filter(|table| table.view.is_none())
            .map(|table| (table.model, (table.rows, table.columns)))
        else {
            return Vec::new();
        };
        let Some(message) = self.reader.graph.object(model) else {
            return Vec::new();
        };
        self.reader
            .table_merges(View::of(message))
            .into_iter()
            // Regions past the table's edges are left alone, as `rows`
            // leaves them.
            .filter(|region| {
                region.rows > 0
                    && region.columns > 0
                    && region.row + region.rows <= size.0
                    && region.column + region.columns <= size.1
            })
            .map(|region| (region.row, region.column, region.rows, region.columns))
            .collect()
    }

    /// Every row of a table on its full grid, in order: each cell as it
    /// reads, empty rows and cells empty, merged-over cells empty.
    pub fn rows(
        &mut self,
        sheet: usize,
        table: usize,
        each: &mut dyn FnMut(&[WorkbookCell]) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let Some(sheet) = self.sheets.get_mut(sheet) else {
            return Ok(());
        };
        let beside = std::mem::take(&mut sheet.beside);
        self.reader.document.left_out.add_all(&beside);
        let Some(table) = sheet.tables.get(table).cloned() else {
            return Ok(());
        };
        let Some(layout) = table.view.as_deref() else {
            return self.store_rows(table.model, true, table.rows, table.columns, each);
        };
        // A pivot table as Numbers shows it: its stored cells and its
        // summary's (the grand totals), each placed by its row and column
        // in the view. The stores are read whole; a pivot is a summary.
        let mut base: Vec<Vec<WorkbookCell>> = Vec::new();
        self.store_rows(
            table.model,
            true,
            layout.base.0,
            layout.base.1,
            &mut |cells| {
                base.push(cells.to_vec());
                Ok(())
            },
        )?;
        let mut summary: Vec<Vec<WorkbookCell>> = Vec::new();
        self.store_rows(
            layout.summary,
            false,
            layout.summary_size.0,
            layout.summary_size.1,
            &mut |cells| {
                summary.push(cells.to_vec());
                Ok(())
            },
        )?;
        let at = |grid: &[Vec<WorkbookCell>], row: Option<usize>, column: Option<usize>| {
            grid.get(row?)?
                .get(column?)
                .filter(|cell| !matches!(cell.value, CellValue::Empty) || !cell.text.is_empty())
                .cloned()
        };
        // A category's label goes in the view's own column (one with no
        // stored column), where Numbers shows it; a boolean grouping is
        // named by its column's header.
        let label_column = layout
            .columns
            .iter()
            .position(|(base_column, summary_column)| {
                base_column.is_none() && summary_column.is_none()
            })
            .or_else(|| {
                layout
                    .columns
                    .iter()
                    .position(|(base_column, _)| base_column.is_none())
            });
        let mut row = Vec::with_capacity(layout.columns.len());
        for (index, &(base_row, summary_row)) in layout.rows.iter().enumerate() {
            row.clear();
            for &(base_column, summary_column) in &layout.columns {
                row.push(
                    at(&summary, summary_row, summary_column)
                        .or_else(|| at(&base, base_row, base_column))
                        .unwrap_or_default(),
                );
            }
            if let (Some(group), Some(column)) = (
                layout.groups.get(index).and_then(Option::as_ref),
                label_column,
            ) {
                let header = layout
                    .group_columns
                    .get(group.level)
                    .copied()
                    .flatten()
                    .and_then(|column| base.first()?.get(column))
                    .map(|cell| cell.text.as_str())
                    .unwrap_or_default();
                row[column] = WorkbookCell {
                    text: group.label(header),
                    value: CellValue::Text,
                    format: None,
                };
            }
            each(&row)?;
        }
        Ok(())
    }

    /// The rows of a table's data store, tile by tile: the model's
    /// (`base_data_store`, its merges applied) or a summary model's
    /// (`data_store`), on a grid of `rows` by `columns`.
    fn store_rows(
        &mut self,
        object: u64,
        base: bool,
        rows: usize,
        columns: usize,
        each: &mut dyn FnMut(&[WorkbookCell]) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let reader = &mut self.reader;
        let Some(message) = reader.graph.object(object) else {
            return Ok(());
        };
        let view = View::of(message);
        let Some(store) = view.message(if base {
            "base_data_store"
        } else {
            "data_store"
        }) else {
            return Ok(());
        };
        let lists = TableLists {
            strings: reader.data_list_strings(store.reference("stringTable")),
            rich_text: reader
                .data_list_references(store.reference("rich_text_table"), "rich_text_payload"),
            styles: HashMap::new(),
            formats: reader.data_list_formats(store.reference("format_table"), &self.customs),
        };
        let merges: Vec<Region> = if base {
            reader.table_merges(view)
        } else {
            Vec::new()
        };
        let merges: Vec<Region> = merges
            .into_iter()
            // Regions past the table's edges are left alone, as
            // `apply_merge` leaves them.
            .filter(|region| {
                region.rows > 0
                    && region.columns > 0
                    && region.row + region.rows <= rows
                    && region.column + region.columns <= columns
            })
            .collect();
        let mut tiles: Vec<(usize, u64)> = Vec::new();
        let mut tile_size = 256;
        if let Some(storage) = store.message("tiles") {
            tile_size = storage.integer("tile_size").unwrap_or(256).max(1) as usize;
            for tile in storage.messages("tiles") {
                let base = tile.integer("tileid").unwrap_or(0).max(0) as usize * tile_size;
                if let Some(id) = tile.reference("tile") {
                    tiles.push((base, id));
                }
            }
        }
        crate::order::sort(&mut tiles);
        let empty = vec![WorkbookCell::default(); columns];
        let mut next = 0;
        let mut block: Vec<Vec<WorkbookCell>> = Vec::new();
        for (base, tile) in tiles {
            if base < next || base >= rows {
                continue;
            }
            while next < base {
                each(&empty)?;
                next += 1;
            }
            let Some(tile) = reader.graph.object(tile) else {
                continue;
            };
            // Numbers fills a tile with at most `tile_size` rows; other
            // writers (Sublime's Pages writer among them) put a whole table
            // in one tile, so the block spans the rows the tile holds.
            let infos = tile_rows(View::of(tile));
            let held = infos.iter().map(|info| info.index + 1).max().unwrap_or(0);
            let height = tile_size.max(held).min(rows - base);
            block.clear();
            block.resize(height, empty.clone());
            for info in infos {
                if let Some(cells) = block.get_mut(info.index) {
                    reader.tile_row_cells(&info, cells, &lists);
                }
            }
            for region in &merges {
                for (offset, cells) in block.iter_mut().enumerate() {
                    let row = base + offset;
                    if row < region.row || row >= region.row + region.rows {
                        continue;
                    }
                    for (column, cell) in cells
                        .iter_mut()
                        .enumerate()
                        .skip(region.column)
                        .take(region.columns)
                    {
                        if row != region.row || column != region.column {
                            *cell = WorkbookCell::default();
                        }
                    }
                }
            }
            for cells in &block {
                each(cells)?;
            }
            next = base + height;
        }
        while next < rows {
            each(&empty)?;
            next += 1;
        }
        Ok(())
    }
}

impl Reader<'_> {
    /// One tile row's cells: their text as Numbers shows it, their values,
    /// and their formats.
    fn tile_row_cells(
        &mut self,
        info: &TileRow<'_>,
        cells: &mut [WorkbookCell],
        lists: &TableLists<'_>,
    ) {
        let (offsets, buffer, wide) = (info.offsets, info.buffer, info.wide);
        for (column, cell) in cells.iter_mut().enumerate() {
            let Some(pair) = offsets.get(column * 2..column * 2 + 2) else {
                break;
            };
            let offset = u16::from_le_bytes([pair[0], pair[1]]);
            if offset == u16::MAX {
                continue;
            }
            let offset = usize::from(offset) * if wide { 4 } else { 1 };
            let Some(record) = buffer.get(offset..).and_then(cell_record) else {
                continue;
            };
            record.leave_out(&mut self.document.left_out);
            if record.kind == 9 {
                if let Some(text) = self.rich_cell_text(&record, lists) {
                    *cell = WorkbookCell {
                        text,
                        value: CellValue::Text,
                        format: None,
                    };
                }
                continue;
            }
            if let Some(shown) = shown_cell(&record, lists) {
                *cell = shown;
            }
        }
    }

    /// A rich text cell's paragraphs, one line each.
    fn rich_cell_text(&mut self, record: &CellRecord, lists: &TableLists<'_>) -> Option<String> {
        let storage = record
            .rich_text
            .and_then(|id| lists.rich_text.get(&id))
            .and_then(|payload| self.graph.object(*payload))
            .and_then(|payload| View::of(payload).reference("storage"))
            .and_then(|storage| self.graph.object(storage))?;
        let blocks = self.nested_blocks(View::of(storage));
        let mut text = cell_text(&self.document, &blocks);
        // A cell's text that ends in a line break keeps it, as Numbers
        // shows it: the paragraphs leave the empty last one out.
        let raw = View::of(storage).strings("text").concat();
        if raw.ends_with(['\n', '\u{2029}']) && !text.ends_with('\n') {
            text.push('\n');
        }
        Some(text)
    }

    /// Counts a sheet's drawable, or a group's, when it is not a table.
    fn count_drawable(&self, drawable: u64, left_out: &mut LeftOut, depth: u32) {
        let Some(message) = self.graph.object(drawable) else {
            return;
        };
        let view = View::of(message);
        let children = view.references("children");
        if !children.is_empty() {
            for child in children.into_iter().filter(|_| depth < 8) {
                self.count_drawable(child, left_out, depth + 1);
            }
            return;
        }
        if view.message("unity").is_some() {
            left_out.add(Item::Chart);
        } else if view.message("data").is_some() {
            left_out.add(Item::Picture);
        } else if let Some(shape) = view.message("super")
            && shape.message("pathsource").is_some()
        {
            let text = view
                .reference("owned_storage")
                .and_then(|storage| self.graph.object(storage))
                .map(|storage| View::of(storage).strings("text").concat())
                .unwrap_or_default();
            left_out.add(match text.trim().is_empty() {
                true => Item::Shape,
                false => Item::Drawing,
            });
        }
    }

    /// The table models a sheet's drawable holds: a table, or the tables
    /// in a group.
    fn collect_table_models(&self, drawable: u64, models: &mut Vec<(u64, u64)>, depth: u32) {
        let Some(message) = self.graph.object(drawable) else {
            return;
        };
        let view = View::of(message);
        if self.graph.object_type(drawable) == Some(TABLE_INFO) {
            if let Some(model) = view.reference("tableModel") {
                models.push((drawable, model));
            }
            return;
        }
        if depth < 8 {
            for child in view.references("children") {
                self.collect_table_models(child, models, depth + 1);
            }
        }
    }

    /// A pivot table's layout as Numbers shows it, from its view's uid map
    /// and its stored and summary grids' maps; `None` for any other table,
    /// or when a map is missing (the stored cells are read as they are).
    fn pivot_layout(
        &self,
        info: u64,
        model: View<'_>,
        base: (usize, usize),
    ) -> Option<TableLayout> {
        let info = View::of(self.graph.object(info)?);
        let map = |id: Option<u64>| Some(UidMap::of(View::of(self.graph.object(id?)?)));
        let shown = map(info.reference("view_column_row_uids"))?;
        let stored = map(model.reference("base_column_row_uids"))?;
        let summary = info.reference("summary_model")?;
        let summed = map(View::of(self.graph.object(summary)?).reference("column_row_uids"))?;
        let place = |uids: &[(u64, u64)],
                     stored: &HashMap<(u64, u64), usize>,
                     summed: &HashMap<(u64, u64), usize>,
                     limit: usize| {
            uids.iter()
                .map(|uid| {
                    (
                        stored.get(uid).copied().filter(|index| *index < limit),
                        summed.get(uid).copied(),
                    )
                })
                .collect::<Vec<_>>()
        };
        let rows = place(&shown.rows, &stored.row_index, &summed.row_index, base.0);
        let columns = place(
            &shown.columns,
            &stored.column_index,
            &summed.column_index,
            base.1,
        );
        if rows.is_empty() || columns.is_empty() {
            return None;
        }
        // A categorised table's categories: the rows its view adds, each
        // headed by its group's value.
        let (nodes, group_by_columns) = self.groups(info);
        let groups = shown
            .rows
            .iter()
            .zip(&rows)
            .map(|(uid, (stored_row, _))| match stored_row {
                Some(_) => None,
                None => nodes.get(uid).cloned(),
            })
            .collect();
        let group_columns = group_by_columns
            .iter()
            .map(|uid| stored.column_index.get(uid).copied())
            .collect();
        Some(TableLayout {
            base,
            summary,
            summary_size: (summed.rows.len(), summed.columns.len()),
            rows,
            columns,
            groups,
            group_columns,
        })
    }

    /// A table's categories by their uid (`TST.GroupByArchive`, by the
    /// table info's `group_by_uuid`), and the columns it groups by, by
    /// level. Empty when the table is not categorised.
    fn groups(&self, info: View<'_>) -> (GroupsByUid, Vec<(u64, u64)>) {
        let mut nodes = HashMap::new();
        let Some(wanted) = info.message("group_by_uuid").and_then(uid_of) else {
            return (nodes, Vec::new());
        };
        let Some(group_by) = self
            .graph
            .objects_of_type(GROUP_BY)
            .into_iter()
            .map(|(_, message)| View::of(message))
            .find(|view| view.message("group_by_uid").and_then(uid_of) == Some(wanted))
        else {
            return (nodes, Vec::new());
        };
        if group_by.boolean("is_enabled") != Some(true) {
            return (nodes, Vec::new());
        }
        let columns = group_by
            .messages("group_column")
            .into_iter()
            .filter_map(|column| column.message("column_uid").and_then(uid_of))
            .collect();
        let root = group_by.message("group_node_root").or_else(|| {
            group_by
                .reference("group_node_root_ref")
                .and_then(|id| self.graph.object(id))
                .map(View::of)
        });
        if let Some(root) = root {
            self.collect_groups(root, 0, &mut nodes);
        }
        (nodes, columns)
    }

    /// A group node's children, and theirs, by uid with their level.
    fn collect_groups(&self, node: View<'_>, level: usize, nodes: &mut HashMap<(u64, u64), Group>) {
        if level > 16 {
            return;
        }
        let mut children = node.messages("child");
        if children.is_empty() {
            children = node
                .references("child_ref")
                .into_iter()
                .filter_map(|id| self.graph.object(id))
                .map(View::of)
                .collect();
        }
        for child in children {
            if let (Some(uid), Some(value)) = (
                child.message("group_uid").and_then(uid_of),
                child.message("group_cell_value").and_then(group_value),
            ) {
                nodes.insert(uid, Group { level, value });
            }
            self.collect_groups(child, level + 1, nodes);
        }
    }
}

/// A group's value (`TSCE.CellValueArchive`): text, a number under its
/// format, a date under the grouping's pattern, or a boolean.
fn group_value(value: View<'_>) -> Option<GroupValue> {
    if let Some(text) = value.message("string_value") {
        return Some(GroupValue::Text(text.string("value")?.to_string()));
    }
    if let Some(number) = value.message("number_value") {
        let format = number.message("format").map(format_of).unwrap_or_default();
        return Some(GroupValue::Number(number.double("value")?, format));
    }
    if let Some(date) = value.message("date_value") {
        let pattern = date
            .message("format")
            .and_then(|format| format.string("date_time_format"))
            .unwrap_or("yyyy-MM-dd");
        return Some(GroupValue::Date(date.double("value")?, pattern.to_string()));
    }
    let boolean = value.message("boolean_value")?;
    Some(GroupValue::Boolean(boolean.boolean("value")?))
}

/// A cell as Numbers shows it: the duration, date, text, currency,
/// boolean, or number format the cell names, in that order, applied to its
/// value; a cell without one as its plain value.
fn shown_cell(record: &CellRecord, lists: &TableLists<'_>) -> Option<WorkbookCell> {
    let format = |id: Option<u32>| id.and_then(|id| lists.formats.get(&id)).cloned();
    let number = record
        .decimal
        .as_deref()
        .and_then(|text| text.parse::<f64>().ok())
        .or(record.double);
    match record.kind {
        // Text, under a custom text format when it names one.
        3 => {
            let text = record.string.and_then(|id| lists.strings.get(id))?;
            let named = format(record.text_format);
            let text = match named.as_deref() {
                Some(CellFormat {
                    custom: Some(custom),
                    ..
                }) if custom.format.kind == cell_format::CUSTOM_TEXT => {
                    cell_format::custom_text(text, custom)
                }
                _ => text.to_string(),
            };
            Some(WorkbookCell {
                text,
                value: CellValue::Text,
                format: named,
            })
        }
        5 => {
            let seconds = record.seconds?;
            let named = format(record.date_format);
            let pattern = named.as_deref().map(|named| match &named.custom {
                Some(custom) if custom.format.kind == cell_format::CUSTOM_DATE => {
                    custom.format.custom_format_string.as_str()
                }
                _ => named.format.date_time_format.as_str(),
            });
            let text = match pattern {
                Some(pattern) if !pattern.is_empty() => {
                    cell_format::date(seconds, pattern, record.automatic_date)
                }
                // No pattern: the Excel reader's form, which the workbook
                // writer types back into a date.
                _ => format_iso_datetime(seconds),
            };
            Some(WorkbookCell {
                text,
                value: CellValue::Date(seconds),
                format: named,
            })
        }
        7 => {
            let seconds = record.double?;
            let named = format(record.duration_format);
            let text = match named.as_deref() {
                Some(named) => cell_format::duration(seconds, &named.format),
                None => format_duration(seconds),
            };
            Some(WorkbookCell {
                text,
                value: CellValue::Duration(seconds),
                format: named,
            })
        }
        6 => {
            let value = record.double? != 0.0;
            let named = format(record.bool_format).or_else(|| format(record.number_format));
            let text = match named.as_deref() {
                Some(named) => cell_format::number(
                    f64::from(u8::from(value)),
                    None,
                    &named.format,
                    named.custom.as_ref(),
                ),
                None => (if value { "TRUE" } else { "FALSE" }).to_string(),
            };
            Some(WorkbookCell {
                text,
                value: CellValue::Boolean(value),
                format: named,
            })
        }
        2 | 10 => {
            let value = number?;
            // The format kind the cell shows (`0x1000`: 1 a number, 2 a
            // currency) picks between the two it may name.
            let (first, second) = match record.shown_kind {
                Some(1) => (record.number_format, record.currency_format),
                _ => (record.currency_format, record.number_format),
            };
            let named = format(first).or_else(|| format(second));
            let text = match named.as_deref() {
                Some(named) => cell_format::number(
                    value,
                    record.decimal.as_deref(),
                    &named.format,
                    named.custom.as_ref(),
                ),
                // Fifteen significant digits, as Numbers shows a number.
                None => cell_format::plain(value, record.decimal.as_deref()),
            };
            Some(WorkbookCell {
                text,
                value: CellValue::Number(value),
                format: named,
            })
        }
        _ => None,
    }
}

/// A `TSK.FormatStructArchive`. Widths become runtime format widths,
/// which panic past 65,535, so they and the custom format are capped far
/// above what Numbers writes.
fn format_of(view: View<'_>) -> Format {
    let unsigned = |name: &str| view.integer(name).unwrap_or(0).max(0) as u32;
    let width = |name: &str| unsigned(name).min(FORMAT_WIDTH);
    let flag = |name: &str| view.boolean(name).unwrap_or(false);
    Format {
        kind: unsigned("format_type"),
        decimal_places: unsigned("decimal_places"),
        currency_code: view.string("currency_code").unwrap_or_default().to_string(),
        negative_style: unsigned("negative_style"),
        show_thousands_separator: flag("show_thousands_separator"),
        use_accounting_style: flag("use_accounting_style"),
        duration_style: unsigned("duration_style"),
        base: unsigned("base"),
        base_places: width("base_places"),
        base_use_minus_sign: flag("base_use_minus_sign"),
        fraction_accuracy: view.integer("fraction_accuracy").unwrap_or(0) as u32,
        date_time_format: view
            .string("date_time_format")
            .unwrap_or_default()
            .to_string(),
        duration_unit_largest: unsigned("duration_unit_largest"),
        duration_unit_smallest: unsigned("duration_unit_smallest"),
        use_automatic_duration_units: flag("use_automatic_duration_units"),
        custom_uid: view.message("custom_uid").and_then(uid_of),
        custom_format_string: view
            .string("custom_format_string")
            .unwrap_or_default()
            .chars()
            .take(FORMAT_LENGTH)
            .collect(),
        scale_factor: view.double("scale_factor").unwrap_or(1.0),
        requires_fraction_replacement: flag("requires_fraction_replacement"),
        num_nonspace_integer_digits: unsigned("num_nonspace_integer_digits"),
        num_nonspace_decimal_digits: unsigned("num_nonspace_decimal_digits"),
        is_complex: flag("is_complex"),
        contains_integer_token: flag("contains_integer_token"),
        min_integer_width: width("min_integer_width"),
        decimal_width: width("decimal_width"),
    }
}

/// A `TSP.UUID` as its two words.
fn uid_of(view: View<'_>) -> Option<(u64, u64)> {
    Some((view.integer("lower")? as u64, view.integer("upper")? as u64))
}

/// One row of a tile: its index in the tile and its cell records.
struct TileRow<'p> {
    index: usize,
    offsets: &'p [u8],
    buffer: &'p [u8],
    wide: bool,
}

/// A tile's rows, decoded (`TST.TileRowInfo` messages) or, as a workbook
/// reads them, kept as their bytes (`Scope::Workbook` defers them: a row
/// is nine fields, and a large table has a million rows).
fn tile_rows<'p>(tile: View<'p>) -> Vec<TileRow<'p>> {
    let mut rows: Vec<TileRow<'p>> = tile
        .messages("rowInfos")
        .into_iter()
        .filter_map(|info| {
            Some(TileRow {
                index: info.integer("tile_row_index").unwrap_or(0).max(0) as usize,
                offsets: info.bytes("cell_offsets")?,
                buffer: info.bytes("cell_storage_buffer")?,
                wide: info.boolean("has_wide_offsets").unwrap_or(false),
            })
        })
        .collect();
    let names = [
        "tile_row_index",
        "cell_offsets",
        "cell_storage_buffer",
        "has_wide_offsets",
    ];
    let mut numbers = Vec::new();
    super::package::named_fields("TST.TileRowInfo", &names, &mut numbers);
    let [(_, index), (_, offsets), (_, buffer), (_, wide)] = numbers[..] else {
        return rows;
    };
    for bytes in tile.deferred_all("rowInfos") {
        let mut row = TileRow {
            index: 0,
            offsets: &[],
            buffer: &[],
            wide: false,
        };
        for field in FieldReader::new(bytes).flatten() {
            match field.value {
                Value::Varint(value) if field.number == index => row.index = value as usize,
                Value::Varint(value) if field.number == wide => row.wide = value != 0,
                Value::Bytes(value) if field.number == offsets => row.offsets = value,
                Value::Bytes(value) if field.number == buffer => row.buffer = value,
                _ => {}
            }
        }
        rows.push(row);
    }
    rows
}

/// A cell's paragraphs as text, one line each.
fn cell_text(document: &Document, blocks: &[Block]) -> String {
    let mut text = String::new();
    for block in blocks {
        let Block::Paragraph(paragraph) = block else {
            continue;
        };
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&document.paragraph_text(paragraph));
    }
    text
}

/// The identifier in an encoded `TSP.Reference`.
fn raw_reference(bytes: &[u8]) -> Option<u64> {
    FieldReader::new(bytes).find_map(|field| match field {
        Ok(field) if field.number == 1 => match field.value {
            Value::Varint(identifier) => Some(identifier),
            _ => None,
        },
        _ => None,
    })
}

#[cfg(test)]
mod attribute_table_tests {
    use super::{Span, parse_attribute_table};

    fn spans(bytes: &[u8]) -> Vec<(u32, Option<u64>)> {
        parse_attribute_table(bytes)
            .iter()
            .map(|span: &Span| (span.start, span.object()))
            .collect()
    }

    #[test]
    fn attribute_tables_read_the_same_in_either_encoding() {
        // Canonical: index then reference, either absent, wide varints.
        assert_eq!(spans(b""), []);
        assert_eq!(
            spans(
                b"\x0A\x06\x08\x00\x12\x02\x08\x07\x0A\x02\x08\x05\x0A\x04\x12\x02\x08\x09\x0A\x00"
            ),
            [(0, Some(7)), (5, None), (0, Some(9)), (0, None)]
        );
        assert_eq!(
            spans(b"\x0A\x09\x08\xAC\x02\x12\x04\x08\xE1\xFA\x66"),
            [(300, Some(1_686_881))]
        );
        // An identifier of zero is no object.
        assert_eq!(spans(b"\x0A\x06\x08\x01\x12\x02\x08\x00"), [(1, None)]);
        // Not canonical, so read by the general reader from the start: the
        // reference first, an empty reference, a field nothing knows, and a
        // canonical entry before them that must not be counted twice.
        assert_eq!(
            spans(b"\x0A\x02\x08\x05\x0A\x06\x12\x02\x08\x07\x08\x01"),
            [(5, None), (1, Some(7))]
        );
        assert_eq!(spans(b"\x0A\x04\x08\x01\x12\x00"), [(1, None)]);
        assert_eq!(
            spans(b"\x0A\x08\x08\x01\x18\x05\x12\x02\x08\x07"),
            [(1, Some(7))]
        );
        // A table that ends inside an entry keeps what came whole.
        assert_eq!(spans(b"\x0A\x02\x08\x05\x0A\x09\x08\x01"), [(5, None)]);
    }
}

#[cfg(test)]
mod data_list_tests {
    use super::{Kind, StringTable, list_entry_numbers, list_entry_pair};

    #[test]
    fn strings_are_found_by_key_in_order_or_not() {
        let dense = StringTable::new(vec![(1, "a"), (2, "b"), (3, "c")]);
        assert_eq!(dense.get(1), Some("a"));
        assert_eq!(dense.get(3), Some("c"));
        assert_eq!(dense.get(0), None);
        assert_eq!(dense.get(4), None);
        // Gaps, disorder, and a key given twice (the last one counts).
        let loose = StringTable::new(vec![(9, "nine"), (2, "old"), (700, "far"), (2, "new")]);
        assert_eq!(loose.get(2), Some("new"));
        assert_eq!(loose.get(9), Some("nine"));
        assert_eq!(loose.get(700), Some("far"));
        assert_eq!(loose.get(3), None);
        assert_eq!(loose.get(u32::MAX), None);
        assert_eq!(StringTable::default().get(1), None);
    }

    #[test]
    fn a_list_entry_is_read_from_its_bytes() {
        let (key, string) = list_entry_numbers("string", Kind::String).expect("schema");
        assert_eq!((key, string), (1, 3));
        assert!(list_entry_numbers("reference", Kind::Reference).is_some());
        assert!(list_entry_numbers("rich_text_payload", Kind::Reference).is_some());
        assert!(list_entry_numbers("string", Kind::Reference).is_none());
        // key 7, refcount 1, string "hi", then a second string that a
        // lookup by name would not reach.
        let entry = [0x08, 7, 0x10, 1, 0x1A, 2, b'h', b'i', 0x1A, 1, b'x'];
        assert_eq!(list_entry_pair(&entry, key, string), Some((7, &b"hi"[..])));
        // No string, and a truncated entry.
        assert_eq!(list_entry_pair(&entry[..4], key, string), None);
        assert_eq!(list_entry_pair(&entry[..7], key, string), None);
    }
}

#[cfg(test)]
mod decimal_tests {
    use super::{decimal128_text, format_number};

    fn encode(mantissa: u128, exponent: i32, negative: bool) -> Vec<u8> {
        let mut bytes = mantissa.to_le_bytes().to_vec();
        let biased = (exponent + 0x1820) as u32;
        bytes[14] = (bytes[14] & 1) | ((biased & 0x7F) << 1) as u8;
        bytes[15] = ((biased >> 7) & 0x7F) as u8 | if negative { 0x80 } else { 0 };
        bytes
    }

    #[test]
    fn decimal128_numbers_read_exactly() {
        assert_eq!(decimal128_text(&encode(3, 0, false)).as_deref(), Some("3"));
        assert_eq!(
            decimal128_text(&encode(4250, -2, false)).as_deref(),
            Some("42.5")
        );
        assert_eq!(
            decimal128_text(&encode(5, -3, true)).as_deref(),
            Some("-0.005")
        );
        assert_eq!(
            decimal128_text(&encode(12, 2, false)).as_deref(),
            Some("1200")
        );
        assert_eq!(
            decimal128_text(&encode(1234, -303, false)).as_deref(),
            Some("1.234E-300")
        );
        assert_eq!(
            decimal128_text(&encode(5, 30, true)).as_deref(),
            Some("-5E+30")
        );
        assert_eq!(
            decimal128_text(&encode(1, -7, false)).as_deref(),
            Some("0.0000001")
        );
    }

    #[test]
    fn workbook_dates_are_iso() {
        assert_eq!(super::format_iso_datetime(0.0), "2001-01-01");
        assert_eq!(
            super::format_iso_datetime(86_400.0 + 52_509.0),
            "2001-01-02T14:35:09"
        );
    }

    #[test]
    fn doubles_far_from_one_are_scientific() {
        assert_eq!(format_number(1.234e-300), "1.234E-300");
        assert_eq!(format_number(2.5e25), "2.5E+25");
        assert_eq!(format_number(0.125), "0.125");
    }
}
