//! Symbols (the shapes of letters, each kept once) and the text regions
//! that place them.

use std::rc::Rc;

use super::arith::{Context, Integers, symbol_id};
use super::huffman::{Bits, Table, standard};
use super::regions::{Generic, fax, generic, generic_contexts, refine, refinement_contexts};
use super::{Arithmetic, Bitmap, Combine, Kept, MOST_PIXELS, Place, Reader, Result, fail};

/// The most symbols a dictionary has, and a text region places.
const MOST: usize = 1 << 20;

type Symbols = Vec<Rc<Bitmap>>;

/// The symbols of the dictionaries referred to, in order.
fn known_symbols(refers: &[u32], kept: &[(u32, Kept)]) -> Symbols {
    let mut symbols = Vec::new();
    for wanted in refers {
        for (number, held) in kept {
            if let (true, Kept::Symbols(held)) = (number == wanted, held) {
                symbols.extend(held.iter().cloned());
            }
        }
    }
    symbols
}

/// Picks Huffman tables by the selectors in a segment's flags; those a
/// file brings are used in the order referred to.
struct Tables<'t> {
    own: Vec<&'t Table>,
    used: usize,
}

impl<'t> Tables<'t> {
    fn new(refers: &[u32], kept: &'t [(u32, Kept)]) -> Tables<'t> {
        let mut own = Vec::new();
        for wanted in refers {
            for (number, held) in kept {
                if let (true, Kept::Table(table)) = (number == wanted, held) {
                    own.push(table);
                }
            }
        }
        Tables { own, used: 0 }
    }

    /// The standard table a selector names, or the file's next.
    fn pick(&mut self, selector: u32, numbers: &[usize]) -> Result<Table> {
        if let Some(number) = numbers.get(selector as usize) {
            return Ok(standard(*number));
        }
        self.used += 1;
        match self.own.get(self.used - 1) {
            Some(table) => Ok((*table).clone()),
            None => fail("a JBIG2 Huffman table is missing"),
        }
    }
}

/// How many bits number `count` symbols.
fn id_length(count: usize) -> u32 {
    match count {
        0 | 1 => 0,
        _ => usize::BITS - (count - 1).leading_zeros(),
    }
}

/// The contexts text is placed with.
struct TextState {
    strip: Integers,
    first: Integers,
    along: Integers,
    within: Integers,
    is_refined: Integers,
    grown: [Integers; 4],
    ids: Vec<Context>,
    refinement: Vec<Context>,
}

impl TextState {
    fn new(id_length: u32) -> TextState {
        TextState {
            strip: Default::default(),
            first: Default::default(),
            along: Default::default(),
            within: Default::default(),
            is_refined: Default::default(),
            grown: Default::default(),
            ids: vec![0; 2 << id_length],
            refinement: refinement_contexts(),
        }
    }
}

/// The Huffman tables text is placed with.
struct TextTables {
    first: Table,
    along: Table,
    strip: Table,
    grown: [Table; 4],
    size: Table,
    ids: Table,
}

/// How a text region is set.
struct Text<'t> {
    count: usize,
    strip_bits: u32,
    refines: bool,
    corner: u32,
    is_turned: bool,
    how: Combine,
    default: u8,
    offset: i32,
    refinement_template: u32,
    refinement_adaptive: &'t [(i64, i64)],
}

