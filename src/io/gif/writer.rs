//! Writes a GIF a frame at a time. Each frame stores the rectangle that
//! changed (`image::animation::Planner`), what did not change in it as the
//! transparent index, in the shared palette when that has its colours, in
//! its own exact one when 256 do, and otherwise in one chosen for what is
//! drawn (`palette`), dithered.

use std::io::{self, Write};

use super::compress;
use super::palette::{LEFT, Line, Mapper, Quantizer, Rgb, channels, distance, numbered};
use crate::format::{Dither, Effort};
use crate::image::animation::{Disposal, Frame, FrameSink, Patch, Rect};
use crate::image::planner::{Clock, ColorSet, Extent, Piece, Planner, Rules, invalid};

/// How a GIF is written.
#[derive(Debug, Clone)]
pub struct GifOptions {
    /// How many times it plays; 0 is without end.
    pub plays: u32,
    /// 1 to 100, for frames of more colours than their palette: how much
    /// worse than the best new colour what is already shown may be and still
    /// be left, and how strongly errors are diffused. Frames whose colours
    /// fit are always exact.
    pub quality: u8,
    pub dither: Dither,
    pub effort: Effort,
    /// The most colours of a palette, 2 to 256, not counting transparency.
    pub colors: u16,
    /// 0 to 200: how much a pixel's colour may change for a smaller file: up
    /// to 0.6 of 256 levels each, and that only where it saves enough. 0
    /// changes none.
    pub lossy: u8,
    /// A palette for every frame, RGBA, written as it is given, in its order,
    /// 256 colours at most. Alpha under 128 is the transparent colour; with
    /// none, one is added past the end when there is room.
    pub palette: Vec<[u8; 4]>,
    /// Leaves out a frame the same as the one before it, which is then
    /// shown for the time of both.
    pub merges: bool,
}

impl Default for GifOptions {
    fn default() -> GifOptions {
        GifOptions {
            plays: 0,
            quality: super::DEFAULT_QUALITY,
            dither: Dither::default(),
            effort: Effort::default(),
            colors: 256,
            lossy: 0,
            palette: Vec::new(),
            merges: false,
        }
    }
}

/// A GIF written a frame at a time.
pub struct GifWriter<'a> {
    planner: Planner,
    /// The colours observed for a shared palette, and all of them while they
    /// are few.
    observed: Option<(Quantizer, Option<ColorSet>)>,
    has_frames: bool,
    out: Out<'a>,
}

/// Everything behind the planner: what turns pieces into bytes.
struct Out<'a> {
    sink: Box<dyn Write + 'a>,
    width: u32,
    height: u32,
    options: GifOptions,
    clock: Clock,
    /// The table in the header. `is_only`: every frame is set in it.
    shared: Option<Table>,
    is_only: bool,
    /// Sets frames in the shared table when that is the only one.
    mapper: Option<Mapper>,
    is_started: bool,
    quantizer: Quantizer,
    encoder: compress::Encoder,
    searcher: compress::Searcher,
    /// The shared table's.
    distances: Option<Distances>,
    /// What the viewer sees without the frame at hand, once that is not what
    /// the source has.
    shown: Vec<u32>,
    drawn: Drawn,
    bytes: Vec<u8>,
    reduced_frames: u32,
    has_lossy: bool,
}

/// The frame at hand: its rectangle, and for each pixel the index it is
/// drawn as and what leaving it costs (`compress::Choices`).
#[derive(Default)]
struct Drawn {
    /// How near what is shown must be to a drawn pixel's colour to do for
    /// it, zero without `lossy`.
    limit: u32,
    rect: Rect,
    indexes: Vec<u8>,
    leave: Vec<u16>,
    leaves: bool,
}

/// A colour table.
struct Table {
    set: ColorSet,
    /// The entries, zero for a transparent one.
    colors: Vec<u32>,
    transparent: Option<u8>,
    /// The bits an index into it takes.
    bits: u32,
}

impl Table {
    /// A table of opaque `colors` with room for a transparent index, unless
    /// they are 256.
    fn new(colors: Vec<u32>) -> Table {
        let transparent = u8::try_from(colors.len()).ok();
        Table::with(colors, transparent)
    }

