//! OpenType layout, the part drawing text needs: glyphs put in place of
//! others (GSUB single, multiple and ligature substitution) and pairs moved closer
//! (GPOS pair adjustment, or the older `kern` table), and
//! marks set on their letters (GPOS). Contextual lookups
//! are not followed.

use super::{Font, i16_at, u16_at, u32_at};

/// A glyph being set, and how many characters it stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shaped {
    pub glyph: u16,
    /// 0 for the second glyph and on when one character is drawn with
    /// several.
    pub characters: usize,
    /// Whether it stands where it does for a reason of its own, and so
    /// joins no ligature with the glyph before it.
    pub is_placed: bool,
}

/// A layout table's lookups for some features, as offsets into the table.
#[derive(Debug, Clone, Default)]
pub struct Lookups(Vec<Lookup>);

#[derive(Debug, Clone)]
struct Lookup {
    kind: u16,
    subtables: Vec<usize>,
}

/// The most lookups and subtables read of one table.
const MAX_LOOKUPS: usize = 512;

fn offset(table: &[u8], at: usize) -> Option<usize> {
    u16_at(table, at).ok().map(usize::from)
}

impl Lookups {
    /// The lookups of `table` (GSUB or GPOS) that `features` use for a
    /// script, in the order they apply. `extension` is the kind that
    /// stands for another, far away.
    fn read(table: &[u8], script: &[u8; 4], features: &[&[u8; 4]], extension: u16) -> Lookups {
        Lookups::try_read(table, script, features, extension).unwrap_or_default()
    }

    fn try_read(
        table: &[u8],
        script: &[u8; 4],
        features: &[&[u8; 4]],
        extension: u16,
    ) -> Option<Lookups> {
        let scripts = offset(table, 4)?;
        let feature_list = offset(table, 6)?;
        let lookup_list = offset(table, 8)?;
        let count = offset(table, scripts)?;
        let find = |tag: &[u8; 4]| {
            (0..count)
                .map(|index| scripts + 2 + 6 * index)
                .find(|record| table.get(*record..*record + 4) == Some(tag))
                .and_then(|record| Some(scripts + offset(table, record + 4)?))
        };
        let script = find(script)
            .or_else(|| find(b"DFLT"))
            .or_else(|| find(b"latn"))?;
        let language = script + offset(table, script).filter(|at| *at != 0)?;
        let mut wanted = Vec::new();
        for index in 0..offset(table, language + 4)? {
            let feature = offset(table, language + 6 + 2 * index)?;
            let record = feature_list + 2 + 6 * feature;
            let tag = table.get(record..record + 4)?;
            if !features.iter().any(|wanted| wanted.as_slice() == tag) {
                continue;
            }
            let feature = feature_list + offset(table, record + 4)?;
            for lookup in 0..offset(table, feature + 2)?.min(MAX_LOOKUPS) {
                wanted.push(offset(table, feature + 4 + 2 * lookup)?);
            }
        }
        wanted.sort_unstable();
        wanted.dedup();
        let mut lookups = Vec::new();
        for index in wanted.into_iter().take(MAX_LOOKUPS) {
            let at = lookup_list + offset(table, lookup_list + 2 + 2 * index)?;
            let mut kind = u16_at(table, at).ok()?;
            let mut subtables = Vec::new();
            for subtable in 0..offset(table, at + 4)?.min(MAX_LOOKUPS) {
                let mut subtable = at + offset(table, at + 6 + 2 * subtable)?;
                if u16_at(table, at).ok()? == extension {
                    kind = u16_at(table, subtable + 2).ok()?;
                    subtable += u32_at(table, subtable + 4).ok()? as usize;
                }
                subtables.push(subtable);
            }
            lookups.push(Lookup { kind, subtables });
        }
        Some(Lookups(lookups))
    }
}

