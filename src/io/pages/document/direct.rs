//! A document's tables read one at a time, straight to rows of text, from
//! a package whose objects are decoded as they are asked for
//! (`lazy::Lazy`). The document itself is read first with a one-cell
//! table standing for each table (`outline`), so headings, text boxes,
//! and the order of the tables are the document reader's; then each
//! table's tiles are read in turn (`Tables::read`), a row at a time.
//!
//! The rows must be the ones the document model gives when it is written
//! as Markdown and read back, which is how a table's cells reach a
//! workbook otherwise. So a table is read here only when that is known:
//! its cells are text that Markdown neither escapes nor reads as markup
//! (`is_simple`), each in a style, or a text storage, that the caller's
//! `shows` has seen the real path carry unchanged for a sample text.
//! Any other table is handed back as a document of that one table
//! (`Tables::model`), for the caller to take the long way.

use std::rc::Rc;

use super::super::lazy::{Lazy, Loaded};
use super::super::package::{PackageError, decode_message};
use super::*;

/// `TST.RichTextPayloadArchive`.
const RICH_PAYLOAD: u32 = 6218;
/// The text a style or a storage is tried with: letters in both cases, a
/// space, digits, and the marks a number or a date has.
const SAMPLE: &str = "Ab c1.5-d";
/// How many styles and storages are tried before the rest go the long
/// way: a document names a handful.
const TRIALS: u32 = 4096;
/// How much of a table's text is held until its last cell is known to
/// be fit. A longer table is read twice from there on.
const HELD_TEXT: usize = 4 << 20;
const HELD_CELLS: usize = 1 << 19;

/// The document read without its tables' cells.
pub struct Outline {
    pub package: Package<'static>,
    /// Each table is one cell holding its place among `models`.
    pub document: Document,
    pub models: Models,
}

/// The tables the outline's stand-ins stand for.
pub struct Models {
    /// In the order the document reader met them.
    met: Vec<u64>,
    /// Each model with the objects its header lists.
    listed: Vec<(u64, Vec<u64>)>,
    /// Merge owner -> merged regions, from the calculation engine.
    merges: Merges,
}

impl Models {
    pub fn len(&self) -> usize {
        self.met.len()
    }

    pub fn is_empty(&self) -> bool {
        self.met.is_empty()
    }
}

/// Reads the document with a stand-in for each table. `None` when the
/// tables cannot be read apart from it: a text some table may hold
/// attaches something (a footnote, a text box, a table) that no text of
/// the document proper does, so a cell could put content after the body.
pub fn outline(lazy: &mut Lazy<'_>) -> Result<Option<Outline>, PackageError> {
    let reached = lazy.outline()?;
    if reached.attached != lazy.attachments {
        return Ok(None);
    }
    // The engine is read for the merges a piece at a time, as
    // `Reader::read_merges` reads it whole: it is most of what a document
    // of tables holds besides them.
    let mut merges = Merges::new();
    for engine in &reached.engines {
        lazy.pin(*engine)?;
        let owners = {
            let package = lazy.engine(*engine)?;
            let graph = Graph::new(&package);
            match graph.object(*engine) {
                Some(message) => engine_owners(View::of(message), &mut merges),
                None => Vec::new(),
            }
        };
        for owners in owners.chunks(256) {
            let wanted: Vec<u64> = owners
                .iter()
                .copied()
                .filter(|owner| reached.owners.binary_search(owner).is_ok())
                .collect();
            let package = lazy.objects(&wanted)?;
            let graph = Graph::new(&package);
            for owner in owners {
                if let Some(owner) = graph.object(*owner) {
                    merge_owner(View::of(owner), "formula_owner_uid", &mut merges);
                }
            }
        }
    }
    let (mut package, listed) = (reached.package, reached.models);
    let mut has_metadata = false;
    loop {
        let (document, models, asked) = {
            let mut reader = Reader::new(&package);
            reader.stand_ins = Some(Vec::new());
            reader.read();
            let models = reader.stand_ins.take().unwrap_or_default();
            let document = std::mem::take(&mut reader.document);
            (document, models, reader.asked_data_files)
        };
        if asked && !has_metadata {
            // A picture: its file's name is in the package metadata.
            has_metadata = true;
            package.entries.extend(lazy.metadata()?.entries);
            continue;
        }
        lazy.release();
        return Ok(Some(Outline {
            package,
            document,
            models: Models {
                met: models,
                listed,
                merges,
            },
        }));
    }
}

/// One row's cells.
#[derive(Clone, Copy)]
pub struct Cells<'a> {
    text: &'a str,
    /// Where the first cell starts in `text`, and where each ends.
    start: u32,
    ends: &'a [u32],
}