    fn with(colors: Vec<u32>, transparent: Option<u8>) -> Table {
        let mut set = ColorSet::new();
        for (index, color) in (0u8..=255).zip(&colors) {
            set.place(*color, index);
        }
        let count = transparent.map_or(0, |index| usize::from(index) + 1);
        Table {
            set,
            bits: table_bits(count.max(colors.len())),
            colors,
            transparent,
        }
    }

    /// The opaque colours with their indexes.
    fn opaque(&self) -> Vec<(u8, Rgb)> {
        (0u8..=255)
            .zip(&self.colors)
            .filter(|(_, color)| **color != 0)
            .map(|(index, color)| {
                let [red, green, blue, _] = color.to_le_bytes();
                (index, [red, green, blue])
            })
            .collect()
    }
}

fn opaque_word([red, green, blue]: Rgb) -> u32 {
    u32::from_le_bytes([red, green, blue, 255])
}

/// The most a GIF plays: once, and as often again as 16 bits hold.
const MOST_PLAYS: u32 = 65_536;

impl<'a> GifWriter<'a> {
    pub fn new(
        sink: impl Write + 'a,
        width: u32,
        height: u32,
        options: GifOptions,
    ) -> io::Result<GifWriter<'a>> {
        GifWriter::open(Box::new(sink), width, height, options)
    }

    fn open(
        sink: Box<dyn Write + 'a>,
        width: u32,
        height: u32,
        options: GifOptions,
    ) -> io::Result<GifWriter<'a>> {
        if width == 0 || height == 0 || width > 65_535 || height > 65_535 {
            return Err(invalid("a GIF holds 1 to 65535 pixels on a side"));
        }
        if options.palette.len() > 256 {
            return Err(invalid("a GIF's palette holds 256 colours at most"));
        }
        let rules = Rules {
            draws_transparent: false,
            restores: true,
            step: 1,
            binary_alpha: true,
        };
        let mut planner = Planner::new(width, height, rules)?;
        planner.merges = options.merges;
        let shared = (!options.palette.is_empty()).then(|| {
            let colors: Vec<u32> = options
                .palette
                .iter()
                .map(|[red, green, blue, alpha]| match alpha {
                    0..128 => 0,
                    _ => opaque_word([*red, *green, *blue]),
                })
                .collect();
            let place = colors.iter().position(|color| *color == 0);
            let transparent = u8::try_from(place.unwrap_or(colors.len())).ok();
            Table::with(colors, transparent)
        });
        Ok(GifWriter {
            planner,
            observed: None,
            has_frames: false,
            out: Out {
                sink,
                width,
                height,
                is_only: shared.is_some(),
                shared,
                mapper: None,
                clock: Clock::new(100, 65_535),
                is_started: false,
                quantizer: Quantizer::new(),
                encoder: compress::Encoder::new(),
                searcher: compress::Searcher::new(),
                distances: None,
                shown: Vec::new(),
                drawn: Drawn {
                    limit: lossy_limit(u32::from(options.lossy.min(200))),
                    ..Drawn::default()
                },
                bytes: Vec::new(),
                reduced_frames: 0,
                has_lossy: false,
                options,
            },
        })
    }
}

/// The bits of the smallest colour table with `count` entries.
fn table_bits(count: usize) -> u32 {
    let mut bits = 1;
    while (1 << bits) < count {
        bits += 1;
    }
    bits
}

