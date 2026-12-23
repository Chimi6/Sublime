//! CFF outlines (the `CFF ` table of an OpenType font) subset for a PDF:
//! a CID-keyed font (every CJK font: Hiragino, Noto Sans CJK, Source Han)
//! keeps only the glyphs a document uses and the subroutines they call.
//!
//! Nothing is renumbered: an unused glyph's charstring becomes a bare
//! `endchar` and an unused subroutine a bare `return`, each in its place,
//! so glyph ids, subroutine numbers, and the font's FDSelect stay as they
//! were. The charset is rewritten so that every glyph's CID is its glyph
//! id, which lets a PDF address glyphs by id through `Identity-H`, as it
//! does TrueType fonts. The subroutines a glyph calls are found by
//! walking its Type 2 charstring (counting stem hints to step over hint
//! masks), so the subset holds exactly what drawing the glyphs needs.

use std::collections::BTreeSet;

use super::{FontError, fail};

/// A CFF INDEX: its items' byte ranges in the table.
struct Index {
    items: Vec<std::ops::Range<usize>>,
    end: usize,
}

fn read_index(data: &[u8], at: usize) -> Result<Index, FontError> {
    let count = usize::from(u16::from_be_bytes([
        *data.get(at).ok_or_else(|| fail("CFF INDEX cut short"))?,
        *data
            .get(at + 1)
            .ok_or_else(|| fail("CFF INDEX cut short"))?,
    ]));
    if count == 0 {
        return Ok(Index {
            items: Vec::new(),
            end: at + 2,
        });
    }
    let size = usize::from(
        *data
            .get(at + 2)
            .ok_or_else(|| fail("CFF INDEX cut short"))?,
    );
    if !(1..=4).contains(&size) {
        return Err(fail("CFF INDEX offset size out of range"));
    }
    let offsets_at = at + 3;
    let offset = |index: usize| -> Result<usize, FontError> {
        let start = offsets_at + index * size;
        let bytes = data
            .get(start..start + size)
            .ok_or_else(|| fail("CFF INDEX cut short"))?;
        Ok(bytes
            .iter()
            .fold(0usize, |value, byte| value << 8 | usize::from(*byte)))
    };
    let data_start = offsets_at + (count + 1) * size - 1;
    let mut items = Vec::with_capacity(count);
    for index in 0..count {
        let (start, end) = (offset(index)?, offset(index + 1)?);
        if end < start || data_start + end > data.len() {
            return Err(fail("CFF INDEX offsets out of range"));
        }
        items.push(data_start + start..data_start + end);
    }
    let end = data_start + offset(count)?;
    Ok(Index { items, end })
}

fn write_index(items: &[&[u8]], out: &mut Vec<u8>) {
    out.extend_from_slice(&(items.len() as u16).to_be_bytes());
    if items.is_empty() {
        return;
    }
    let total: usize = items.iter().map(|item| item.len()).sum::<usize>() + 1;
    let size: usize = match total {
        0..=0xFF => 1,
        0x100..=0xFFFF => 2,
        0x1_0000..=0xFF_FFFF => 3,
        _ => 4,
    };
    out.push(size as u8);
    let mut offset = 1usize;
    let put = |value: usize, out: &mut Vec<u8>| {
        out.extend_from_slice(&value.to_be_bytes()[std::mem::size_of::<usize>() - size..]);
    };
    put(offset, out);
    for item in items {
        offset += item.len();
        put(offset, out);
    }
    for item in items {
        out.extend_from_slice(item);
    }
}

/// A DICT operand.
#[derive(Debug, Clone, PartialEq)]
enum Operand {
    Integer(i32),
    /// A real, kept as its encoded bytes (nibbles), which are copied out.
    Real(Vec<u8>),
}

impl Operand {
    /// The operand's value, a real's nibbles read as text.
    #[cfg(any(feature = "svg", feature = "pdf-render", not(feature = "trimmed")))]
    fn number(&self) -> f64 {
        match self {
            Operand::Integer(value) => f64::from(*value),
            Operand::Real(bytes) => {
                let nibbles = bytes[1..].iter().flat_map(|byte| [byte >> 4, byte & 15]);
                let mut text = String::new();
                for nibble in nibbles {
                    match nibble {
                        0..=9 => text.push(char::from(b'0' + nibble)),
                        10 => text.push('.'),
                        11 => text.push('E'),
                        12 => text.push_str("E-"),
                        14 => text.push('-'),
                        _ => break,
                    }
                }
                text.parse().unwrap_or(0.0)
            }
        }
    }

    fn integer(&self) -> Option<i32> {
        match self {
            Operand::Integer(value) => Some(*value),
            Operand::Real(_) => None,
        }
    }
}

/// A DICT: its entries in order, each operator (12 x as 1200 + x) with
/// its operands.
type Dict = Vec<(u16, Vec<Operand>)>;

fn read_dict(data: &[u8]) -> Result<Dict, FontError> {
    let mut entries = Vec::new();
    let mut operands = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let byte = data[at];
        match byte {
            0..=21 => {
                let operator = if byte == 12 {
                    at += 1;
                    1200 + u16::from(*data.get(at).ok_or_else(|| fail("CFF DICT cut short"))?)
                } else {
                    u16::from(byte)
                };
                at += 1;
                entries.push((operator, std::mem::take(&mut operands)));
            }
            28 => {
                let value = i16::from_be_bytes([
                    *data.get(at + 1).ok_or_else(|| fail("CFF DICT cut short"))?,
                    *data.get(at + 2).ok_or_else(|| fail("CFF DICT cut short"))?,
                ]);
                operands.push(Operand::Integer(i32::from(value)));
                at += 3;
            }
            29 => {
                let bytes = data
                    .get(at + 1..at + 5)
                    .ok_or_else(|| fail("CFF DICT cut short"))?;
                operands.push(Operand::Integer(i32::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3],
                ])));
                at += 5;
            }
            30 => {
                let start = at;
                at += 1;
                loop {
                    let nibbles = *data.get(at).ok_or_else(|| fail("CFF DICT cut short"))?;
                    at += 1;
                    if nibbles & 0x0F == 0x0F || nibbles >> 4 == 0x0F {
                        break;
                    }
                }
                operands.push(Operand::Real(data[start..at].to_vec()));
            }
            32..=246 => {
                operands.push(Operand::Integer(i32::from(byte) - 139));
                at += 1;
            }
            247..=250 => {
                let next = i32::from(*data.get(at + 1).ok_or_else(|| fail("CFF DICT cut short"))?);
                operands.push(Operand::Integer((i32::from(byte) - 247) * 256 + next + 108));
                at += 2;
            }
            251..=254 => {
                let next = i32::from(*data.get(at + 1).ok_or_else(|| fail("CFF DICT cut short"))?);
                operands.push(Operand::Integer(
                    -(i32::from(byte) - 251) * 256 - next - 108,
                ));
                at += 2;
            }
            _ => return Err(fail("CFF DICT holds a reserved byte")),
        }
    }
    Ok(entries)
}