impl<'a> Cells<'a> {
    pub fn iter(self) -> impl Iterator<Item = &'a str> {
        let mut start = self.start as usize;
        self.ends.iter().map(move |end| {
            let cell = &self.text[start..*end as usize];
            start = *end as usize;
            cell
        })
    }
}

/// Rows held as one text and each cell's end in it.
#[derive(Default)]
struct Held {
    text: String,
    ends: Vec<u32>,
}

impl Held {
    fn clear(&mut self) {
        self.text.clear();
        self.ends.clear();
    }

    fn end_cell(&mut self) {
        self.ends.push(self.text.len() as u32);
    }
}

/// Whether the real path carries a cell's text unchanged: a text of the
/// simple kind, and no text.
#[derive(Clone, Copy, Default)]
struct Verdict {
    filled: bool,
    empty: bool,
}

/// What the caller's Markdown round trip makes of a document of one
/// table: its rows, or `None` when it reads back as anything else.
pub type Shows<'s> = &'s mut dyn FnMut(&Document) -> Option<Vec<Vec<String>>>;

pub struct Tables<'p, 'r> {
    lazy: Lazy<'r>,
    graph: Graph<'p>,
    models: Vec<u64>,
    /// Each model's place in `listed`.
    places: HashMap<u64, usize>,
    listed: Vec<(u64, Vec<u64>)>,
    merges: Option<Merges>,
    /// What was tried: a plain cell's text style, first row or not, and
    /// a number or not, in one word; and a storage without its text,
    /// then whether it is in the first row. A document has a handful of
    /// each, and `TRIALS` at most, so they are lists.
    plain: Vec<(u64, Verdict)>,
    rich: Vec<(Vec<u8>, Verdict)>,
    /// The place in `rich` of the last storage looked up, which the next
    /// cell's mostly is.
    last_rich: usize,
    trials: u32,
    held: Held,
    row: Held,
    signature: Vec<u8>,
    scratch: Vec<u64>,
    /// The stream the last rich cell was in.
    holder: Option<Rc<Loaded>>,
    storage_field: Option<u32>,
    text_field: Option<u32>,
    /// Formulas and comments of the cells read so far.
    pub left_out: LeftOut,
}

enum Pass {
    /// Some cell is not known to read back as its text.
    Unfit,
    /// Every row was read; `held` rows are in `Tables::held`.
    Done { held: usize, rows: usize },
}

/// Where a pass puts its rows.
enum Mode<'e> {
    Hold,
    /// Past what is held: only checked.
    Check,
    /// Rows from `from` on, to the caller.
    Emit {
        from: usize,
        each: &'e mut dyn FnMut(Cells<'_>) -> std::io::Result<()>,
    },
}

impl<'p, 'r> Tables<'p, 'r> {
    pub fn new(lazy: Lazy<'r>, package: &'p Package<'p>, models: Models) -> Tables<'p, 'r> {
        let field = |message: &str, name: &str| {
            let mut found = Vec::new();
            super::super::package::named_fields(message, &[name], &mut found);
            found.first().map(|(_, number)| *number)
        };
        Tables {
            lazy,
            graph: Graph::new(package),
            models: models.met,
            places: models
                .listed
                .iter()
                .enumerate()
                .map(|(place, (model, _))| (*model, place))
                .collect(),
            listed: models.listed,
            merges: Some(models.merges),
            plain: Vec::new(),
            rich: Vec::new(),
            last_rich: 0,
            trials: TRIALS,
            held: Held::default(),
            row: Held::default(),
            signature: Vec::new(),
            scratch: Vec::new(),
            holder: None,
            storage_field: field("TST.RichTextPayloadArchive", "storage"),
            text_field: field("TSWP.StorageArchive", "text"),
            left_out: LeftOut::default(),
        }
    }