impl Out<'_> {
    /// The most colours of a palette.
    fn most(&self) -> usize {
        usize::from(self.options.colors.clamp(2, 256))
    }

    fn rounds(&self) -> usize {
        match self.options.effort {
            Effort::Fast => 1,
            Effort::Balanced => 4,
            Effort::Max => 16,
        }
    }

    fn new_mapper(&self, palette: Vec<(u8, Rgb)>) -> Mapper {
        let quality = i32::from(self.options.quality.clamp(1, 100));
        // Down to half the strength at the lowest quality.
        let strength = 128 + 128 * quality / 100;
        let tolerance = (100 - quality) as f32 * 0.3;
        let is_exact = self.options.effort == Effort::Max;
        Mapper::new(palette, self.options.dither, strength, tolerance, is_exact)
    }

    fn write(&mut self, piece: &Piece<'_>) -> io::Result<()> {
        let local = self.set(piece)?;
        self.bytes.clear();
        if !self.is_started {
            self.is_started = true;
            self.header();
        }
        let Some(table) = local.as_ref().or(self.shared.as_ref()) else {
            return Err(invalid("a GIF frame without a palette"));
        };
        // Where a frame is to be cleared it covers what is; else only what
        // it draws.
        if piece.disposal == Disposal::Keep && !piece.is_first {
            self.drawn.crop();
        }
        let delay = self.clock.units(piece.delay) as u16;
        let disposal = match piece.disposal {
            Disposal::Keep => 1u8,
            Disposal::Background => 2,
            Disposal::Previous => 3,
        };
        let transparent = table.transparent.filter(|_| self.drawn.leaves);
        let flags = (disposal << 2) | u8::from(transparent.is_some());
        let [low, high] = delay.to_le_bytes();
        let index = transparent.unwrap_or(0);
        self.bytes
            .extend_from_slice(&[0x21, 0xf9, 4, flags, low, high, index, 0, 0x2c]);
        let rect = self.drawn.rect;
        for side in [rect.x, rect.y, rect.width, rect.height] {
            self.bytes.extend_from_slice(&(side as u16).to_le_bytes());
        }
        if local.is_some() {
            self.bytes.push(0x80 | (table.bits - 1) as u8);
            write_table(&table.colors, table.bits, &mut self.bytes);
        } else {
            self.bytes.push(0);
        }

        let start = self.bytes.len();
        let is_changed = self.compress(transparent, local.as_ref(), start);
        self.has_lossy |= is_changed;
        self.show(piece, local.as_ref(), is_changed);
        self.sink.write_all(&self.bytes)
    }

    /// Writes the frame's image data after `start` bytes, the shortest of the
    /// ways tried. True when colours were changed for it: `drawn` then has
    /// the indexes written.
    fn compress(&mut self, transparent: Option<u8>, local: Option<&Table>, start: usize) -> bool {
        let Some(table) = local.or(self.shared.as_ref()) else {
            return false;
        };
        let drawn = &mut self.drawn;
        let bits = table.bits;
        let Some(clear) = transparent else {
            self.encoder.encode(&drawn.indexes, bits, &mut self.bytes);
            return false;
        };
        // What is left as it is all transparent.
        let pixels = drawn.indexes.iter().zip(&drawn.leave);
        let plain: Vec<u8> = pixels
            .map(|(index, leave)| if *leave == 0 { clear } else { *index })
            .collect();
        self.encoder.encode(&plain, bits, &mut self.bytes);
        let mut data = Vec::new();
        // Or as its own colour wherever that makes for longer strings.
        let leave = &drawn.leave;
        let lossy = u32::from(self.options.lossy.min(200));
        if lossy == 0 && self.options.effort != Effort::Fast && plain != drawn.indexes {
            self.encoder
                .encode_either(&drawn.indexes, |at| leave[at] == 0, clear, bits, &mut data);
            if data.len() < self.bytes.len() - start {
                self.bytes.truncate(start);
                self.bytes.append(&mut data);
            }
        }
        if lossy == 0 {
            return false;
        }
        // One palette's distances serve every frame set in it.
        let own;
        let distances = match local {
            Some(table) => {
                own = Distances::of(table, lossy);
                &own
            }
            None => self
                .distances
                .get_or_insert_with(|| Distances::of(table, lossy)),
        };
        let choices = compress::Choices {
            indexes: &drawn.indexes,
            leave: &drawn.leave,
            transparent,
            costs: &distances.costs,
            near: &distances.near,
            worth: lossy_worth(lossy),
        };
        let mut chosen = Vec::new();
        self.searcher
            .encode(&mut self.encoder, &choices, bits, &mut chosen, &mut data);
        if data.len() >= self.bytes.len() - start {
            return false;
        }
        self.bytes.truncate(start);
        self.bytes.append(&mut data);
        let is_changed = is_lossy(&chosen, drawn, transparent);
        drawn.indexes = chosen;
        is_changed
    }

    /// Keeps the picture the viewer has once `piece` is disposed of.
    fn show(&mut self, piece: &Piece<'_>, local: Option<&Table>, is_changed: bool) {
        if self.shown.is_empty() {
            if !is_changed && self.reduced_frames == 0 {
                // It is the source's still.
                return;
            }
            self.shown = piece.before.to_vec();
        }
        let width = self.width as usize;
        match piece.disposal {
            Disposal::Previous => {}
            Disposal::Background => {
                for row in piece.rect.rows(self.width, 1) {
                    self.shown[row].fill(0);
                }
            }
            Disposal::Keep => {
                let Some(table) = local.or(self.shared.as_ref()) else {
                    return;
                };
                let rect = self.drawn.rect;
                let transparent = table.transparent.filter(|_| self.drawn.leaves);
                let rows = self.drawn.indexes.chunks_exact(rect.width as usize);
                for (y, indexes) in (rect.y as usize..).zip(rows) {
                    let start = y * width + rect.x as usize;
                    let shown = &mut self.shown[start..start + indexes.len()];
                    for (shown, index) in shown.iter_mut().zip(indexes) {
                        if Some(*index) != transparent {
                            *shown = table.colors.get(usize::from(*index)).copied().unwrap_or(0);
                        }
                    }
                }
            }
        }
    }

    /// Sets a piece in a palette: its indexes in `drawn`, and the table when
    /// it is the frame's own.
    fn set(&mut self, piece: &Piece<'_>) -> io::Result<Option<Table>> {
        // The colours drawn, while they are few enough to be exact, and
        // whether any pixel is left as it is.
        let mut leaves = false;
        let mut colors = Some(ColorSet::new());
        let mut last = 0;
        for (before, after) in piece.rows() {
            for (old, new) in before.iter().zip(after) {
                if old == new {
                    leaves = true;
                } else if *new != last {
                    last = *new;
                    if colors.as_mut().is_some_and(|colors| !colors.add(*new, 256)) {
                        colors = None;
                    }
                }
            }
        }
        let holds = |table: &Table, colors: &ColorSet| {
            (table.transparent.is_some() || !leaves)
                && colors
                    .colors
                    .iter()
                    .all(|color| table.set.index(*color).is_some())
        };
        if let (Some(table), Some(colors)) = (&self.shared, &colors)
            && holds(table, colors)
        {
            self.drawn.exact(piece, table, &self.shown, self.width);
            return Ok(None);
        }
        if self.is_only {
            let Some(table) = self.shared.as_ref() else {
                return Ok(None);
            };
            self.reduced_frames += 1;
            let mut mapper = match self.mapper.take() {
                Some(mapper) => mapper,
                None => {
                    let palette = table.opaque();
                    if palette.is_empty() {
                        return Err(invalid("a GIF's palette has no opaque colour"));
                    }
                    self.new_mapper(palette)
                }
            };
            self.drawn
                .mapped(piece, table, &mut mapper, &self.shown, self.width)?;
            self.mapper = Some(mapper);
            return Ok(None);
        }
        let most = self.most();
        let exact = colors
            .map(|colors| colors.colors)
            .filter(|colors| colors.len() <= most.min(256 - usize::from(leaves)))
            // A frame of 256 colours has no index to spare for what it
            // leaves, and is then drawn whole.
            .or_else(|| every_color(piece).filter(|colors| colors.len() <= most));
        let table = match exact {
            Some(colors) => {
                let table = Table::new(colors);
                self.drawn.exact(piece, &table, &self.shown, self.width);
                table
            }
            None => {
                self.reduced_frames += 1;
                for (before, after) in piece.rows() {
                    for (old, new) in before.iter().zip(after) {
                        if old != new {
                            self.quantizer.add(*new);
                        }
                    }
                }
                // What is shown may do for a pixel that changed: there is
                // always something to leave but in the first frame.
                let room = 256 - usize::from(leaves || !piece.is_first);
                let palette = self.quantizer.palette(most.min(room), self.rounds());
                let mut mapper = self.new_mapper(numbered(&palette));
                let table = Table::new(palette.into_iter().map(opaque_word).collect());
                self.drawn
                    .mapped(piece, &table, &mut mapper, &self.shown, self.width)?;
                table
            }
        };
        if !self.is_started && self.shared.is_none() {
            // The first frame's palette is the shared one: later frames may
            // do with it.
            self.shared = Some(table);
            return Ok(None);
        }
        Ok(Some(table))
    }

    fn header(&mut self) {
        let out = &mut self.bytes;
        out.extend_from_slice(b"GIF89a");
        out.extend_from_slice(&(self.width as u16).to_le_bytes());
        out.extend_from_slice(&(self.height as u16).to_le_bytes());
        let shared = self.shared.as_ref();
        let (colors, bits) = shared.map_or((&[][..], 1), |table| (&table.colors, table.bits));
        out.extend_from_slice(&[0xf0 | (bits - 1) as u8, 0, 0]);
        write_table(colors, bits, out);
        if self.options.plays != 1 {
            let repeats = match self.options.plays {
                0 => 0,
                plays => (plays.min(MOST_PLAYS) - 1) as u16,
            };
            let [low, high] = repeats.to_le_bytes();
            out.extend_from_slice(b"\x21\xff\x0bNETSCAPE2.0\x03\x01");
            out.extend_from_slice(&[low, high, 0]);
        }
    }
}