/// A glyph's place in a coverage table.
fn covered(table: &[u8], at: usize, glyph: u16) -> Option<usize> {
    let count = offset(table, at + 2)?;
    let (mut low, mut high) = (0, count);
    match offset(table, at)? {
        1 => {
            while low < high {
                let middle = (low + high) / 2;
                let found = u16_at(table, at + 4 + 2 * middle).ok()?;
                match found.cmp(&glyph) {
                    std::cmp::Ordering::Equal => return Some(middle),
                    std::cmp::Ordering::Less => low = middle + 1,
                    std::cmp::Ordering::Greater => high = middle,
                }
            }
            None
        }
        2 => {
            while low < high {
                let middle = (low + high) / 2;
                let range = at + 4 + 6 * middle;
                let first = u16_at(table, range).ok()?;
                if glyph < first {
                    high = middle;
                } else if glyph > u16_at(table, range + 2).ok()? {
                    low = middle + 1;
                } else {
                    return Some(offset(table, range + 4)? + usize::from(glyph - first));
                }
            }
            None
        }
        _ => None,
    }
}

/// A glyph's class in a class definition table; 0 when it has none.
fn class_of(table: &[u8], at: usize, glyph: u16) -> Option<usize> {
    match offset(table, at)? {
        1 => {
            let first = u16_at(table, at + 2).ok()?;
            let index = usize::from(glyph.checked_sub(first)?);
            (index < offset(table, at + 4)?).then(|| offset(table, at + 6 + 2 * index))?
        }
        2 => {
            let (mut low, mut high) = (0, offset(table, at + 2)?);
            while low < high {
                let middle = (low + high) / 2;
                let range = at + 4 + 6 * middle;
                if glyph < u16_at(table, range).ok()? {
                    high = middle;
                } else if glyph > u16_at(table, range + 2).ok()? {
                    low = middle + 1;
                } else {
                    return offset(table, range + 4);
                }
            }
            None
        }
        _ => None,
    }
}

/// The horizontal advance in a value record of `format`, at `at`.
fn advance_in(table: &[u8], at: usize, format: usize) -> i32 {
    if format & 0x0004 == 0 {
        return 0;
    }
    let before = (format & 0x0003).count_ones() as usize;
    i32::from(i16_at(table, at + 2 * before).unwrap_or(0))
}

/// How much closer (below zero) a pair subtable sets two glyphs, when it
/// has the pair.
fn pair_in(table: &[u8], at: usize, left: u16, right: u16) -> Option<i32> {
    let place = covered(table, at + offset(table, at + 2)?, left)?;
    let format = offset(table, at + 4)?;
    let size = 2 * format.count_ones() as usize;
    let second_size = 2 * offset(table, at + 6)?.count_ones() as usize;
    match offset(table, at)? {
        1 => {
            let set = at + offset(table, at + 10 + 2 * place)?;
            let record = 2 + size + second_size;
            let (mut low, mut high) = (0, offset(table, set)?);
            while low < high {
                let middle = (low + high) / 2;
                let entry = set + 2 + record * middle;
                let found = u16_at(table, entry).ok()?;
                match found.cmp(&right) {
                    std::cmp::Ordering::Equal => {
                        return Some(advance_in(table, entry + 2, format));
                    }
                    std::cmp::Ordering::Less => low = middle + 1,
                    std::cmp::Ordering::Greater => high = middle,
                }
            }
            None
        }
        2 => {
            let first = class_of(table, at + offset(table, at + 8)?, left).unwrap_or(0);
            let second = class_of(table, at + offset(table, at + 10)?, right).unwrap_or(0);
            let columns = offset(table, at + 14)?;
            if first >= offset(table, at + 12)? || second >= columns {
                return None;
            }
            let record = at + 16 + (first * columns + second) * (size + second_size);
            Some(advance_in(table, record, format))
        }
        _ => None,
    }
}