    /// The rows of the table at `place` in the outline's models, each
    /// handed to `each`; or, for a table whose rows the Markdown path
    /// may give differently, nothing handed over and the table as a
    /// document for the caller to send down that path.
    pub fn read(
        &mut self,
        place: usize,
        shows: Shows<'_>,
        each: &mut dyn FnMut(Cells<'_>) -> std::io::Result<()>,
    ) -> Result<Option<Document>, PackageError> {
        let Some(model) = self.models.get(place).copied() else {
            return Err(PackageError::Malformed {
                stream: String::new(),
                what: "a table of the document is not among its tables",
            });
        };
        self.held.clear();
        self.holder = None;
        let before = self.left_out.clone();
        let (held, rows) = match self.pass(model, shows, &mut Mode::Hold)? {
            Pass::Unfit => {
                self.held.clear();
                let document = self.model(model)?;
                self.left_out = before;
                self.left_out.add_all(&document.left_out);
                return Ok(Some(document));
            }
            Pass::Done { held, rows } => (held, rows),
        };
        // Every row has the table's width.
        let width = self.held.ends.len().checked_div(held).unwrap_or(0);
        let mut start = 0u32;
        for ends in self.held.ends.chunks(width.max(1)) {
            each(Cells {
                text: &self.held.text,
                start,
                ends,
            })?;
            start = ends.last().copied().unwrap_or(start);
        }
        self.held.clear();
        if held < rows {
            // The first pass counted every row.
            let counted = self.left_out.clone();
            let mut mode = Mode::Emit { from: held, each };
            let again = self.pass(model, shows, &mut mode)?;
            self.left_out = counted;
            if let Pass::Unfit = again {
                return Err(PackageError::Malformed {
                    stream: String::new(),
                    what: "a table read twice differed",
                });
            }
        }
        Ok(None)
    }

    /// The table read whole into a document of its own, as the document
    /// reader reads it.
    fn model(&mut self, model: u64) -> Result<Document, PackageError> {
        let graph = &self.graph;
        // From what the model lists and the document does not have, so
        // the model's own stream (the engine's, and large) is not loaded
        // for it. A model the outline walked through has it all there.
        let roots: Vec<u64> = match self.places.get(&model) {
            Some(place) => self.listed[*place].1.clone(),
            None => Vec::new(),
        };
        let roots: Vec<u64> = roots
            .into_iter()
            .filter(|identifier| graph.object(*identifier).is_none())
            .collect();
        let package = self
            .lazy
            .reached(&roots, &|identifier| graph.object(identifier).is_some())?;
        let mut reader = Reader::new(&package);
        reader.graph.under = Some(graph);
        reader.merges = self.merges.take();
        let table = reader.table(model);
        self.merges = reader.merges.take();
        let mut document = std::mem::take(&mut reader.document);
        if !document.floating.is_empty() || !document.footnotes.is_empty() {
            return Err(PackageError::Malformed {
                stream: String::new(),
                what: "a table cell holds a footnote or an object the document's text also holds",
            });
        }
        if let Some(table) = table {
            table_alone(&mut document, table);
        }
        Ok(document)
    }

    /// One reading of the table's rows.
    fn pass(
        &mut self,
        model: u64,
        shows: Shows<'_>,
        mode: &mut Mode<'_>,
    ) -> Result<Pass, PackageError> {
        let graph = &self.graph;
        let Some(message) = graph.object(model) else {
            return Ok(Pass::Unfit);
        };
        let view = View::of(message);
        // The grid, as `Reader::table` sizes it.
        let (Some(rows), Some(columns)) = (
            view.integer("number_of_rows"),
            view.integer("number_of_columns"),
        ) else {
            return Ok(Pass::Unfit);
        };
        let row_count = rows.clamp(0, 1 << 20) as usize;
        let column_count = columns.clamp(0, 1 << 16) as usize;
        let row_count = row_count.min(TABLE_CELLS / column_count.max(1));
        let header_rows = view.integer("number_of_header_rows").unwrap_or(0) as u32;
        let Some(store) = view.message("base_data_store") else {
            return Ok(Pass::Unfit);
        };
        // More than one header row is not one Markdown header.
        if header_rows > 1 || row_count == 0 || column_count == 0 {
            return Ok(Pass::Unfit);
        }
        // What the model's header lists is what a walk from it reaches.
        let Some(place) = self.places.get(&model) else {
            return Ok(Pass::Unfit);
        };
        let model_references = self.listed[*place].1.as_slice();
        let reached = |identifier: u64, references: &[u64]| {
            references.binary_search(&identifier).is_ok() || graph.object(identifier).is_some()
        };
        let lists = [
            store.reference("stringTable"),
            store.reference("rich_text_table"),
            store.reference("styleTable"),
            store.reference("merge_region_map"),
        ];
        let header_text_style = view.reference("header_row_text_style");
        let body_text_style = view.reference("body_text_style");
        let named = lists.iter().chain([&header_text_style, &body_text_style]);
        for identifier in named.flatten() {
            if !reached(*identifier, model_references) {
                return Ok(Pass::Unfit);
            }
        }
        let wanted: Vec<u64> = lists
            .iter()
            .flatten()
            .copied()
            .filter(|identifier| graph.object(*identifier).is_none())
            .collect();
        let package = self.lazy.objects(&wanted)?;
        let mut reader = Reader::new(&package);
        reader.graph.under = Some(graph);
        reader.merges = self.merges.take();
        let merges = reader.table_merges(view);
        self.merges = reader.merges.take();
        if !merges.is_empty() {
            return Ok(Pass::Unfit);
        }
        let table_lists = TableLists {
            strings: reader.data_list_strings(lists[0]),
            rich_text: reader.data_list_references(lists[1], "rich_text_payload"),
            styles: reader.data_list_references(lists[2], "reference"),
            formats: HashMap::new(),
        };
        // What the lists' headers list: the cells' payloads and styles.
        let mut list_references: Vec<u64> = Vec::new();
        for list in [lists[1], lists[2]].into_iter().flatten() {
            if let Some(holder) = self.lazy.holder(list)? {
                holder.references(list, &mut list_references);
            }
        }
        list_references.sort_unstable();
        let mut tiles: Vec<(usize, u64)> = Vec::new();
        if let Some(storage) = store.message("tiles") {
            let tile_size = storage.integer("tile_size").unwrap_or(256).max(1) as usize;
            for tile in storage.messages("tiles") {
                let base = tile.integer("tileid").unwrap_or(0).max(0) as usize;
                let base = base.saturating_mul(tile_size);
                if let Some(identifier) = tile.reference("tile") {
                    if !reached(identifier, model_references) {
                        return Ok(Pass::Unfit);
                    }
                    tiles.push((base, identifier));
                }
            }
        }
        let mut cells = CellReader {
            lazy: &mut self.lazy,
            graph,
            lists: &table_lists,
            list_references: &list_references,
            plain: &mut self.plain,
            rich: &mut self.rich,
            last_rich: &mut self.last_rich,
            trials: &mut self.trials,
            signature: &mut self.signature,
            listed: &mut self.scratch,
            holder: &mut self.holder,
            storage_field: self.storage_field,
            text_field: self.text_field,
            left_out: &mut self.left_out,
            shows,
        };
        // A pass that stopped at a cell left its row half read.
        self.row.clear();
        let mut rows = Rows {
            held: &mut self.held,
            held_rows: 0,
            width: column_count,
        };
        let grid = Grid {
            rows: row_count,
            header_rows,
            header_text_style,
            body_text_style,
        };
        if !cells.tiles(&tiles, &grid, &mut self.row, &mut rows, mode)? {
            return Ok(Pass::Unfit);
        }
        Ok(Pass::Done {
            held: rows.held_rows,
            rows: row_count,
        })
    }
}

/// A table's size and its rows' text styles.
struct Grid {
    rows: usize,
    header_rows: u32,
    header_text_style: Option<u64>,
    body_text_style: Option<u64>,
}

/// Where a pass's rows go.
struct Rows<'a> {
    held: &'a mut Held,
    held_rows: usize,
    width: usize,
}