/// A DICT encoded; every integer an offset could be is written in the
/// fixed five-byte form, so a DICT's size does not depend on where things
/// end up.
fn write_dict(dict: &Dict) -> Vec<u8> {
    let mut out = Vec::new();
    for (operator, operands) in dict {
        for operand in operands {
            match operand {
                Operand::Integer(value) => {
                    out.push(29);
                    out.extend_from_slice(&value.to_be_bytes());
                }
                Operand::Real(bytes) => out.extend_from_slice(bytes),
            }
        }
        if *operator >= 1200 {
            out.push(12);
            out.push((operator - 1200) as u8);
        } else {
            out.push(*operator as u8);
        }
    }
    out
}

fn get(dict: &Dict, operator: u16) -> Option<&[Operand]> {
    dict.iter()
        .find(|(known, _)| *known == operator)
        .map(|(_, operands)| operands.as_slice())
}

fn set(dict: &mut Dict, operator: u16, operands: Vec<Operand>) {
    match dict.iter_mut().find(|(known, _)| *known == operator) {
        Some(entry) => entry.1 = operands,
        None => dict.push((operator, operands)),
    }
}

const CHARSET: u16 = 15;
const ENCODING: u16 = 16;
const CHAR_STRINGS: u16 = 17;
const PRIVATE: u16 = 18;
const SUBRS: u16 = 19;
const ROS: u16 = 1230;
const CHARSTRING_TYPE: u16 = 1206;
const FD_ARRAY: u16 = 1236;
const FD_SELECT: u16 = 1237;

/// The subroutine bias Type 2 charstrings add to an index.
fn bias(count: usize) -> i32 {
    if count < 1240 {
        107
    } else if count < 33900 {
        1131
    } else {
        32768
    }
}

/// What walking a charstring tracks: the operand stack (its numbers, for
/// the subroutine a call names), the stem hints seen (for the bytes a
/// hint mask takes), and which subroutines were called.
struct Walk<'a> {
    data: &'a [u8],
    global: &'a [std::ops::Range<usize>],
    local: &'a [std::ops::Range<usize>],
    used_global: &'a mut BTreeSet<usize>,
    used_local: &'a mut BTreeSet<usize>,
    stack: Vec<i32>,
    stems: usize,
    done: bool,
}

impl Walk<'_> {
    fn run(&mut self, range: std::ops::Range<usize>, depth: usize) -> Result<(), FontError> {
        if depth > 10 {
            return Err(fail("CFF subroutines nest too deep"));
        }
        let code = &self.data[range];
        let mut at = 0;
        while at < code.len() && !self.done {
            let byte = code[at];
            match byte {
                32..=246 => {
                    self.stack.push(i32::from(byte) - 139);
                    at += 1;
                }
                247..=250 => {
                    let next = i32::from(*code.get(at + 1).unwrap_or(&0));
                    self.stack.push((i32::from(byte) - 247) * 256 + next + 108);
                    at += 2;
                }
                251..=254 => {
                    let next = i32::from(*code.get(at + 1).unwrap_or(&0));
                    self.stack.push(-(i32::from(byte) - 251) * 256 - next - 108);
                    at += 2;
                }
                28 => {
                    let value = i16::from_be_bytes([
                        *code.get(at + 1).unwrap_or(&0),
                        *code.get(at + 2).unwrap_or(&0),
                    ]);
                    self.stack.push(i32::from(value));
                    at += 3;
                }
                255 => {
                    // A 16.16 fixed number: its integer part is enough here.
                    let value = i32::from_be_bytes([
                        *code.get(at + 1).unwrap_or(&0),
                        *code.get(at + 2).unwrap_or(&0),
                        *code.get(at + 3).unwrap_or(&0),
                        *code.get(at + 4).unwrap_or(&0),
                    ]);
                    self.stack.push(value >> 16);
                    at += 5;
                }
                // hstem, vstem, hstemhm, vstemhm.
                1 | 3 | 18 | 23 => {
                    self.stems += self.stack.len() / 2;
                    self.stack.clear();
                    at += 1;
                }
                // hintmask, cntrmask: stems first (an implied vstem), then
                // a byte for every eight stems.
                19 | 20 => {
                    self.stems += self.stack.len() / 2;
                    self.stack.clear();
                    at += 1 + self.stems.div_ceil(8);
                }
                10 | 29 => {
                    let local = byte == 10;
                    let Some(number) = self.stack.pop() else {
                        return Err(fail("CFF subroutine call with no number"));
                    };
                    let subrs = if local { self.local } else { self.global };
                    let index = number + bias(subrs.len());
                    let Some(subr) = usize::try_from(index)
                        .ok()
                        .and_then(|index| subrs.get(index).cloned())
                    else {
                        return Err(fail("CFF subroutine number out of range"));
                    };
                    if local {
                        self.used_local.insert(index as usize);
                    } else {
                        self.used_global.insert(index as usize);
                    }
                    self.run(subr, depth + 1)?;
                    at += 1;
                }
                11 => return Ok(()),
                14 => {
                    self.done = true;
                    return Ok(());
                }
                12 => {
                    self.stack.clear();
                    at += 2;
                }
                _ => {
                    self.stack.clear();
                    at += 1;
                }
            }
        }
        Ok(())
    }
}

/// Whether CFF table bytes (its first few kilobytes suffice) hold a
/// CID-keyed font: its Top DICT has the ROS operator.
pub fn is_cid_keyed(cff: &[u8]) -> bool {
    let parse = || -> Result<bool, FontError> {
        let header_size = usize::from(*cff.get(2).ok_or_else(|| fail("short"))?);
        let names = read_index(cff, header_size)?;
        let tops = read_index(cff, names.end)?;
        let top = tops.items.first().ok_or_else(|| fail("no Top DICT"))?;
        Ok(get(&read_dict(&cff[top.clone()])?, ROS).is_some())
    };
    parse().unwrap_or(false)
}

/// The Registry, Ordering, and Supplement a CID-keyed font names.
pub fn registry_ordering(cff: &[u8]) -> Option<(String, String, i32)> {
    let header_size = usize::from(*cff.get(2)?);
    let names = read_index(cff, header_size).ok()?;
    let tops = read_index(cff, names.end).ok()?;
    let strings = read_index(cff, tops.end).ok()?;
    let top = read_dict(&cff[tops.items.first()?.clone()]).ok()?;
    let ros = get(&top, ROS)?;
    let string = |sid: i32| -> Option<String> {
        let index = usize::try_from(sid).ok()?.checked_sub(391)?;
        let range = strings.items.get(index)?.clone();
        Some(String::from_utf8_lossy(&cff[range]).into_owned())
    };
    Some((
        string(ros.first()?.integer()?)?,
        string(ros.get(1)?.integer()?)?,
        ros.get(2)?.integer()?,
    ))
}

/// What drawing a CFF font's glyphs needs, read once: where each
/// charstring and subroutine lies.
#[cfg(any(feature = "svg", feature = "pdf-render", not(feature = "trimmed")))]
pub struct Charstrings {
    glyphs: Vec<std::ops::Range<usize>>,
    global: Vec<std::ops::Range<usize>>,
    /// The local subroutines of each font DICT (one, in a font that is
    /// not CID-keyed).
    local: Vec<Vec<std::ops::Range<usize>>>,
    /// Where FDSelect lies, in a CID-keyed font.
    select: Option<usize>,
    /// Each font DICT's matrix (with the font's own), from its units to
    /// the em; `None` for the usual thousandth.
    matrices: Vec<Option<[f64; 6]>>,
}