/// The colours of every pixel of a piece's rectangle, when they are 256 or
/// fewer and none is transparent.
fn every_color(piece: &Piece<'_>) -> Option<Vec<u32>> {
    let mut colors = ColorSet::new();
    let mut last = 0;
    for (_, after) in piece.rows() {
        for color in after {
            if *color == 0 {
                return None;
            }
            if *color != last {
                last = *color;
                if !colors.add(*color, 256) {
                    return None;
                }
            }
        }
    }
    Some(colors.colors)
}

/// Whether an index written shows another colour than the one wanted.
fn is_lossy(chosen: &[u8], drawn: &Drawn, transparent: Option<u8>) -> bool {
    chosen
        .iter()
        .zip(&drawn.indexes)
        .zip(&drawn.leave)
        .any(|((chosen, wanted), leave)| {
            chosen != wanted && !(Some(*chosen) == transparent && *leave == 0)
        })
}

/// A table's colours held against each other for `compress::Searcher`: what
/// each index costs in another's place, up to `lossy`'s limit, and for each
/// those that may stand for it.
struct Distances {
    costs: Vec<u16>,
    near: Vec<Vec<u8>>,
}

impl Distances {
    fn of(table: &Table, lossy: u32) -> Distances {
        let limit = lossy_limit(lossy);
        let mut costs = vec![compress::NEVER; 1 << 16];
        let mut near = Vec::with_capacity(table.colors.len() + 1);
        for (index, color) in table.colors.iter().enumerate() {
            // The distance above the index, which sorts as the two would.
            let mut row: Vec<u32> = Vec::new();
            for (other_index, other) in (0u8..=255).zip(&table.colors) {
                let apart = apart(*color, *other);
                if *color != 0 && *other != 0 && apart <= limit {
                    costs[index * 256 + usize::from(other_index)] = apart as u16;
                    row.push(apart << 8 | u32::from(other_index));
                }
            }
            row.sort_unstable();
            near.push(row.into_iter().map(|packed| packed as u8).collect());
        }
        // The transparent index past the colours, which has no list.
        near.push(Vec::new());
        Distances { costs, near }
    }
}