impl Rows<'_> {
    /// The row at `index`, whose cells are in `row`, goes where the mode
    /// says.
    #[inline(never)]
    fn finish(&mut self, row: &mut Held, index: usize, mode: &mut Mode<'_>) -> std::io::Result<()> {
        match mode {
            Mode::Hold => {
                let held = &mut *self.held;
                let fits = held.text.len() + row.text.len() <= HELD_TEXT
                    && held.ends.len() + row.ends.len() <= HELD_CELLS;
                if fits || index == 0 {
                    let base = held.text.len() as u32;
                    held.text.push_str(&row.text);
                    held.ends.extend(row.ends.iter().map(|end| base + end));
                    self.held_rows = index + 1;
                } else {
                    *mode = Mode::Check;
                }
            }
            Mode::Check => {}
            Mode::Emit { from, each } => {
                if index >= *from {
                    each(Cells {
                        text: &row.text,
                        start: 0,
                        ends: &row.ends,
                    })?;
                }
            }
        }
        row.clear();
        Ok(())
    }

    /// Rows without cells, `from` up to `to`.
    fn blanks(
        &mut self,
        row: &mut Held,
        from: usize,
        to: usize,
        mode: &mut Mode<'_>,
    ) -> std::io::Result<()> {
        for index in from..to {
            row.ends.resize(self.width, 0);
            self.finish(row, index, mode)?;
        }
        Ok(())
    }
}