#[cfg(any(feature = "svg", feature = "pdf-render", not(feature = "trimmed")))]
impl Charstrings {
    pub fn read(cff: &[u8]) -> Result<Charstrings, FontError> {
        let header_size = usize::from(*cff.get(2).ok_or_else(|| fail("CFF cut short"))?);
        let names = read_index(cff, header_size)?;
        let tops = read_index(cff, names.end)?;
        let strings = read_index(cff, tops.end)?;
        let global = read_index(cff, strings.end)?;
        let top = tops
            .items
            .first()
            .ok_or_else(|| fail("CFF has no Top DICT"))?;
        let top = read_dict(&cff[top.clone()])?;
        let offset_of = |operator: u16| -> Option<usize> {
            let operand = get(&top, operator)?.last()?.integer()?;
            usize::try_from(operand).ok()
        };
        let glyphs = offset_of(CHAR_STRINGS).ok_or_else(|| fail("CFF has no glyphs"))?;
        // A Private DICT's subroutines; a font may have none.
        let subroutines = |dict: &Dict| -> Vec<std::ops::Range<usize>> {
            let read = || {
                let operands = get(dict, PRIVATE)?;
                let size = usize::try_from(operands.first()?.integer()?).ok()?;
                let offset = usize::try_from(operands.get(1)?.integer()?).ok()?;
                let private = read_dict(cff.get(offset..offset.checked_add(size)?)?).ok()?;
                let relative = get(&private, SUBRS)?.first()?.integer()?;
                let at = offset.checked_add(usize::try_from(relative).ok()?)?;
                Some(read_index(cff, at).ok()?.items)
            };
            read().unwrap_or_default()
        };
        let mut local = Vec::new();
        let own = matrix_of(&top);
        let mut matrices = Vec::new();
        if let Some(array) = offset_of(FD_ARRAY) {
            for range in read_index(cff, array)?.items {
                let dict = read_dict(&cff[range])?;
                local.push(subroutines(&dict));
                matrices.push(match (own, matrix_of(&dict)) {
                    (Some(own), Some(inner)) => Some(joined(own, inner)),
                    (own, inner) => own.or(inner),
                });
            }
        } else {
            local.push(subroutines(&top));
            matrices.push(own);
        }
        Ok(Charstrings {
            glyphs: read_index(cff, glyphs)?.items,
            global: global.items,
            local,
            select: offset_of(FD_SELECT),
            matrices,
        })
    }

    pub fn glyph_count(&self) -> usize {
        self.glyphs.len()
    }

    /// A glyph's own map from its units to the em, when it is not the
    /// usual thousandth.
    pub fn matrix(&self, cff: &[u8], glyph: u16) -> Option<[f64; 6]> {
        let font = self.font_of(cff, usize::from(glyph))?;
        self.matrices.get(font).copied().flatten()
    }

    /// Which font DICT a glyph is of.
    fn font_of(&self, cff: &[u8], glyph: usize) -> Option<usize> {
        let Some(at) = self.select else {
            return Some(0);
        };
        let two = |at: usize| {
            let pair = cff.get(at..at + 2)?;
            Some(usize::from(u16::from_be_bytes([pair[0], pair[1]])))
        };
        match cff.get(at)? {
            0 => cff.get(at + 1 + glyph).map(|font| usize::from(*font)),
            3 => {
                let count = two(at + 1)?;
                (0..count)
                    .rev()
                    .map(|range| at + 3 + 3 * range)
                    .find(|range| two(*range).is_some_and(|first| first <= glyph))
                    .and_then(|range| cff.get(range + 2))
                    .map(|font| usize::from(*font))
            }
            _ => None,
        }
    }

    /// The outline of a glyph in font units, y up.
    pub fn outline(&self, cff: &[u8], glyph: u16) -> Option<crate::draw::geom::Path> {
        self.drawn(cff, glyph).map(|(path, _)| path)
    }

    /// A glyph's outline, and when it is a letter and an accent, which: the
    /// accent's place and the two's codes in the Standard encoding.
    pub fn drawn(
        &self,
        cff: &[u8],
        glyph: u16,
    ) -> Option<(crate::draw::geom::Path, Option<[f64; 4]>)> {
        let glyph = usize::from(glyph);
        let range = self.glyphs.get(glyph)?.clone();
        let none = Vec::new();
        let mut pen = Pen {
            data: cff,
            global: &self.global,
            local: self.local.get(self.font_of(cff, glyph)?).unwrap_or(&none),
            path: Default::default(),
            stack: Vec::with_capacity(48),
            at: Default::default(),
            stems: 0,
            is_open: false,
            is_done: false,
            steps: 0,
            accented: None,
        };
        pen.run(range, 0)?;
        pen.close();
        Some((pen.path, pen.accented))
    }
}

/// A DICT's FontMatrix, `None` when it is the usual one or not there.
#[cfg(any(feature = "svg", feature = "pdf-render", not(feature = "trimmed")))]
fn matrix_of(dict: &Dict) -> Option<[f64; 6]> {
    let operands = get(dict, 1207)?;
    let values: Vec<f64> = operands.iter().map(Operand::number).collect();
    let matrix = <[f64; 6]>::try_from(values).ok()?;
    (matrix != [0.001, 0.0, 0.0, 0.001, 0.0, 0.0]).then_some(matrix)
}

/// `inner`, then `outer`.
#[cfg(any(feature = "svg", feature = "pdf-render", not(feature = "trimmed")))]
fn joined(outer: [f64; 6], inner: [f64; 6]) -> [f64; 6] {
    let [a, b, c, d, e, f] = inner;
    let point = |x: f64, y: f64| [x * outer[0] + y * outer[2], x * outer[1] + y * outer[3]];
    let ([a, b], [c, d], [e, f]) = (point(a, b), point(c, d), point(e, f));
    [a, b, c, d, e + outer[4], f + outer[5]]
}

/// What a CFF font calls its glyphs, and which its own encoding gives
/// each code.
#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
pub struct Naming {
    /// Whether glyphs go by number (CIDs) rather than name.
    pub is_cid: bool,
    /// Each glyph's name; empty in a CID-keyed font.
    pub names: Vec<String>,
    /// Each glyph's CID; empty in a font of names.
    pub cids: Vec<u16>,
    /// The built-in encoding's glyphs; `None` when it is the Standard one.
    pub encoding: Option<Vec<(u8, u16)>>,
}