/// How far a mark goes from the glyph it is set on: from the origin of one
/// to the origin of the other, across and up.
fn attachment_in(table: &[u8], at: usize, base: u16, mark: u16) -> Option<(i32, i32)> {
    let mark_place = covered(table, at + offset(table, at + 2)?, mark)?;
    let base_place = covered(table, at + offset(table, at + 4)?, base)?;
    let classes = offset(table, at + 6)?;
    let marks = at + offset(table, at + 8)?;
    let bases = at + offset(table, at + 10)?;
    let record = marks + 2 + 4 * mark_place;
    let class = offset(table, record)?;
    if class >= classes {
        return None;
    }
    let anchor = |at: usize| -> Option<(i32, i32)> {
        let x = i16_at(table, at + 2).ok()?;
        let y = i16_at(table, at + 4).ok()?;
        Some((i32::from(x), i32::from(y)))
    };
    let own = anchor(marks + offset(table, record + 2)?)?;
    let place = offset(table, bases + 2 + 2 * (base_place * classes + class))?;
    let target = anchor(bases + place).filter(|_| place != 0)?;
    Some((target.0 - own.0, target.1 - own.1))
}

/// The glyph a single substitution subtable gives.
fn single_in(table: &[u8], at: usize, glyph: u16) -> Option<u16> {
    let place = covered(table, at + offset(table, at + 2)?, glyph)?;
    match offset(table, at)? {
        1 => Some(glyph.wrapping_add_signed(i16_at(table, at + 4).ok()?)),
        2 => u16_at(table, at + 6 + 2 * place).ok(),
        _ => None,
    }
}

/// The glyphs a multiple substitution subtable draws one with.
fn sequence_in(table: &[u8], at: usize, glyph: u16) -> Option<Vec<u16>> {
    let place = covered(table, at + offset(table, at + 2)?, glyph)?;
    let sequence = at + offset(table, at + 6 + 2 * place)?;
    (0..offset(table, sequence)?.min(8))
        .map(|index| u16_at(table, sequence + 2 + 2 * index).ok())
        .collect()
}

/// The ligature a subtable makes of the glyphs that start `glyphs`, and of
/// how many.
fn ligature_in(table: &[u8], at: usize, glyphs: &[Shaped]) -> Option<(u16, usize)> {
    let place = covered(table, at + offset(table, at + 2)?, glyphs.first()?.glyph)?;
    let set = at + offset(table, at + 6 + 2 * place)?;
    for index in 0..offset(table, set)? {
        let ligature = set + offset(table, set + 2 + 2 * index)?;
        let count = offset(table, ligature + 2)?;
        let matches = count >= 1
            && count <= glyphs.len()
            && (1..count).all(|part| {
                let next = glyphs[part];
                !next.is_placed
                    && u16_at(table, ligature + 2 + 2 * part).ok() == Some(next.glyph)
            });
        if matches {
            return Some((u16_at(table, ligature).ok()?, count));
        }
    }
    None
}

impl Font {
    /// The substitutions that `features` make in a script.
    pub fn substitutions(&self, script: &[u8; 4], features: &[&[u8; 4]]) -> Lookups {
        Lookups::read(self.layout_table(b"GSUB"), script, features, 7)
    }

    /// The pair adjustments of a script (`kern`).
    pub fn pair_adjustments(&self, script: &[u8; 4]) -> Lookups {
        Lookups::read(self.layout_table(b"GPOS"), script, &[b"kern"], 9)
    }

    /// The attachments of marks to letters and to each other.
    pub fn mark_attachments(&self, script: &[u8; 4]) -> Lookups {
        Lookups::read(self.layout_table(b"GPOS"), script, &[b"mark", b"mkmk"], 9)
    }

    /// Where a mark goes from the origin of the letter (or, `on_mark`, the
    /// mark) it is set on, across and up in font units.
    pub fn attachment(
        &self,
        attachments: &Lookups,
        base: u16,
        mark: u16,
        on_mark: bool,
    ) -> Option<(i32, i32)> {
        let table = self.layout_table(b"GPOS");
        let kind = if on_mark { 6 } else { 4 };
        attachments
            .0
            .iter()
            .filter(|lookup| lookup.kind == kind)
            .flat_map(|lookup| &lookup.subtables)
            .find_map(|subtable| attachment_in(table, *subtable, base, mark))
    }