/// Reads cells to text, asking `shows` about each style and storage once.
struct CellReader<'a, 'p, 'r, 's> {
    lazy: &'a mut Lazy<'r>,
    graph: &'a Graph<'p>,
    lists: &'a TableLists<'a>,
    list_references: &'a [u64],
    plain: &'a mut Vec<(u64, Verdict)>,
    rich: &'a mut Vec<(Vec<u8>, Verdict)>,
    last_rich: &'a mut usize,
    trials: &'a mut u32,
    signature: &'a mut Vec<u8>,
    /// What a payload's header lists, reused.
    listed: &'a mut Vec<u64>,
    holder: &'a mut Option<Rc<Loaded>>,
    storage_field: Option<u32>,
    text_field: Option<u32>,
    left_out: &'a mut LeftOut,
    shows: Shows<'s>,
}

impl CellReader<'_, '_, '_, '_> {
    /// The rows of the tiles, in order, each to `rows`; false when a
    /// row or a cell is not fit.
    fn tiles(
        &mut self,
        tiles: &[(usize, u64)],
        grid: &Grid,
        row: &mut Held,
        rows: &mut Rows<'_>,
        mode: &mut Mode<'_>,
    ) -> Result<bool, PackageError> {
        let graph = self.graph;
        let mut next = 0usize;
        for (base, tile) in tiles {
            let package = match graph.object(*tile) {
                Some(_) => Package::default(),
                None => self.lazy.objects(&[*tile])?,
            };
            let tile_graph = Graph::new(&package);
            let Some(tile) = tile_graph.object(*tile).or_else(|| graph.object(*tile)) else {
                continue;
            };
            for info in &tile_rows(View::of(tile)) {
                let index = base.saturating_add(info.index);
                if index >= grid.rows {
                    continue;
                }
                // A row given twice, or out of order, is the document
                // reader's to settle.
                if index < next {
                    return Ok(false);
                }
                rows.blanks(row, next, index, mode)?;
                let default_style = if (index as u32) < grid.header_rows {
                    grid.header_text_style
                } else {
                    grid.body_text_style
                };
                if !self.row(info, rows.width, index == 0, default_style, row)? {
                    return Ok(false);
                }
                rows.finish(row, index, mode)?;
                next = index + 1;
            }
        }
        rows.blanks(row, next, grid.rows, mode)?;
        Ok(true)
    }

    /// One tile row's cells appended to `out`, as `Reader::tile_row`
    /// finds them; false when one is not fit.
    fn row(
        &mut self,
        info: &TileRow<'_>,
        column_count: usize,
        first_row: bool,
        default_style: Option<u64>,
        out: &mut Held,
    ) -> Result<bool, PackageError> {
        let (offsets, buffer, wide) = (info.offsets, info.buffer, info.wide);
        let mut column = 0usize;
        while column < column_count {
            let Some(pair) = offsets.get(column * 2..column * 2 + 2) else {
                break;
            };
            column += 1;
            let offset = u16::from_le_bytes([pair[0], pair[1]]);
            let record = if offset == u16::MAX {
                None
            } else {
                let offset = usize::from(offset) * if wide { 4 } else { 1 };
                buffer.get(offset..).and_then(cell_record)
            };
            if let Some(record) = &record {
                record.leave_out(self.left_out);
            }
            if let Some(record) = record
                && !self.cell(&record, first_row, default_style, &mut out.text)?
            {
                return Ok(false);
            }
            out.end_cell();
        }
        // Past the offsets the row has no cells.
        out.ends.resize(column_count, out.text.len() as u32);
        Ok(true)
    }

    /// A cell's text appended to `out`, as `Reader::fill_cell` and the
    /// Markdown path give it; false when they may give something else.
    fn cell(
        &mut self,
        record: &CellRecord,
        first_row: bool,
        default_style: Option<u64>,
        out: &mut String,
    ) -> Result<bool, PackageError> {
        if record.kind == 9 {
            return self.rich_cell(record, first_row, out);
        }
        let Some(text) = record_text(record, self.lists) else {
            return Ok(true);
        };
        let own_style = record
            .text_style
            .and_then(|id| self.lists.styles.get(&id))
            .copied();
        if own_style.is_some_and(|style| !self.reached(style)) {
            return Ok(false);
        }
        let style = own_style.or(default_style);
        let numeric = matches!(record.kind, 2 | 5 | 7 | 10);
        // The style (40 bits, and one past them for none) and the two
        // flags, in one word.
        let key = style.map_or(1 << 41, |style| style << 2)
            | u64::from(first_row) << 1
            | u64::from(numeric);
        let verdict = match self.plain.iter().find(|(known, _)| *known == key) {
            Some((_, verdict)) => *verdict,
            None => {
                if *self.trials == 0 {
                    return Ok(false);
                }
                let verdict = self.try_style(style, first_row, numeric)?;
                self.plain.push((key, verdict));
                verdict
            }
        };
        if text.is_empty() {
            return Ok(verdict.empty);
        }
        if !verdict.filled || !is_simple(&text) {
            return Ok(false);
        }
        out.push_str(&text);
        Ok(true)
    }