#[cfg(any(feature = "pdf-render", not(feature = "trimmed")))]
pub fn naming(cff: &[u8]) -> Option<Naming> {
    let header_size = usize::from(*cff.get(2)?);
    let names = read_index(cff, header_size).ok()?;
    let tops = read_index(cff, names.end).ok()?;
    let strings = read_index(cff, tops.end).ok()?;
    let top = read_dict(&cff[tops.items.first()?.clone()]).ok()?;
    let is_cid = get(&top, ROS).is_some();
    let offset = |operator: u16| -> Option<usize> {
        let value = get(&top, operator).map_or(Some(0), |operands| operands.last()?.integer())?;
        usize::try_from(value).ok()
    };
    let (encoding_at, charset_at) = (offset(ENCODING)?, offset(CHARSET)?);
    let count = read_index(cff, offset(CHAR_STRINGS)?).ok()?.items.len();
    let byte = |at: usize| cff.get(at).copied();
    let word = |at: usize| Some(u16::from_be_bytes([byte(at)?, byte(at + 1)?]));
    let mut sids: Vec<u16> = vec![0];
    if charset_at <= 2 {
        // A charset known beforehand: glyphs in the standard strings' order.
        sids.extend(1..count.min(usize::from(u16::MAX)) as u16);
    } else {
        let format = byte(charset_at)?;
        let mut at = charset_at + 1;
        while sids.len() < count {
            let (Some(first), true) = (word(at), format <= 2) else {
                break;
            };
            let left = match format {
                0 => 0,
                1 => u16::from(byte(at + 2)?),
                _ => word(at + 2)?,
            };
            at += [2, 3, 4][usize::from(format)];
            sids.extend((0..=left).map(|step| first.wrapping_add(step)));
        }
        sids.truncate(count);
    }
    if is_cid {
        return Some(Naming {
            is_cid,
            names: Vec::new(),
            cids: sids,
            encoding: None,
        });
    }
    let standard: Vec<&str> = STANDARD_STRINGS.split_ascii_whitespace().collect();
    let name = |sid: &u16| {
        let sid = usize::from(*sid);
        match sid.checked_sub(STANDARD_STRINGS_COUNT) {
            None => standard.get(sid).copied().unwrap_or("").to_string(),
            Some(index) => strings
                .items
                .get(index)
                .map(|range| String::from_utf8_lossy(&cff[range.clone()]).into_owned())
                .unwrap_or_default(),
        }
    };
    let encoding = (encoding_at > 1).then(|| {
        let mut codes = Vec::new();
        let mut read = || {
            let format = byte(encoding_at)?;
            let count = usize::from(byte(encoding_at + 1)?);
            let mut at = encoding_at + 2;
            let mut glyph = 1u16;
            for _ in 0..count {
                let first = byte(at)?;
                let left = if format & 0x7F == 0 { 0 } else { byte(at + 1)? };
                at += if format & 0x7F == 0 { 1 } else { 2 };
                for step in 0..=left {
                    codes.push((first.wrapping_add(step), glyph));
                    glyph = glyph.saturating_add(1);
                }
            }
            if format & 0x80 != 0 {
                let supplements = usize::from(byte(at)?);
                for index in 0..supplements {
                    let sid = word(at + 2 + 3 * index)?;
                    let glyph = sids.iter().position(|known| *known == sid)?;
                    codes.push((byte(at + 1 + 3 * index)?, glyph as u16));
                }
            }
            Some(())
        };
        read();
        codes
    });
    Some(Naming {
        is_cid,
        names: sids.iter().map(name).collect(),
        cids: Vec::new(),
        encoding,
    })
}

/// Draws a Type 2 charstring.
#[cfg(any(feature = "svg", feature = "pdf-render", not(feature = "trimmed")))]
struct Pen<'a> {
    data: &'a [u8],
    global: &'a [std::ops::Range<usize>],
    local: &'a [std::ops::Range<usize>],
    path: crate::draw::geom::Path,
    stack: Vec<f64>,
    at: crate::draw::geom::Point,
    stems: usize,
    is_open: bool,
    is_done: bool,
    /// Operators and numbers read, bounded: subroutines can multiply.
    steps: usize,
    accented: Option<[f64; 4]>,
}

#[cfg(any(feature = "svg", feature = "pdf-render", not(feature = "trimmed")))]
impl Pen<'_> {
    fn close(&mut self) {
        if self.is_open {
            self.path.close();
            self.is_open = false;
        }
    }

    fn move_by(&mut self, dx: f64, dy: f64) {
        self.close();
        self.at.x += dx;
        self.at.y += dy;
        self.path.move_to(self.at);
        self.is_open = true;
        self.stack.clear();
    }

    fn line_by(&mut self, dx: f64, dy: f64) {
        self.at.x += dx;
        self.at.y += dy;
        self.path.line_to(self.at);
    }

    fn curve_by(&mut self, deltas: [f64; 6]) {
        let step = |from: crate::draw::geom::Point, dx: f64, dy: f64| {
            crate::draw::geom::Point::new(from.x + dx, from.y + dy)
        };
        let first = step(self.at, deltas[0], deltas[1]);
        let second = step(first, deltas[2], deltas[3]);
        self.at = step(second, deltas[4], deltas[5]);
        self.path.cubic_to(first, second, self.at);
    }

    /// Curves that start along one axis and end along the other, taking
    /// turns (`hvcurveto` and `vhcurveto`).
    fn alternating_curves(&mut self, mut across: bool) {
        let stack = std::mem::take(&mut self.stack);
        let groups = stack.len() / 4;
        for (index, group) in stack.chunks_exact(4).enumerate() {
            let last = if index + 1 == groups && stack.len() % 4 == 1 {
                stack[stack.len() - 1]
            } else {
                0.0
            };
            self.curve_by(if across {
                [group[0], 0.0, group[1], group[2], last, group[3]]
            } else {
                [0.0, group[0], group[1], group[2], group[3], last]
            });
            across = !across;
        }
    }

    fn run(&mut self, range: std::ops::Range<usize>, depth: usize) -> Option<()> {
        if depth > 10 {
            return None;
        }
        let code = self.data.get(range)?;
        let mut at = 0;
        while at < code.len() && !self.is_done {
            self.steps += 1;
            if self.steps > 200_000 || self.stack.len() > 513 {
                return None;
            }
            let byte = code[at];
            at += 1;
            let next = |ahead: usize| code.get(at + ahead).copied().unwrap_or(0);
            match byte {
                32..=246 => self.stack.push(f64::from(byte) - 139.0),
                247..=250 => {
                    let high = (f64::from(byte) - 247.0) * 256.0;
                    self.stack.push(high + f64::from(next(0)) + 108.0);
                    at += 1;
                }
                251..=254 => {
                    let high = -(f64::from(byte) - 251.0) * 256.0;
                    self.stack.push(high - f64::from(next(0)) - 108.0);
                    at += 1;
                }
                28 => {
                    let value = i16::from_be_bytes([next(0), next(1)]);
                    self.stack.push(f64::from(value));
                    at += 2;
                }
                255 => {
                    let value = i32::from_be_bytes([next(0), next(1), next(2), next(3)]);
                    self.stack.push(f64::from(value) / 65536.0);
                    at += 4;
                }
                1 | 3 | 18 | 23 => {
                    self.stems += self.stack.len() / 2;
                    self.stack.clear();
                }
                19 | 20 => {
                    self.stems += self.stack.len() / 2;
                    self.stack.clear();
                    at += self.stems.div_ceil(8);
                }
                // A move's operands are its last: the width may come first.
                21 => {
                    let dy = self.stack.pop()?;
                    let dx = self.stack.pop()?;
                    self.move_by(dx, dy);
                }
                22 => {
                    let dx = self.stack.pop()?;
                    self.move_by(dx, 0.0);
                }
                4 => {
                    let dy = self.stack.pop()?;
                    self.move_by(0.0, dy);
                }
                5 => {
                    for pair in std::mem::take(&mut self.stack).chunks_exact(2) {
                        self.line_by(pair[0], pair[1]);
                    }
                }
                6 | 7 => {
                    let mut across = byte == 6;
                    for delta in std::mem::take(&mut self.stack) {
                        if across {
                            self.line_by(delta, 0.0);
                        } else {
                            self.line_by(0.0, delta);
                        }
                        across = !across;
                    }
                }
                8 | 24 | 25 => {
                    let stack = std::mem::take(&mut self.stack);
                    // Lines before the curve (25), or a line after them (24).
                    let lines = if byte == 25 {
                        stack.len().checked_sub(6)?
                    } else {
                        0
                    };
                    for pair in stack[..lines].chunks_exact(2) {
                        self.line_by(pair[0], pair[1]);
                    }
                    let curves = stack[lines..].chunks_exact(6);
                    let rest = curves.remainder().to_vec();
                    for curve in curves {
                        self.curve_by([curve[0], curve[1], curve[2], curve[3], curve[4], curve[5]]);
                    }
                    if let (24, [dx, dy]) = (byte, &rest[..]) {
                        self.line_by(*dx, *dy);
                    }
                }
                26 | 27 => {
                    let stack = std::mem::take(&mut self.stack);
                    let extra = stack.len() % 4;
                    let mut first = if extra == 1 { stack[0] } else { 0.0 };
                    for curve in stack[extra.min(1)..].chunks_exact(4) {
                        self.curve_by(if byte == 26 {
                            [first, curve[0], curve[1], curve[2], 0.0, curve[3]]
                        } else {
                            [curve[0], first, curve[1], curve[2], curve[3], 0.0]
                        });
                        first = 0.0;
                    }
                }
                30 => self.alternating_curves(false),
                31 => self.alternating_curves(true),
                10 | 29 => {
                    let subroutines = if byte == 10 { self.local } else { self.global };
                    let number = self.stack.pop()? as i32 + bias(subroutines.len());
                    let subroutine = subroutines.get(usize::try_from(number).ok()?)?;
                    self.run(subroutine.clone(), depth + 1)?;
                }
                11 => return Some(()),
                14 => {
                    if let [.., dx, dy, base, accent] = self.stack[..] {
                        self.accented = Some([dx, dy, base, accent]);
                    }
                    self.is_done = true;
                }
                12 => {
                    let operator = next(0);
                    at += 1;
                    self.flex(operator);
                }
                _ => self.stack.clear(),
            }
        }
        Some(())
    }

    /// The flex operators: two curves meeting in a shallow bend.
    fn flex(&mut self, operator: u8) {
        let stack = std::mem::take(&mut self.stack);
        let start = self.at;
        match (operator, &stack[..]) {
            (35, [a, b, c, d, e, f, g, h, i, j, k, l, ..]) => {
                self.curve_by([*a, *b, *c, *d, *e, *f]);
                self.curve_by([*g, *h, *i, *j, *k, *l]);
            }
            (34, [a, b, c, d, e, f, g, ..]) => {
                self.curve_by([*a, 0.0, *b, *c, *d, 0.0]);
                self.curve_by([*e, 0.0, *f, -c, *g, 0.0]);
            }
            (36, [a, b, c, d, e, f, g, h, i, ..]) => {
                self.curve_by([*a, *b, *c, *d, *e, 0.0]);
                self.curve_by([*f, 0.0, *g, *h, *i, -(b + d + h)]);
            }
            (37, [a, b, c, d, e, f, g, h, i, j, last, ..]) => {
                self.curve_by([*a, *b, *c, *d, *e, *f]);
                let (dx, dy) = (a + c + e + g + i, b + d + f + h + j);
                self.curve_by(if dx.abs() > dy.abs() {
                    [*g, *h, *i, *j, *last, start.y - self.at.y - h - j]
                } else {
                    [*g, *h, *i, *j, start.x - self.at.x - g - i, *last]
                });
            }
            _ => {}
        }
    }
}