/// The farthest colour `lossy` lets stand for another: 0.6 levels a channel
/// each, squared.
fn lossy_limit(lossy: u32) -> u32 {
    lossy * lossy * 9 / 25
}

/// What a pixel may cost for a string to be a pixel longer: at 40, some
/// seven levels a channel.
fn lossy_worth(lossy: u32) -> i64 {
    i64::from(lossy * lossy / 20).max(1)
}

/// How far two opaque colours are, weighted for the eye: a squared distance
/// a channel.
fn apart(one: u32, other: u32) -> u32 {
    let [red, green, blue, _] = other.to_le_bytes();
    distance(channels(one), [red, green, blue]) as u32 / 11
}

impl Drawn {
    fn start(&mut self, piece: &Piece<'_>) {
        self.rect = piece.rect;
        self.leaves = false;
        self.indexes.clear();
        self.leave.clear();
    }

    /// Adds a pixel to draw where `shown` is.
    fn draw(&mut self, table: &Table, index: u8, shown: u32) {
        self.indexes.push(index);
        let color = table.colors.get(usize::from(index)).copied().unwrap_or(0);
        let near = self.limit > 0 && shown != 0 && table.transparent.is_some();
        let cost = Some(apart(color, shown)).filter(|cost| near && *cost <= self.limit);
        self.leaves |= cost.is_some();
        self.leave
            .push(cost.map_or(compress::NEVER, |cost| cost.max(1) as u16));
    }