    /// Whether a walk from the table reaches `identifier`: a list's
    /// header lists it, or the document has it.
    fn reached(&self, identifier: u64) -> bool {
        self.list_references.binary_search(&identifier).is_ok()
            || self.graph.object(identifier).is_some()
    }

    /// The stream that holds `identifier`: the last one, mostly.
    fn holder_of(&mut self, identifier: u64) -> Result<Option<Rc<Loaded>>, PackageError> {
        if let Some(holder) = self.holder.as_ref()
            && holder.payload(identifier).is_some()
        {
            return Ok(Some(Rc::clone(holder)));
        }
        let holder = self.lazy.holder(identifier)?;
        if let Some(holder) = &holder {
            *self.holder = Some(Rc::clone(holder));
        }
        Ok(holder)
    }

    fn rich_cell(
        &mut self,
        record: &CellRecord,
        first_row: bool,
        out: &mut String,
    ) -> Result<bool, PackageError> {
        let (Some(storage_field), Some(text_field)) = (self.storage_field, self.text_field) else {
            return Ok(false);
        };
        let payload = record
            .rich_text
            .and_then(|id| self.lists.rich_text.get(&id))
            .copied();
        let Some(payload) = payload else {
            return Ok(true);
        };
        // An object the document has too is read as part of it.
        if self.list_references.binary_search(&payload).is_err()
            || self.graph.object(payload).is_some()
        {
            return Ok(false);
        }
        let Some(holder) = self.holder_of(payload)? else {
            return Ok(true);
        };
        let Some((kind, bytes)) = holder.payload(payload) else {
            return Ok(true);
        };
        if kind != RICH_PAYLOAD {
            return Ok(false);
        }
        let named = FieldReader::new(bytes)
            .flatten()
            .find(|field| field.number == storage_field);
        let storage = match named {
            None => return Ok(true),
            Some(field) => match field.value {
                Value::Bytes(reference) => reference_identifier(reference),
                _ => None,
            },
        };
        let Some(storage) = storage else {
            return Ok(false);
        };
        self.listed.clear();
        holder.references(payload, self.listed);
        if !self.listed.contains(&storage) || self.graph.object(storage).is_some() {
            return Ok(false);
        }
        let Some(holder) = self.holder_of(storage)? else {
            return Ok(true);
        };
        let Some((kind, bytes)) = holder.payload(storage) else {
            return Ok(true);
        };
        if kind != STORAGE_ARCHIVE {
            return Ok(false);
        }
        self.signature.clear();
        let Some(text) = storage_parts(bytes, text_field, self.signature) else {
            return Ok(false);
        };
        self.signature.push(u8::from(first_row));
        let same = |(signature, _): &(Vec<u8>, Verdict)| *signature == *self.signature;
        if !self.rich.get(*self.last_rich).is_some_and(same) {
            *self.last_rich = match self.rich.iter().position(same) {
                Some(place) => place,
                None => {
                    if *self.trials == 0 {
                        return Ok(false);
                    }
                    let verdict = self.try_storage(storage, first_row)?;
                    self.rich.push((self.signature.clone(), verdict));
                    self.rich.len() - 1
                }
            };
        }
        let place = *self.last_rich;
        let verdict = self.rich[place].1;
        if text.is_empty() {
            return Ok(verdict.empty);
        }
        if !verdict.filled || !is_simple(text) {
            return Ok(false);
        }
        out.push_str(text);
        Ok(true)
    }

    /// Whether a plain cell in `style` reads back as its text.
    fn try_style(
        &mut self,
        style: Option<u64>,
        first_row: bool,
        numeric: bool,
    ) -> Result<Verdict, PackageError> {
        *self.trials -= 1;
        let graph = self.graph;
        let package = match style {
            Some(style) if graph.object(style).is_none() => self
                .lazy
                .reached(&[style], &|identifier| graph.object(identifier).is_some())?,
            _ => Package::default(),
        };
        let mut reader = Reader::new(&package);
        reader.graph.under = Some(graph);
        let mut try_text = |text: &str| {
            let mut cell = blank_cell();
            reader.plain_cell(&mut cell, text, style, numeric);
            tried(&mut reader, cell, first_row, text, &mut *self.shows)
        };
        Ok(Verdict {
            filled: try_text(SAMPLE),
            empty: try_text(""),
        })
    }