/// The CFF table of a CID-keyed font holding only `glyphs` (and glyph 0),
/// every glyph's CID set to its glyph id.
pub fn subset(cff: &[u8], glyphs: &BTreeSet<u16>) -> Result<Vec<u8>, FontError> {
    let header_size = usize::from(*cff.get(2).ok_or_else(|| fail("CFF cut short"))?);
    let names = read_index(cff, header_size)?;
    let tops = read_index(cff, names.end)?;
    let strings = read_index(cff, tops.end)?;
    let global = read_index(cff, strings.end)?;
    let top_range = tops
        .items
        .first()
        .ok_or_else(|| fail("CFF has no Top DICT"))?
        .clone();
    let mut top = read_dict(&cff[top_range])?;
    if get(&top, ROS).is_none() {
        return Err(fail("only CID-keyed CFF fonts are subset"));
    }
    if get(&top, CHARSTRING_TYPE)
        .and_then(|operands| operands.first()?.integer())
        .unwrap_or(2)
        != 2
    {
        return Err(fail("CFF charstrings are not Type 2"));
    }
    let offset_of = |dict: &Dict, operator: u16| -> Result<usize, FontError> {
        get(dict, operator)
            .and_then(|operands| operands.last()?.integer())
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| fail("CFF DICT lacks an offset"))
    };
    let char_strings = read_index(cff, offset_of(&top, CHAR_STRINGS)?)?;
    let glyph_count = char_strings.items.len();
    let fd_select_at = offset_of(&top, FD_SELECT)?;
    let fd_array = read_index(cff, offset_of(&top, FD_ARRAY)?)?;
    // Each font DICT, its Private DICT, and that DICT's local subroutines.
    struct FontDict {
        dict: Dict,
        private: Dict,
        local: Vec<std::ops::Range<usize>>,
        used: BTreeSet<usize>,
    }
    let mut fonts = Vec::with_capacity(fd_array.items.len());
    for range in &fd_array.items {
        let dict = read_dict(&cff[range.clone()])?;
        let private_operands =
            get(&dict, PRIVATE).ok_or_else(|| fail("CFF font DICT lacks a Private DICT"))?;
        let size = private_operands
            .first()
            .and_then(Operand::integer)
            .unwrap_or(0)
            .max(0) as usize;
        let offset = private_operands
            .get(1)
            .and_then(Operand::integer)
            .unwrap_or(0)
            .max(0) as usize;
        let private_bytes = cff
            .get(offset..offset + size)
            .ok_or_else(|| fail("CFF Private DICT outside the table"))?;
        let private = read_dict(private_bytes)?;
        let local = match get(&private, SUBRS).and_then(|operands| operands.first()?.integer()) {
            Some(relative) => read_index(cff, offset + relative.max(0) as usize)?.items,
            None => Vec::new(),
        };
        fonts.push(FontDict {
            dict,
            private,
            local,
            used: BTreeSet::new(),
        });
    }
    let font_of = |glyph: usize| -> Result<usize, FontError> {
        let format = *cff
            .get(fd_select_at)
            .ok_or_else(|| fail("CFF FDSelect cut short"))?;
        match format {
            0 => Ok(usize::from(
                *cff.get(fd_select_at + 1 + glyph)
                    .ok_or_else(|| fail("CFF FDSelect cut short"))?,
            )),
            3 => {
                let count = usize::from(u16::from_be_bytes([
                    cff[fd_select_at + 1],
                    cff[fd_select_at + 2],
                ]));
                let mut chosen = 0;
                for range in 0..count {
                    let at = fd_select_at + 3 + range * 3;
                    let first = usize::from(u16::from_be_bytes([cff[at], cff[at + 1]]));
                    if first > glyph {
                        break;
                    }
                    chosen = usize::from(cff[at + 2]);
                }
                Ok(chosen)
            }
            _ => Err(fail("CFF FDSelect format not supported")),
        }
    };
    // The glyphs kept, and every subroutine they call.
    let mut keep: BTreeSet<usize> = glyphs
        .iter()
        .map(|glyph| usize::from(*glyph))
        .filter(|glyph| *glyph < glyph_count)
        .collect();
    keep.insert(0);
    let mut used_global = BTreeSet::new();
    for glyph in &keep {
        let font = font_of(*glyph)?;
        let Some(fd) = fonts.get_mut(font) else {
            return Err(fail("CFF FDSelect names a font that is not there"));
        };
        let mut walk = Walk {
            data: cff,
            global: &global.items,
            local: &fd.local,
            used_global: &mut used_global,
            used_local: &mut fd.used,
            stack: Vec::new(),
            stems: 0,
            done: false,
        };
        walk.run(char_strings.items[*glyph].clone(), 0)?;
    }
    // Rebuilt pieces.
    const ENDCHAR: &[u8] = &[14];
    const RETURN: &[u8] = &[11];
    let pick = |items: &[std::ops::Range<usize>],
                used: &dyn Fn(usize) -> bool,
                blank: &'static [u8]|
     -> Vec<Vec<u8>> {
        items
            .iter()
            .enumerate()
            .map(|(index, range)| {
                if used(index) {
                    cff[range.clone()].to_vec()
                } else {
                    blank.to_vec()
                }
            })
            .collect()
    };
    let char_string_data = pick(&char_strings.items, &|index| keep.contains(&index), ENDCHAR);
    let global_data = pick(&global.items, &|index| used_global.contains(&index), RETURN);
    let mut charset = vec![2u8];
    if glyph_count > 1 {
        charset.extend_from_slice(&1u16.to_be_bytes());
        charset.extend_from_slice(&((glyph_count - 2) as u16).to_be_bytes());
    }
    let fd_select_bytes = {
        let format = cff[fd_select_at];
        let length = if format == 0 {
            1 + glyph_count
        } else {
            let count = usize::from(u16::from_be_bytes([
                cff[fd_select_at + 1],
                cff[fd_select_at + 2],
            ]));
            3 + count * 3 + 2
        };
        cff.get(fd_select_at..fd_select_at + length)
            .ok_or_else(|| fail("CFF FDSelect cut short"))?
            .to_vec()
    };
    let mut private_blocks: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for fd in &mut fonts {
        let local_data = pick(&fd.local, &|index| fd.used.contains(&index), RETURN);
        let mut local_index = Vec::new();
        if !fd.local.is_empty() {
            let refs: Vec<&[u8]> = local_data.iter().map(Vec::as_slice).collect();
            write_index(&refs, &mut local_index);
            // Subrs points just past the Private DICT, whose size is fixed.
            set(&mut fd.private, SUBRS, vec![Operand::Integer(0)]);
            let size = write_dict(&fd.private).len();
            set(&mut fd.private, SUBRS, vec![Operand::Integer(size as i32)]);
        }
        private_blocks.push((write_dict(&fd.private), local_index));
    }
    // Lay out: header, Name, Top DICT, String, global Subrs, then the
    // charset, FDSelect, CharStrings, FDArray, and the Private DICTs.
    let header = cff[..header_size].to_vec();
    let mut name_index = Vec::new();
    write_index(
        &names
            .items
            .iter()
            .map(|range| &cff[range.clone()])
            .collect::<Vec<_>>(),
        &mut name_index,
    );
    let mut string_index = Vec::new();
    write_index(
        &strings
            .items
            .iter()
            .map(|range| &cff[range.clone()])
            .collect::<Vec<_>>(),
        &mut string_index,
    );
    let mut global_index = Vec::new();
    write_index(
        &global_data.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        &mut global_index,
    );
    let mut char_string_index = Vec::new();
    write_index(
        &char_string_data
            .iter()
            .map(Vec::as_slice)
            .collect::<Vec<_>>(),
        &mut char_string_index,
    );
    // Offsets are written five bytes wide: set placeholders, measure,
    // then fill in.
    for operator in [CHARSET, CHAR_STRINGS, FD_SELECT, FD_ARRAY] {
        set(&mut top, operator, vec![Operand::Integer(0)]);
    }
    let top_index_size = {
        let mut index = Vec::new();
        write_index(&[&write_dict(&top)], &mut index);
        index.len()
    };
    let mut font_dicts: Vec<Dict> = fonts.iter().map(|fd| fd.dict.clone()).collect();
    for dict in &mut font_dicts {
        set(
            dict,
            PRIVATE,
            vec![Operand::Integer(0), Operand::Integer(0)],
        );
    }
    let fd_array_size = {
        let encoded: Vec<Vec<u8>> = font_dicts.iter().map(write_dict).collect();
        let mut index = Vec::new();
        write_index(
            &encoded.iter().map(Vec::as_slice).collect::<Vec<_>>(),
            &mut index,
        );
        index.len()
    };
    let start = header.len() + name_index.len();
    let after_top =
        |top_index_size: usize| start + top_index_size + string_index.len() + global_index.len();
    let charset_at = after_top(top_index_size);
    let fd_select_new = charset_at + charset.len();
    let char_strings_at = fd_select_new + fd_select_bytes.len();
    let fd_array_at = char_strings_at + char_string_index.len();
    let mut private_at = fd_array_at + fd_array_size;
    set(&mut top, CHARSET, vec![Operand::Integer(charset_at as i32)]);
    set(
        &mut top,
        FD_SELECT,
        vec![Operand::Integer(fd_select_new as i32)],
    );
    set(
        &mut top,
        CHAR_STRINGS,
        vec![Operand::Integer(char_strings_at as i32)],
    );
    set(
        &mut top,
        FD_ARRAY,
        vec![Operand::Integer(fd_array_at as i32)],
    );
    let mut top_index = Vec::new();
    write_index(&[&write_dict(&top)], &mut top_index);
    // The five-byte form keeps the size; check rather than assume.
    if top_index.len() != top_index_size {
        return Err(fail("CFF Top DICT changed size when its offsets were set"));
    }
    for (dict, (private, local)) in font_dicts.iter_mut().zip(&private_blocks) {
        set(
            dict,
            PRIVATE,
            vec![
                Operand::Integer(private.len() as i32),
                Operand::Integer(private_at as i32),
            ],
        );
        private_at += private.len() + local.len();
    }
    let encoded: Vec<Vec<u8>> = font_dicts.iter().map(write_dict).collect();
    let mut fd_array_index = Vec::new();
    write_index(
        &encoded.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        &mut fd_array_index,
    );
    let mut out = Vec::with_capacity(private_at);
    out.extend_from_slice(&header);
    out.extend_from_slice(&name_index);
    out.extend_from_slice(&top_index);
    out.extend_from_slice(&string_index);
    out.extend_from_slice(&global_index);
    out.extend_from_slice(&charset);
    out.extend_from_slice(&fd_select_bytes);
    out.extend_from_slice(&char_string_index);
    out.extend_from_slice(&fd_array_index);
    for (private, local) in &private_blocks {
        out.extend_from_slice(private);
        out.extend_from_slice(local);
    }
    Ok(out)
}