enum Source<'s, 'a> {
    Arithmetic(&'s mut Arithmetic<'a>, &'s mut TextState, u32),
    Huffman(&'s mut Bits<'a>, &'s TextTables),
}

fn needed(value: Option<i32>) -> Result<i32> {
    value.map_or_else(|| fail("a JBIG2 mark where a number belongs"), Ok)
}

/// Places symbols (6.4.5).
fn place_text(
    source: &mut Source<'_, '_>,
    (width, height): (usize, usize),
    text: &Text<'_>,
    symbols: &[Rc<Bitmap>],
) -> Result<Bitmap> {
    let mut out = Bitmap::new(width, height, text.default)?;
    let strips = 1i64 << text.strip_bits;
    let down = |source: &mut Source<'_, '_>| -> Result<i64> {
        Ok(i64::from(needed(match source {
            Source::Arithmetic(decoder, state, _) => state.strip.next(decoder),
            Source::Huffman(bits, tables) => tables.strip.next(bits)?,
        })?))
    };
    let mut strip = -down(source)? * strips;
    let mut first = 0i64;
    let mut placed = 0;
    let mut painted = 0u64;
    while placed < text.count {
        strip += down(source)? * strips;
        let start = match source {
            Source::Arithmetic(decoder, state, _) => state.first.next(decoder),
            Source::Huffman(bits, tables) => tables.first.next(bits)?,
        };
        first += i64::from(needed(start)?);
        let mut along = first;
        let mut is_first = true;
        loop {
            if !is_first {
                let step = match source {
                    Source::Arithmetic(decoder, state, _) => state.along.next(decoder),
                    Source::Huffman(bits, tables) => tables.along.next(bits)?,
                };
                let Some(step) = step else {
                    break;
                };
                along += i64::from(step) + i64::from(text.offset);
            }
            is_first = false;
            if placed >= text.count {
                break;
            }
            let within = if text.strip_bits == 0 {
                0
            } else {
                match source {
                    Source::Arithmetic(decoder, state, _) => needed(state.within.next(decoder))?,
                    Source::Huffman(bits, _) => bits.bits(text.strip_bits)? as i32,
                }
            };
            let across = strip + i64::from(within);
            let id = match source {
                Source::Arithmetic(decoder, state, length) => {
                    symbol_id(decoder, &mut state.ids, *length)
                }
                Source::Huffman(bits, tables) => needed(tables.ids.next(bits)?)? as usize,
            };
            let Some(symbol) = symbols.get(id) else {
                return fail("a JBIG2 symbol that is not there");
            };
            let is_refined = text.refines
                && match source {
                    Source::Arithmetic(decoder, state, _) => {
                        needed(state.is_refined.next(decoder))? != 0
                    }
                    Source::Huffman(bits, _) => bits.bit()? == 1,
                };
            let symbol = if is_refined {
                Rc::new(refined(source, symbol, text)?)
            } else {
                Rc::clone(symbol)
            };
            let (wide, high) = (symbol.width as i64, symbol.height as i64);
            painted += (wide * high) as u64;
            if painted > 16 * MOST_PIXELS {
                return fail("JBIG2 text is too large");
            }
            // Corners: 0 bottom left, 1 top left, 2 bottom right, 3 top right.
            let length = if text.is_turned { high } else { wide };
            let goes_before = if text.is_turned {
                matches!(text.corner, 0 | 2)
            } else {
                text.corner >= 2
            };
            if goes_before {
                along += length - 1;
            }
            let (x, y) = if text.is_turned {
                (across, along)
            } else {
                (along, across)
            };
            let left = if text.corner >= 2 { x - wide + 1 } else { x };
            let top = if matches!(text.corner, 0 | 2) {
                y - high + 1
            } else {
                y
            };
            out.combine(&symbol, left, top, text.how);
            if !goes_before {
                along += length - 1;
            }
            placed += 1;
        }
    }
    Ok(out)
}

/// A symbol drawn anew by how it differs from the one kept.
fn refined(source: &mut Source<'_, '_>, symbol: &Bitmap, text: &Text<'_>) -> Result<Bitmap> {
    let mut grown = [0i32; 4];
    match source {
        Source::Arithmetic(decoder, state, _) => {
            for (value, integers) in grown.iter_mut().zip(&mut state.grown) {
                *value = needed(integers.next(decoder))?;
            }
        }
        Source::Huffman(bits, tables) => {
            for (value, table) in grown.iter_mut().zip(&tables.grown) {
                *value = needed(table.next(bits)?)?;
            }
        }
    }
    let [wider, higher, dx, dy] = grown.map(i64::from);
    let side = |side: usize, more: i64| {
        let side = side as i64 + more;
        if (0..1 << 16).contains(&side) {
            Ok(side as usize)
        } else {
            fail("a JBIG2 symbol is out of range")
        }
    };
    let size = (side(symbol.width, wider)?, side(symbol.height, higher)?);
    let place = ((wider >> 1) + dx, (higher >> 1) + dy);
    let run = |decoder: &mut Arithmetic<'_>, contexts: &mut [Context]| {
        refine(
            decoder,
            contexts,
            size,
            symbol,
            place,
            text.refinement_template,
            false,
            text.refinement_adaptive,
        )
    };
    match source {
        Source::Arithmetic(decoder, state, _) => run(decoder, &mut state.refinement),
        Source::Huffman(bits, tables) => {
            let length = needed(tables.size.next(bits)?)?.max(0) as usize;
            bits.align();
            let data = bits.rest();
            let mut decoder = Arithmetic::new(&data[..length.min(data.len())]);
            let made = run(&mut decoder, &mut refinement_contexts())?;
            bits.at += 8 * length;
            Ok(made)
        }
    }
}

pub fn text_region(
    reader: &mut Reader<'_>,
    place: &Place,
    refers: &[u32],
    kept: &[(u32, Kept)],
) -> Result<Bitmap> {
    let flags = reader.number(2)?;
    let is_huffman = flags & 1 != 0;
    let refines = flags & 2 != 0;
    let choices = if is_huffman { reader.number(2)? } else { 0 };
    let refinement_template = flags >> 15 & 1;
    let adaptive = reader.pixels(if refines && refinement_template == 0 {
        2
    } else {
        0
    })?;
    let count = reader.number(4)? as usize;
    if count > MOST {
        return fail("JBIG2 text is too long");
    }
    let symbols = known_symbols(refers, kept);
    // A signed number of five bits.
    let offset = ((flags >> 10 & 31) as i32) << 27 >> 27;
    let text = Text {
        count,
        strip_bits: flags >> 2 & 3,
        refines,
        corner: flags >> 4 & 3,
        is_turned: flags & 0x40 != 0,
        how: Combine::of(flags >> 7 & 3),
        default: (flags >> 9 & 1) as u8,
        offset,
        refinement_template,
        refinement_adaptive: &adaptive,
    };
    let size = (place.width, place.height);
    if !is_huffman {
        let length = id_length(symbols.len());
        let mut decoder = Arithmetic::new(reader.rest());
        let mut state = TextState::new(length);
        let mut source = Source::Arithmetic(&mut decoder, &mut state, length);
        return place_text(&mut source, size, &text, &symbols);
    }
    let mut tables = Tables::new(refers, kept);
    let first = tables.pick(choices & 3, &[6, 7])?;
    let along = tables.pick(choices >> 2 & 3, &[8, 9, 10])?;
    let strip = tables.pick(choices >> 4 & 3, &[11, 12, 13])?;
    let grown = [
        tables.pick(choices >> 6 & 3, &[14, 15])?,
        tables.pick(choices >> 8 & 3, &[14, 15])?,
        tables.pick(choices >> 10 & 3, &[14, 15])?,
        tables.pick(choices >> 12 & 3, &[14, 15])?,
    ];
    let sizes = tables.pick(choices >> 14 & 1, &[1])?;
    let mut bits = Bits::new(reader.rest());
    let ids = id_table(&mut bits, symbols.len())?;
    let tables = TextTables {
        first,
        along,
        strip,
        grown,
        size: sizes,
        ids,
    };
    let mut source = Source::Huffman(&mut bits, &tables);
    place_text(&mut source, size, &text, &symbols)
}

/// The codes symbols go by in a text region, themselves coded (7.4.3.1.7).
fn id_table(bits: &mut Bits<'_>, count: usize) -> Result<Table> {
    let mut lengths = [0u32; 35];
    for length in &mut lengths {
        *length = bits.bits(4)?;
    }
    let runs = Table::of_lengths(&lengths);
    let mut ids: Vec<u32> = Vec::with_capacity(count.min(MOST));
    while ids.len() < count {
        let code = needed(runs.next(bits)?)? as u32;
        let (value, times) = match code {
            0..=31 => (code, 1),
            32 => {
                let Some(before) = ids.last().copied() else {
                    return fail("a JBIG2 code length repeats nothing");
                };
                (before, bits.bits(2)? + 3)
            }
            33 => (0, bits.bits(3)? + 3),
            _ => (0, bits.bits(7)? + 11),
        };
        for _ in 0..times {
            ids.push(value);
        }
    }
    ids.truncate(count);
    bits.align();
    Ok(Table::of_lengths(&ids))
}

pub fn dictionary(
    reader: &mut Reader<'_>,
    refers: &[u32],
    kept: &[(u32, Kept)],
) -> Result<Symbols> {
    let flags = reader.number(2)?;
    let is_huffman = flags & 1 != 0;
    let refines = flags & 2 != 0;
    if flags & 0x100 != 0 {
        return fail("a JBIG2 dictionary goes on with another's contexts: not supported");
    }
    let template = flags >> 10 & 3;
    let refinement_template = flags >> 12 & 1;
    let adaptive = match (is_huffman, template) {
        (true, _) => Vec::new(),
        (false, 0) => reader.pixels(4)?,
        (false, _) => reader.pixels(1)?,
    };
    let refinement_adaptive = reader.pixels(if refines && refinement_template == 0 {
        2
    } else {
        0
    })?;
    let exported = reader.number(4)? as usize;
    let count = reader.number(4)? as usize;
    let mut symbols = known_symbols(refers, kept);
    let old = symbols.len();
    if count > MOST || exported > old + count {
        return fail("a JBIG2 symbol dictionary is out of range");
    }
    let mut tables = Tables::new(refers, kept);
    let (heights, widths, sizes, instances) = if is_huffman {
        (
            tables.pick(flags >> 2 & 3, &[4, 5])?,
            tables.pick(flags >> 4 & 3, &[2, 3])?,
            tables.pick(flags >> 6 & 1, &[1])?,
            tables.pick(flags >> 7 & 1, &[1])?,
        )
    } else {
        let any = standard(1);
        (any.clone(), any.clone(), any.clone(), any)
    };
    let data = reader.rest();
    let mut decoder = Arithmetic::new(data);
    let mut bits = Bits::new(data);
    let mut contexts = generic_contexts();
    let mut height_numbers = Integers::default();
    let mut width_numbers = Integers::default();
    let mut instance_numbers = Integers::default();
    let mut export_numbers = Integers::default();
    let length = id_length(old + count);
    // Text inside a dictionary is Huffman coded by symbols' plain numbers.
    let mut state = TextState::new(length);
    let inner_tables = TextTables {
        first: standard(6),
        along: standard(8),
        strip: standard(11),
        grown: [standard(15), standard(15), standard(15), standard(15)],
        size: standard(1),
        ids: Table::of_lengths(&vec![
            length.max(1);
            if is_huffman && refines {
                old + count
            } else {
                0
            }
        ]),
    };
    let mut held = 0u64;
    let mut height = 0i64;
    while symbols.len() < old + count {
        let more = if is_huffman {
            heights.next(&mut bits)?
        } else {
            height_numbers.next(&mut decoder)
        };
        height += i64::from(needed(more)?);
        if !(0..1 << 16).contains(&height) {
            return fail("a JBIG2 symbol is out of range");
        }
        let (mut width, mut total) = (0i64, 0i64);
        // The widths of a class whose symbols come as one picture.
        let mut class: Vec<i64> = Vec::new();
        loop {
            let more = if is_huffman {
                widths.next(&mut bits)?
            } else {
                width_numbers.next(&mut decoder)
            };
            let Some(more) = more else {
                break;
            };
            if symbols.len() + class.len() >= old + count {
                return fail("a JBIG2 dictionary has more symbols than it says");
            }
            width += i64::from(more);
            total += width;
            if !(0..1 << 16).contains(&width) {
                return fail("a JBIG2 symbol is out of range");
            }
            held += (width * height) as u64;
            if held > MOST_PIXELS {
                return fail("a JBIG2 dictionary's symbols are too large");
            }
            let size = (width as usize, height as usize);
            if is_huffman && !refines {
                class.push(width);
                continue;
            }
            if !refines {
                let coding = Generic {
                    template,
                    typical: false,
                    adaptive: &adaptive,
                    skip: None,
                };
                let symbol = generic(&mut decoder, &mut contexts, size, &coding)?;
                symbols.push(Rc::new(symbol));
                continue;
            }
            // Drawn from symbols there are already.
            let count_here = if is_huffman {
                instances.next(&mut bits)?
            } else {
                instance_numbers.next(&mut decoder)
            };
            let count_here = needed(count_here)?;
            let text = Text {
                count: count_here.max(0) as usize,
                strip_bits: 0,
                refines: true,
                corner: 1,
                is_turned: false,
                how: Combine::Or,
                default: 0,
                offset: 0,
                refinement_template,
                refinement_adaptive: &refinement_adaptive,
            };
            let mut source = if is_huffman {
                Source::Huffman(&mut bits, &inner_tables)
            } else {
                Source::Arithmetic(&mut decoder, &mut state, length)
            };
            let symbol = if count_here == 1 {
                one_refined(&mut source, &symbols, size, &text, length)?
            } else {
                place_text(&mut source, size, &text, &symbols)?
            };
            symbols.push(Rc::new(symbol));
        }
        if is_huffman && !refines {
            let length = needed(sizes.next(&mut bits)?)?.max(0) as usize;
            bits.align();
            let data = bits.rest();
            let whole = (total.max(0) as usize, height as usize);
            let picture = if length == 0 {
                // Kept as it is, rows on whole bytes.
                let stride = whole.0.div_ceil(8);
                let mut picture = Bitmap::new(whole.0, whole.1, 0)?;
                for row in 0..whole.1 {
                    for column in 0..whole.0 {
                        let byte = data.get(row * stride + column / 8).copied().unwrap_or(0);
                        picture.bits[row * whole.0 + column] = byte >> (7 - column % 8) & 1;
                    }
                }
                bits.at += 8 * stride * whole.1;
                picture
            } else {
                let data = &data[..length.min(data.len())];
                bits.at += 8 * length;
                fax(data, whole.0, whole.1)?.0
            };
            let mut left = 0;
            for width in class {
                let mut symbol = Bitmap::new(width as usize, height as usize, 0)?;
                symbol.combine(&picture, -left, 0, Combine::Replace);
                symbols.push(Rc::new(symbol));
                left += width;
            }
        }
    }
    // Which are handed on: runs of kept back and exported in turn.
    let mut out = Vec::with_capacity(exported);
    let (mut at, mut is_exported) = (0usize, false);
    let one = standard(1);
    let mut turns = 0;
    while at < symbols.len() {
        let run = if is_huffman {
            one.next(&mut bits)?
        } else {
            export_numbers.next(&mut decoder)
        };
        let run = needed(run)?.max(0) as usize;
        let end = at.saturating_add(run).min(symbols.len());
        if is_exported {
            out.extend(symbols[at..end].iter().cloned());
        }
        at = end;
        is_exported = !is_exported;
        turns += 1;
        if turns > 2 * MOST {
            return fail("a JBIG2 dictionary exports nothing");
        }
    }
    Ok(out)
}

/// A symbol that is one other, refined (6.5.8.2.2).
fn one_refined(
    source: &mut Source<'_, '_>,
    symbols: &[Rc<Bitmap>],
    size: (usize, usize),
    text: &Text<'_>,
    length: u32,
) -> Result<Bitmap> {
    let (id, dx, dy) = match source {
        Source::Arithmetic(decoder, state, _) => (
            symbol_id(decoder, &mut state.ids, length),
            needed(state.grown[2].next(decoder))?,
            needed(state.grown[3].next(decoder))?,
        ),
        Source::Huffman(bits, tables) => (
            bits.bits(length)? as usize,
            needed(tables.grown[2].next(bits)?)?,
            needed(tables.grown[3].next(bits)?)?,
        ),
    };
    let Some(symbol) = symbols.get(id) else {
        return fail("a JBIG2 symbol that is not there");
    };
    let place = (i64::from(dx), i64::from(dy));
    let run = |decoder: &mut Arithmetic<'_>, contexts: &mut [Context]| {
        refine(
            decoder,
            contexts,
            size,
            symbol,
            place,
            text.refinement_template,
            false,
            text.refinement_adaptive,
        )
    };
    match source {
        Source::Arithmetic(decoder, state, _) => run(decoder, &mut state.refinement),
        Source::Huffman(bits, tables) => {
            let length = needed(tables.size.next(bits)?)?.max(0) as usize;
            bits.align();
            let data = bits.rest();
            let mut decoder = Arithmetic::new(&data[..length.min(data.len())]);
            let made = run(&mut decoder, &mut refinement_contexts())?;
            bits.at += 8 * length;
            Ok(made)
        }
    }
}