    /// Whether the storage of `self.signature` (the one `storage` has,
    /// less its text) reads back as its text.
    fn try_storage(&mut self, storage: u64, first_row: bool) -> Result<Verdict, PackageError> {
        *self.trials -= 1;
        let Some(text_field) = self.text_field else {
            return Ok(Verdict::default());
        };
        let graph = self.graph;
        let package = self
            .lazy
            .reached(&[storage], &|identifier| graph.object(identifier).is_some())?;
        let mut reader = Reader::new(&package);
        reader.graph.under = Some(graph);
        // The storage's fields but its text; the flag after them is ours.
        let fields = &self.signature[..self.signature.len() - 1];
        let mut verdict = Verdict::default();
        for text in [SAMPLE, ""] {
            let mut payload = Vec::with_capacity(fields.len() + text.len() + 4);
            crate::io::protobuf::tree::write_tag(&mut payload, text_field, 2);
            crate::io::protobuf::tree::write_varint(&mut payload, text.len() as u64);
            payload.extend_from_slice(text.as_bytes());
            payload.extend_from_slice(fields);
            let stream = decode_message(STORAGE_ARCHIVE, &payload)?;
            let first = stream
                .objects
                .first()
                .and_then(|object| object.messages.first())
                .map(|message| message.first);
            let Some(first) = first else {
                return Ok(Verdict::default());
            };
            let mut cell = blank_cell();
            cell.blocks = reader.nested_blocks(View {
                tree: &stream.tree,
                first,
            });
            let carried = tried(&mut reader, cell, first_row, text, &mut *self.shows);
            if text.is_empty() {
                verdict.empty = carried;
            } else {
                verdict.filled = carried;
            }
        }
        Ok(verdict)
    }
}

/// `table` as the whole of `document`'s text.
#[inline(never)]
fn table_alone(document: &mut Document, table: Table) {
    document.sections.push(Section {
        blocks: vec![Block::Table(Box::new(table))],
        ..Section::default()
    });
}

fn blank_cell() -> Cell {
    Cell {
        column_span: 1,
        row_span: 1,
        ..Cell::default()
    }
}

/// Whether `cell`, in the first row of a table or the second, reads back
/// through `shows` as `text` and nothing else, having put nothing
/// outside the table.
fn tried(
    reader: &mut Reader<'_>,
    cell: Cell,
    first_row: bool,
    text: &str,
    shows: Shows<'_>,
) -> bool {
    if !reader.document.floating.is_empty() || !reader.document.footnotes.is_empty() {
        return false;
    }
    let mut rows = Vec::new();
    if !first_row {
        rows.push(Row {
            cells: vec![blank_cell()],
            height: None,
        });
    }
    rows.push(Row {
        cells: vec![cell],
        height: None,
    });
    let expected = rows.len();
    let table = Table {
        rows,
        header_rows: 1,
        columns: vec![100.0],
        ..Table::default()
    };
    table_alone(&mut reader.document, table);
    let shown = shows(&reader.document);
    reader.document.sections.clear();
    let Some(shown) = shown else {
        return false;
    };
    shown.len() == expected
        && shown
            .iter()
            .enumerate()
            .all(|(index, row)| match row.as_slice() {
                [only] if index + 1 == expected => only == text,
                [only] => only.is_empty(),
                _ => false,
            })
}

/// A `TSWP.StorageArchive`'s one text, with every other field appended
/// to `signature` as it is encoded. `None` unless the storage is of the
/// kind whose reading does not depend on what the text says: one text,
/// and besides it numbers, references, and attribute tables whose every
/// entry is at character 0.
fn storage_parts<'a>(
    payload: &'a [u8],
    text_field: u32,
    signature: &mut Vec<u8>,
) -> Option<&'a str> {
    let mut text = None;
    let mut reader = FieldReader::new(payload);
    let mut start = 0usize;
    while let Some(field) = reader.next() {
        let field = field.ok()?;
        let end = reader.position();
        if field.number == text_field {
            match field.value {
                Value::Bytes(bytes) if text.is_none() => {
                    text = Some(std::str::from_utf8(bytes).ok()?)
                }
                _ => return None,
            }
        } else {
            let settled = match field.value {
                Value::Varint(_) | Value::Fixed32(_) | Value::Fixed64(_) => true,
                Value::Bytes(bytes) => starts_at_zero(bytes),
                Value::Group(_) => false,
            };
            if !settled {
                return None;
            }
            signature.extend_from_slice(&payload[start..end]);
        }
        start = end;
    }
    text
}