/// The glyph names a name-keyed font's own encoding gives its codes (a
/// PDF's Type 1C font without an `/Encoding` of its own): the custom
/// encoding through the charset. `None` for the predefined Standard and
/// Expert encodings and charsets, and for a CID-keyed font.
pub fn encoding_names(cff: &[u8]) -> Option<Vec<(u8, String)>> {
    let header_size = usize::from(*cff.get(2)?);
    let names = read_index(cff, header_size).ok()?;
    let tops = read_index(cff, names.end).ok()?;
    let strings = read_index(cff, tops.end).ok()?;
    let top = read_dict(&cff[tops.items.first()?.clone()]).ok()?;
    if get(&top, ROS).is_some() {
        return None;
    }
    let offset = |operator: u16| -> Option<usize> {
        let value = get(&top, operator).map_or(Some(0), |operands| operands.last()?.integer())?;
        usize::try_from(value).ok()
    };
    let (encoding_at, charset_at) = (offset(ENCODING)?, offset(CHARSET)?);
    if encoding_at <= 1 || charset_at <= 2 {
        return None;
    }
    let glyph_count = read_index(cff, offset(CHAR_STRINGS)?).ok()?.items.len();
    let byte = |at: usize| cff.get(at).copied();
    let word = |at: usize| Some(u16::from_be_bytes([byte(at)?, byte(at + 1)?]));
    // The charset: each glyph's SID, glyph 0 (.notdef) left out.
    let mut sids = vec![0u16];
    let format = byte(charset_at)?;
    let mut at = charset_at + 1;
    while sids.len() < glyph_count {
        match format {
            0 => {
                sids.push(word(at)?);
                at += 2;
            }
            1 | 2 => {
                let first = word(at)?;
                let left = if format == 1 {
                    u16::from(byte(at + 2)?)
                } else {
                    word(at + 2)?
                };
                at += if format == 1 { 3 } else { 4 };
                sids.extend((0..=left).map(|step| first.wrapping_add(step)));
            }
            _ => return None,
        }
    }
    let name = |sid: u16| -> Option<String> {
        let sid = usize::from(sid);
        match sid.checked_sub(STANDARD_STRINGS_COUNT) {
            None => STANDARD_STRINGS
                .split_ascii_whitespace()
                .nth(sid)
                .map(str::to_string),
            Some(index) => {
                let range = strings.items.get(index)?.clone();
                Some(String::from_utf8_lossy(&cff[range]).into_owned())
            }
        }
    };
    // The encoding: codes for glyphs 1 on, then supplements by SID.
    let mut codes = Vec::new();
    let format = byte(encoding_at)?;
    let mut at = encoding_at + 1;
    match format & 0x7F {
        0 => {
            let count = usize::from(byte(at)?);
            for glyph in 1..=count {
                codes.push((byte(at + glyph)?, *sids.get(glyph)?));
            }
            at += 1 + count;
        }
        1 => {
            let ranges = usize::from(byte(at)?);
            let mut glyph = 1;
            for range in 0..ranges {
                let first = byte(at + 1 + 2 * range)?;
                let left = byte(at + 2 + 2 * range)?;
                for step in 0..=left {
                    if let Some(sid) = sids.get(glyph) {
                        codes.push((first.wrapping_add(step), *sid));
                    }
                    glyph += 1;
                }
            }
            at += 1 + 2 * ranges;
        }
        _ => return None,
    }
    if format & 0x80 != 0 {
        let count = usize::from(byte(at)?);
        for index in 0..count {
            codes.push((byte(at + 1 + 3 * index)?, word(at + 2 + 3 * index)?));
        }
    }
    Some(
        codes
            .into_iter()
            .filter_map(|(code, sid)| Some((code, name(sid)?)))
            .collect(),
    )
}