    /// Adds a pixel left as it is shown: as the transparent index, or the
    /// index of its own colour where there is one.
    fn leave(&mut self, table: &Table, shown: u32) -> io::Result<()> {
        let own = table.set.index(shown);
        match (table.transparent, own) {
            (Some(transparent), own) => {
                self.leaves = true;
                self.indexes.push(own.unwrap_or(transparent));
                self.leave.push(0);
            }
            (None, Some(own)) => {
                self.indexes.push(own);
                self.leave.push(compress::NEVER);
            }
            (None, None) => {
                return Err(invalid(
                    "a frame is partly transparent and the GIF's palette has no transparent colour",
                ));
            }
        }
        Ok(())
    }

    /// Indexes a piece whose colours the table has.
    fn exact(&mut self, piece: &Piece<'_>, table: &Table, shown: &[u32], width: u32) {
        self.start(piece);
        let mut last = (0, None);
        for (row, (before, after)) in piece.rect.rows(width, 1).zip(piece.rows()) {
            let shown = shown.get(row).unwrap_or(before);
            for ((old, new), shown) in before.iter().zip(after).zip(shown) {
                if *new != last.0 {
                    last = (*new, table.set.index(*new));
                }
                match last.1 {
                    Some(index) if (old != new && new != shown) || table.transparent.is_none() => {
                        self.draw(table, index, *shown);
                    }
                    _ => {
                        // Cannot fail: such a table was not taken.
                        let _ = self.leave(table, *shown);
                    }
                }
            }
        }
    }

    /// Indexes a piece in a table that lacks some of its colours.
    fn mapped(
        &mut self,
        piece: &Piece<'_>,
        table: &Table,
        mapper: &mut Mapper,
        shown: &[u32],
        width: u32,
    ) -> io::Result<()> {
        self.start(piece);
        let length = piece.rect.width as usize;
        let mut indexes = vec![0u16; length];
        mapper.start(length);
        let rows = piece.rect.rows(width, 1).zip(piece.rows());
        for (y, (row, (before, after))) in (piece.rect.y as usize..).zip(rows) {
            let shown = shown.get(row).unwrap_or(before);
            let line = Line {
                before,
                after,
                shown,
                x: piece.rect.x as usize,
                y,
            };
            mapper.row(&line, &mut indexes);
            for (index, shown) in indexes.iter().zip(shown) {
                if *index == LEFT {
                    self.leave(table, *shown)?;
                } else {
                    self.draw(table, *index as u8, *shown);
                }
            }
        }
        Ok(())
    }