/// Whether a storage's field is a message of numbers (a reference) or an
/// attribute table whose entries (field 1) all begin with character
/// index (field 1) 0.
fn starts_at_zero(bytes: &[u8]) -> bool {
    for field in FieldReader::new(bytes) {
        let Ok(field) = field else {
            return false;
        };
        match field.value {
            Value::Varint(_) | Value::Fixed32(_) | Value::Fixed64(_) => {}
            Value::Bytes(entry) if field.number == 1 => {
                let first = FieldReader::new(entry).next();
                let at_zero = matches!(
                    first,
                    Some(Ok(crate::io::protobuf::Field {
                        number: 1,
                        value: Value::Varint(0),
                    }))
                );
                if !at_zero {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// Text that the Markdown writer writes as it is and the parser reads
/// back as it is, whatever marks stand around it: no character either
/// escapes or reads as markup, nothing an address could start with, no
/// space at either end, and no character a line or a storage treats
/// specially.
pub(crate) fn is_simple(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.first() == Some(&b' ') || bytes.last() == Some(&b' ') {
        return false;
    }
    let mut ascii = true;
    for (index, byte) in bytes.iter().enumerate() {
        ascii &= *byte < 0x80;
        let head = &bytes[..index];
        let ends_with = |word: &[u8]| {
            head.len() >= word.len() && head[head.len() - word.len()..].eq_ignore_ascii_case(word)
        };
        let marked = match byte {
            b'\\' | b'`' | b'*' | b'_' | b'~' | b'[' | b']' | b'<' | b'&' | b'@' | b'|' => true,
            0..=0x1F | 0x7F => true,
            // A scheme's colon, and the dot of `www.`.
            b':' => {
                bytes[index + 1..].starts_with(b"//")
                    || [&b"http"[..], b"https", b"ftp", b"mailto", b"xmpp"]
                        .iter()
                        .any(|scheme| ends_with(scheme))
            }
            b'.' => ends_with(b"www"),
            _ => false,
        };
        if marked {
            return false;
        }
    }
    ascii
        || !text.chars().any(|character| {
            !character.is_ascii() && character.is_whitespace()
                || matches!(
                    character,
                    '\u{80}'..='\u{A0}'
                        | '\u{200B}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2060}'..='\u{206F}'
                        | '\u{FEFF}'
                        | '\u{FFF9}'..='\u{FFFF}'
                )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_text_has_nothing_markdown_reads() {
        for text in [
            "Lisbon",
            "1234.5",
            "2024-08-08",
            "Alpha Beta",
            "é ü 東京",
            "a.b:c",
            "x!",
        ] {
            assert!(is_simple(text), "{text:?}");
        }
        let marked = [
            " a",
            "a ",
            "a*b",
            "a_b",
            "a|b",
            "a\\b",
            "a`b",
            "a[b",
            "a]b",
            "a<b",
            "a&b",
            "a@b.c",
            "a~b",
            "http://x",
            "see https://x.y",
            "www.example",
            "WWW.x",
            "mailto:x",
            "a\tb",
            "a\nb",
            "a\u{a0}b",
            "a\u{2028}b",
            "a\u{fffc}",
            "x://y",
        ];
        for text in marked {
            assert!(!is_simple(text), "{text:?}");
        }
        assert!(is_simple(SAMPLE));
    }

    #[test]
    fn a_storage_is_its_text_and_what_stays_the_same() {
        // text (3) "Hi", kind (1) 5, a table (5) with one entry at 0.
        let payload = [
            0x08, 0x05, 0x1A, 0x02, b'H', b'i', 0x2A, 0x06, 0x0A, 0x04, 0x08, 0x00, 0x12, 0x00,
        ];
        let mut signature = Vec::new();
        assert_eq!(storage_parts(&payload, 3, &mut signature), Some("Hi"));
        assert_eq!(signature.len(), payload.len() - 4);
        // An entry past character 0 depends on the text's length.
        let mut later = payload;
        later[11] = 0x02;
        signature.clear();
        assert_eq!(storage_parts(&later, 3, &mut signature), None);
        // Two texts, or none, are not this kind.
        let two = [0x1A, 0x01, b'a', 0x1A, 0x01, b'b'];
        assert_eq!(storage_parts(&two, 3, &mut signature), None);
        assert_eq!(storage_parts(&[0x08, 0x05], 3, &mut signature), None);
    }

    #[test]
    fn cells_are_the_text_between_their_ends() {
        let cells = Cells {
            text: "xyabcde",
            start: 2,
            ends: &[4, 4, 7],
        };
        assert_eq!(cells.iter().collect::<Vec<_>>(), ["ab", "", "cde"]);
    }
}