/// The CFF standard strings, SIDs 0 to 390 (the CFF specification's
/// Appendix A).
const STANDARD_STRINGS_COUNT: usize = 391;
const STANDARD_STRINGS: &str = "\
    .notdef space exclam quotedbl numbersign dollar percent ampersand quoteright parenleft \
    parenright asterisk plus comma hyphen period slash zero one two three four five six \
    seven eight nine colon semicolon less equal greater question at A B C D E F G H I J K L \
    M N O P Q R S T U V W X Y Z bracketleft backslash bracketright asciicircum underscore \
    quoteleft a b c d e f g h i j k l m n o p q r s t u v w x y z braceleft bar braceright \
    asciitilde exclamdown cent sterling fraction yen florin section currency quotesingle \
    quotedblleft guillemotleft guilsinglleft guilsinglright fi fl endash dagger daggerdbl \
    periodcentered paragraph bullet quotesinglbase quotedblbase quotedblright \
    guillemotright ellipsis perthousand questiondown grave acute circumflex tilde macron \
    breve dotaccent dieresis ring cedilla hungarumlaut ogonek caron emdash AE ordfeminine \
    Lslash Oslash OE ordmasculine ae dotlessi lslash oslash oe germandbls onesuperior \
    logicalnot mu trademark Eth onehalf plusminus Thorn onequarter divide brokenbar degree \
    thorn threequarters twosuperior registered minus eth multiply threesuperior copyright \
    Aacute Acircumflex Adieresis Agrave Aring Atilde Ccedilla Eacute Ecircumflex Edieresis \
    Egrave Iacute Icircumflex Idieresis Igrave Ntilde Oacute Ocircumflex Odieresis Ograve \
    Otilde Scaron Uacute Ucircumflex Udieresis Ugrave Yacute Ydieresis Zcaron aacute \
    acircumflex adieresis agrave aring atilde ccedilla eacute ecircumflex edieresis egrave \
    iacute icircumflex idieresis igrave ntilde oacute ocircumflex odieresis ograve otilde \
    scaron uacute ucircumflex udieresis ugrave yacute ydieresis zcaron exclamsmall \
    Hungarumlautsmall dollaroldstyle dollarsuperior ampersandsmall Acutesmall \
    parenleftsuperior parenrightsuperior twodotenleader onedotenleader zerooldstyle \
    oneoldstyle twooldstyle threeoldstyle fouroldstyle fiveoldstyle sixoldstyle \
    sevenoldstyle eightoldstyle nineoldstyle commasuperior threequartersemdash \
    periodsuperior questionsmall asuperior bsuperior centsuperior dsuperior esuperior \
    isuperior lsuperior msuperior nsuperior osuperior rsuperior ssuperior tsuperior ff ffi \
    ffl parenleftinferior parenrightinferior Circumflexsmall hyphensuperior Gravesmall \
    Asmall Bsmall Csmall Dsmall Esmall Fsmall Gsmall Hsmall Ismall Jsmall Ksmall Lsmall \
    Msmall Nsmall Osmall Psmall Qsmall Rsmall Ssmall Tsmall Usmall Vsmall Wsmall Xsmall \
    Ysmall Zsmall colonmonetary onefitted rupiah Tildesmall exclamdownsmall centoldstyle \
    Lslashsmall Scaronsmall Zcaronsmall Dieresissmall Brevesmall Caronsmall Dotaccentsmall \
    Macronsmall figuredash hypheninferior Ogoneksmall Ringsmall Cedillasmall \
    questiondownsmall oneeighth threeeighths fiveeighths seveneighths onethird twothirds \
    zerosuperior foursuperior fivesuperior sixsuperior sevensuperior eightsuperior \
    ninesuperior zeroinferior oneinferior twoinferior threeinferior fourinferior \
    fiveinferior sixinferior seveninferior eightinferior nineinferior centinferior \
    dollarinferior periodinferior commainferior Agravesmall Aacutesmall Acircumflexsmall \
    Atildesmall Adieresissmall Aringsmall AEsmall Ccedillasmall Egravesmall Eacutesmall \
    Ecircumflexsmall Edieresissmall Igravesmall Iacutesmall Icircumflexsmall Idieresissmall \
    Ethsmall Ntildesmall Ogravesmall Oacutesmall Ocircumflexsmall Otildesmall \
    Odieresissmall OEsmall Oslashsmall Ugravesmall Uacutesmall Ucircumflexsmall \
    Udieresissmall Yacutesmall Thornsmall Ydieresissmall 001.000 001.001 001.002 001.003 \
    Black Bold Book Light Medium Regular Roman Semibold \
";