    /// Cuts the rectangle to the pixels that are drawn, a pixel at least.
    fn crop(&mut self) {
        let width = self.rect.width as usize;
        let mut extent = Extent::NONE;
        for (y, row) in (0..).zip(self.leave.chunks_exact(width)) {
            let drawn = |leave: &u16| *leave != 0;
            if let (Some(first), Some(last)) =
                (row.iter().position(drawn), row.iter().rposition(drawn))
            {
                extent.add(first as u32, y);
                extent.add(last as u32, y);
            }
        }
        let mut cut = extent.rect();
        cut.width = cut.width.max(1);
        cut.height = cut.height.max(1);
        if cut.area() == self.rect.area() {
            return;
        }
        let rows = cut.rows(self.rect.width, 1);
        let (mut indexes, mut leave) = (Vec::new(), Vec::new());
        for row in rows {
            indexes.extend_from_slice(&self.indexes[row.clone()]);
            leave.extend_from_slice(&self.leave[row]);
        }
        self.leaves &= leave.contains(&0);
        self.indexes = indexes;
        self.leave = leave;
        self.rect = Rect {
            x: self.rect.x + cut.x,
            y: self.rect.y + cut.y,
            ..cut
        };
    }
}

/// Writes a colour table of `1 << bits` entries.
fn write_table(colors: &[u32], bits: u32, out: &mut Vec<u8>) {
    let start = out.len();
    for color in colors {
        out.extend_from_slice(&color.to_le_bytes()[..3]);
    }
    out.resize(start + (3 << bits), 0);
}

impl FrameSink for GifWriter<'_> {
    fn observe(&mut self, pixels: &[u8]) -> io::Result<()> {
        if self.has_frames {
            return Err(invalid("frames are observed before the first is written"));
        }
        let size = u64::from(self.out.width) * u64::from(self.out.height) * 4;
        if pixels.len() as u64 != size {
            return Err(invalid("a frame must be width times height RGBA pixels"));
        }
        if self.out.is_only {
            // The palette was given.
            return Ok(());
        }
        let (quantizer, few) = self
            .observed
            .get_or_insert_with(|| (Quantizer::new(), Some(ColorSet::new())));
        let mut last = 0;
        for pixel in pixels.chunks_exact(4) {
            if pixel[3] < 128 {
                continue;
            }
            let color = opaque_word([pixel[0], pixel[1], pixel[2]]);
            quantizer.add(color);
            if color != last {
                last = color;
                if few.as_mut().is_some_and(|few| !few.add(color, 256)) {
                    *few = None;
                }
            }
        }
        Ok(())
    }

    fn frame(&mut self, frame: &Frame<'_>) -> io::Result<()> {
        self.has_frames = true;
        let out = &mut self.out;
        if let Some((mut quantizer, few)) = self.observed.take() {
            // An index is kept for what a frame leaves as it is.
            let most = out.most().min(255);
            let few = few.map(|few| few.colors);
            let colors = few.filter(|few| few.len() <= most).unwrap_or_else(|| {
                let palette = quantizer.palette(most, out.rounds());
                palette.into_iter().map(opaque_word).collect()
            });
            out.shared = Some(Table::new(colors));
            out.is_only = true;
        }
        self.planner.push(frame, &mut |piece| out.write(piece))
    }

    fn finish(&mut self) -> io::Result<Option<Patch>> {
        let out = &mut self.out;
        self.planner.finish(&mut |piece| out.write(piece))?;
        out.sink.write_all(&[0x3b])?;
        out.sink.flush()?;
        Ok(None)
    }

    fn losses(&self) -> Vec<String> {
        let mut losses = Vec::new();
        if self.out.reduced_frames > 0 {
            losses.push(format!(
                "{} with more colours than a GIF frame holds reduced",
                match self.out.reduced_frames {
                    1 => "1 frame".to_string(),
                    count => format!("{count} frames"),
                }
            ));
        }
        if self.out.has_lossy {
            losses.push("colours changed to near ones for a smaller file".to_string());
        }
        if self.planner.is_partly_transparent() {
            losses.push("partly transparent pixels made opaque or fully transparent".to_string());
        }
        if self.out.clock.is_rounded {
            losses
                .push("frame delays rounded to hundredths of a second (at least two)".to_string());
        }
        if self.out.options.plays > MOST_PLAYS {
            losses.push(format!("the animation plays {MOST_PLAYS} times at most"));
        }
        losses
    }
}