    /// Puts other glyphs in place of these as `lookups` say, each lookup
    /// over the whole line in turn.
    pub fn substitute(&self, lookups: &Lookups, glyphs: &mut Vec<Shaped>) {
        let table = self.layout_table(b"GSUB");
        for lookup in &lookups.0 {
            let mut out = Vec::with_capacity(glyphs.len());
            let mut at = 0;
            while at < glyphs.len() {
                let here = glyphs[at];
                let mut subtables = lookup.subtables.iter().copied();
                let mut taken = 1;
                match lookup.kind {
                    1 => {
                        let glyph =
                            subtables.find_map(|subtable| single_in(table, subtable, here.glyph));
                        out.push(Shaped {
                            glyph: glyph.unwrap_or(here.glyph),
                            ..here
                        });
                    }
                    2 => {
                        let sequence =
                            subtables.find_map(|subtable| sequence_in(table, subtable, here.glyph));
                        match sequence.as_deref() {
                            Some([first, rest @ ..]) => {
                                out.push(Shaped {
                                    glyph: *first,
                                    ..here
                                });
                                out.extend(rest.iter().map(|glyph| Shaped {
                                    glyph: *glyph,
                                    characters: 0,
                                    is_placed: false,
                                }));
                            }
                            _ => out.push(here),
                        }
                    }
                    4 => {
                        let found = subtables
                            .find_map(|subtable| ligature_in(table, subtable, &glyphs[at..]));
                        let (glyph, count) = found.unwrap_or((here.glyph, 1));
                        taken = count;
                        let parts = &glyphs[at..at + count];
                        out.push(Shaped {
                            glyph,
                            characters: parts.iter().map(|part| part.characters).sum(),
                            ..here
                        });
                    }
                    _ => out.push(here),
                }
                at += taken;
            }
            *glyphs = out;
        }
    }

    /// How much closer (below zero) two glyphs stand, in font units.
    pub fn kerning(&self, adjustments: &Lookups, left: u16, right: u16) -> i32 {
        if adjustments.0.is_empty() {
            return self.old_kerning(left, right).unwrap_or(0);
        }
        let table = self.layout_table(b"GPOS");
        adjustments
            .0
            .iter()
            .filter(|lookup| lookup.kind == 2)
            .filter_map(|lookup| {
                // The first subtable that covers the pair decides.
                lookup
                    .subtables
                    .iter()
                    .find_map(|subtable| pair_in(table, *subtable, left, right))
            })
            .sum()
    }

    /// The `kern` table's pairs (format 0).
    fn old_kerning(&self, left: u16, right: u16) -> Option<i32> {
        let table = self.layout_table(b"kern");
        if offset(table, 0)? != 0 {
            return None;
        }
        let mut at = 4;
        for _ in 0..offset(table, 2)?.min(64) {
            let length = offset(table, at + 2)?;
            let coverage = offset(table, at + 4)?;
            // Horizontal pairs, format 0, neither minimum nor cross-stream.
            if coverage & 0xff07 == 1 {
                let key = u32::from(left) << 16 | u32::from(right);
                let (mut low, mut high) = (0, offset(table, at + 6)?);
                while low < high {
                    let middle = (low + high) / 2;
                    let entry = at + 14 + 6 * middle;
                    let found = u32_at(table, entry).ok()?;
                    match found.cmp(&key) {
                        std::cmp::Ordering::Equal => {
                            return i16_at(table, entry + 4).ok().map(i32::from);
                        }
                        std::cmp::Ordering::Less => low = middle + 1,
                        std::cmp::Ordering::Greater => high = middle,
                    }
                }
            }
            at += length.max(1);
        }
        None
    }
}