#[cfg(test)]
mod tests {
    use super::*;

    /// A name-keyed CFF whose glyphs are .notdef, bullet, A, fi, and a
    /// custom name: the charset in format 0, the encoding in format 1 with
    /// a supplement giving the bullet a second code.
    #[test]
    fn a_custom_encoding_names_its_codes() {
        let wide = |value: usize| {
            let mut bytes = vec![29];
            bytes.extend_from_slice(&(value as i32).to_be_bytes());
            bytes
        };
        let header = [1u8, 0, 4, 1];
        let mut names = Vec::new();
        write_index(&[b"T"], &mut names);
        // Three five-byte offsets and their operators: a fixed size.
        let top_size = 3 * 6;
        let mut top_index_size = Vec::new();
        write_index(&[&vec![0u8; top_size]], &mut top_index_size);
        let mut strings = Vec::new();
        write_index(&[b"custom1"], &mut strings);
        let global = [0u8, 0];
        let mut char_strings = Vec::new();
        write_index(&[&[14u8][..]; 5], &mut char_strings);
        let charset = [0u8, 0, 116, 0, 34, 0, 109, 1, 135];
        // Format 1 | supplement: codes 15 (bullet), then 65 to 67 (A, fi,
        // custom1); code 7 is the bullet too.
        let encoding = [0x81u8, 2, 15, 0, 65, 2, 1, 7, 0, 116];
        let char_strings_at =
            header.len() + names.len() + top_index_size.len() + strings.len() + global.len();
        let charset_at = char_strings_at + char_strings.len();
        let encoding_at = charset_at + charset.len();
        let mut top = Vec::new();
        for (value, operator) in [
            (charset_at, CHARSET),
            (encoding_at, ENCODING),
            (char_strings_at, CHAR_STRINGS),
        ] {
            top.extend(wide(value));
            top.push(operator as u8);
        }
        let mut cff = header.to_vec();
        cff.extend(names);
        write_index(&[&top], &mut cff);
        for part in [&strings[..], &global, &char_strings, &charset, &encoding] {
            cff.extend_from_slice(part);
        }
        let names = encoding_names(&cff).expect("a custom encoding");
        let expected = [
            (15, "bullet"),
            (65, "A"),
            (66, "fi"),
            (67, "custom1"),
            (7, "bullet"),
        ];
        let expected: Vec<(u8, String)> = expected
            .iter()
            .map(|(code, name)| (*code, name.to_string()))
            .collect();
        assert_eq!(names, expected);
        // The predefined Standard encoding (offset 0) is left to the caller.
        assert_eq!(
            STANDARD_STRINGS.split_ascii_whitespace().count(),
            STANDARD_STRINGS_COUNT
        );
    }

    #[test]
    fn indexes_round_trip() {
        let mut out = Vec::new();
        write_index(&[b"ab", b"", b"cde"], &mut out);
        let index = read_index(&out, 0).expect("reads");
        let items: Vec<&[u8]> = index
            .items
            .iter()
            .map(|range| &out[range.clone()])
            .collect();
        assert_eq!(items, vec![&b"ab"[..], b"", b"cde"]);
        assert_eq!(index.end, out.len());
    }

    #[test]
    fn dicts_round_trip_with_wide_integers() {
        let dict: Dict = vec![
            (CHAR_STRINGS, vec![Operand::Integer(123_456)]),
            (
                ROS,
                vec![
                    Operand::Integer(391),
                    Operand::Integer(392),
                    Operand::Integer(6),
                ],
            ),
            (
                PRIVATE,
                vec![Operand::Integer(-5), Operand::Integer(70_000)],
            ),
        ];
        assert_eq!(read_dict(&write_dict(&dict)).expect("reads"), dict);
    }

    /// The CFF table of the Noto Sans CJK fixture.
    fn fixture_cff() -> Vec<u8> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/fonts/NotoSansCJKjp-Subset.otf"
        );
        let data = std::fs::read(path).expect("the fixture font");
        let font = crate::io::font::Font::parse(std::sync::Arc::new(data), 0).expect("parses");
        font.table(b"CFF ").expect("a CFF table").to_vec()
    }

    #[test]
    fn a_subset_keeps_used_glyphs_whole_and_blanks_the_rest() {
        let cff = fixture_cff();
        assert!(is_cid_keyed(&cff));
        let kept: BTreeSet<u16> = [3, 5].into_iter().collect();
        let cut_cff = subset(&cff, &kept).expect("subsets");
        let read = |data: &[u8]| -> (Vec<Vec<u8>>, usize) {
            let header_size = usize::from(data[2]);
            let names = read_index(data, header_size).unwrap();
            let tops = read_index(data, names.end).unwrap();
            let top = read_dict(&data[tops.items[0].clone()]).unwrap();
            let at = get(&top, CHAR_STRINGS).unwrap()[0].integer().unwrap() as usize;
            let index = read_index(data, at).unwrap();
            let strings = index
                .items
                .iter()
                .map(|range| data[range.clone()].to_vec())
                .collect();
            let strings_index = read_index(data, tops.end).unwrap();
            let global = read_index(data, strings_index.end).unwrap();
            (strings, global.items.len())
        };
        let (original, original_globals) = read(&cff);
        let (cut, cut_globals) = read(&cut_cff);
        assert_eq!(cut.len(), original.len(), "glyph ids keep their places");
        assert_eq!(
            cut_globals, original_globals,
            "subroutine numbers keep theirs"
        );
        for glyph in 0..original.len() {
            if glyph == 0 || kept.contains(&(glyph as u16)) {
                assert_eq!(cut[glyph], original[glyph], "glyph {glyph} kept whole");
            } else {
                assert_eq!(cut[glyph], vec![14], "glyph {glyph} blanked");
            }
        }
        assert!(cut_cff.len() < cff.len());
        // The subset is itself a CID-keyed font that subsets again.
        assert!(is_cid_keyed(&cut_cff));
        subset(&cut_cff, &kept).expect("subsets again");
    }

    #[test]
    fn biases_follow_the_subroutine_count() {
        assert_eq!(bias(100), 107);
        assert_eq!(bias(2000), 1131);
        assert_eq!(bias(40_000), 32768);
    }
}
