//! Glyph outlines as paths, and what finding a font by its name needs:
//! for drawing text rather than embedding it. TrueType outlines (glyf)
//! are read here, PostScript ones (CFF) in `cff`.

use super::{Font, FontError, fail, i16_at, name_text, table_directory, u16_at, u32_at};
use crate::draw::geom::{Path, Point, Transform};

/// The deepest a glyph is built of glyphs that are built of glyphs.
const MAX_COMPONENTS: usize = 6;

/// How a face is asked for: its family names and its place in the family.
#[derive(Debug, Clone, PartialEq)]
pub struct Description {
    /// The family names it goes by, in lower case, in any language.
    pub families: Vec<String>,
    pub weight: u16,
    pub italic: bool,
    /// Percent of the normal width.
    pub stretch: u16,
}

/// The faces in a font file (more than one in a collection).
pub fn face_count(head: &[u8]) -> u32 {
    match head.starts_with(b"ttcf") {
        true => u32_at(head, 8).unwrap_or(1).clamp(1, 256),
        false => 1,
    }
}

/// Reads what describes `face` from a font's leading bytes and a reader
/// for the rest (`read_at(offset, length)`), without its outlines.
pub fn describe(
    head: &[u8],
    face: u32,
    read_at: &mut dyn FnMut(usize, usize) -> Option<Vec<u8>>,
) -> Result<Description, FontError> {
    let (_, tables) = table_directory(head, face)?;
    let mut table = |tag: &[u8; 4]| {
        let (_, offset, length) = tables.iter().find(|(known, _, _)| known == tag)?;
        read_at(*offset, *length)
    };
    let names = table(b"name").ok_or_else(|| fail("the font has no names"))?;
    let os2 = table(b"OS/2").unwrap_or_default();
    Ok(described(&names, &os2))
}

fn described(names: &[u8], os2: &[u8]) -> Description {
    const PERCENT: [u16; 9] = [50, 62, 75, 87, 100, 112, 125, 150, 200];
    let selection = u16_at(os2, 62).unwrap_or(0);
    let width = usize::from(u16_at(os2, 6).unwrap_or(5).clamp(1, 9));
    Description {
        families: family_names(names),
        weight: u16_at(os2, 4).unwrap_or(400).clamp(1, 1000),
        // Italic, or oblique.
        italic: selection & 0x0201 != 0,
        stretch: PERCENT[width - 1],
    }
}

/// Every family name a `name` table holds: the family (1) and the
/// typographic family (16).
fn family_names(names: &[u8]) -> Vec<String> {
    let mut families = Vec::new();
    let count = usize::from(u16_at(names, 2).unwrap_or(0));
    let strings = usize::from(u16_at(names, 4).unwrap_or(0));
    for index in 0..count {
        let record = 6 + 12 * index;
        let field = |at: usize| u16_at(names, record + at).map(usize::from);
        let (Ok(platform), Ok(id), Ok(length), Ok(offset)) =
            (u16_at(names, record), field(6), field(8), field(10))
        else {
            break;
        };
        if id != 1 && id != 16 {
            continue;
        }
        if let Some(bytes) = names.get(strings + offset..strings + offset + length) {
            let name = name_text(platform, bytes).to_lowercase();
            if !families.contains(&name) {
                families.push(name);
            }
        }
    }
    families
}

impl Font {
    pub fn description(&self) -> Description {
        described(
            self.table(b"name").unwrap_or(&[]),
            self.table(b"OS/2").unwrap_or(&[]),
        )
    }

    /// The CFF table, for `cff::Charstrings`.
    pub fn cff_table(&self) -> Option<&[u8]> {
        self.table(b"CFF ")
    }

    /// A table by its tag, for `layout`.
    pub(super) fn layout_table(&self, tag: &[u8; 4]) -> &[u8] {
        self.table(tag).unwrap_or(&[])
    }

    /// Whether the face's glyphs are pictures or layers of colour
    /// (emoji): their outlines alone are not what they show.
    pub fn has_color_glyphs(&self) -> bool {
        [b"COLR", b"CBDT", b"sbix", b"SVG "]
            .iter()
            .any(|tag| self.table(tag).is_some())
    }

    /// The height of a lowercase x, in font units.
    pub fn x_height(&self) -> f64 {
        let os2 = self.layout_table(b"OS/2");
        let version = u16_at(os2, 0).unwrap_or(0);
        match i16_at(os2, 86) {
            Ok(height) if version >= 2 && height > 0 => f64::from(height),
            _ => f64::from(self.units_per_em) * 0.45,
        }
    }

    /// Where an underline goes and how thick it is, in font units, y up.
    pub fn underline(&self) -> (f64, f64) {
        let post = self.layout_table(b"post");
        let position = i16_at(post, 8).unwrap_or(0);
        self.rule(position, i16_at(post, 10).unwrap_or(0), -0.1)
    }

    /// As `underline`, for a line through the text.
    pub fn strikeout(&self) -> (f64, f64) {
        let os2 = self.layout_table(b"OS/2");
        let position = i16_at(os2, 28).unwrap_or(0);
        self.rule(position, i16_at(os2, 26).unwrap_or(0), 0.25)
    }

    fn rule(&self, position: i16, thickness: i16, usual: f64) -> (f64, f64) {
        let em = f64::from(self.units_per_em);
        let position = match position {
            0 => usual * em,
            position => f64::from(position),
        };
        let thickness = match thickness {
            1.. => f64::from(thickness),
            _ => em / 20.0,
        };
        (position, thickness)
    }

    /// The TrueType outline of a glyph in font units, y up; `None` when it
    /// cannot be read.
    pub fn glyf_outline(&self, glyph: u16) -> Option<Path> {
        let mut path = Path::default();
        let mut budget = 256;
        self.add_glyph(glyph, &Transform::IDENTITY, 0, &mut budget, &mut path)?;
        Some(path)
    }

    fn add_glyph(
        &self,
        glyph: u16,
        transform: &Transform,
        depth: usize,
        budget: &mut usize,
        path: &mut Path,
    ) -> Option<()> {
        *budget = budget.checked_sub(1)?;
        let data = self.glyph_data(glyph)?;
        if data.is_empty() {
            return Some(());
        }
        let contours = i16_at(data, 0).ok()?;
        if contours >= 0 {
            return simple_glyph(data, contours as usize, transform, path);
        }
        if depth >= MAX_COMPONENTS {
            return None;
        }
        let mut at = 10;
        loop {
            let flags = u16_at(data, at).ok()?;
            let component = u16_at(data, at + 2).ok()?;
            at += 4;
            let (dx, dy) = if flags & 0x0001 != 0 {
                at += 4;
                (i16_at(data, at - 4).ok()?, i16_at(data, at - 2).ok()?)
            } else {
                at += 2;
                let pair = data.get(at - 2..at)?;
                (i16::from(pair[0] as i8), i16::from(pair[1] as i8))
            };
            // Offsets, or points to match (which no common font uses).
            let is_offset = flags & 0x0002 != 0;
            let shift = if is_offset {
                Point::new(f64::from(dx), f64::from(dy))
            } else {
                Point::default()
            };
            let mut fixed = || {
                at += 2;
                Some(f64::from(i16_at(data, at - 2).ok()?) / 16384.0)
            };
            let (mut a, mut b, mut c, mut d) = (1.0, 0.0, 0.0, 1.0);
            if flags & 0x0008 != 0 {
                a = fixed()?;
                d = a;
            } else if flags & 0x0040 != 0 {
                a = fixed()?;
                d = fixed()?;
            } else if flags & 0x0080 != 0 {
                a = fixed()?;
                b = fixed()?;
                c = fixed()?;
                d = fixed()?;
            }
            let placed = transform.then(&Transform::new(a, b, c, d, shift.x, shift.y));
            self.add_glyph(component, &placed, depth + 1, budget, path)?;
            if flags & 0x0020 == 0 {
                return Some(());
            }
        }
    }
}

/// A glyph of contours: points on the curve and quadratic controls, two
/// controls in a row having a point on the curve halfway between.
fn simple_glyph(
    data: &[u8],
    contours: usize,
    transform: &Transform,
    path: &mut Path,
) -> Option<()> {
    let end_of = |contour: usize| u16_at(data, 10 + 2 * contour).ok().map(usize::from);
    let Some(last) = contours.checked_sub(1) else {
        return Some(());
    };
    let count = end_of(last)? + 1;
    let instructions = usize::from(u16_at(data, 10 + 2 * contours).ok()?);
    let mut at = 12 + 2 * contours + instructions;
    let mut flags = Vec::with_capacity(count);
    while flags.len() < count {
        let flag = *data.get(at)?;
        at += 1;
        flags.push(flag);
        if flag & 0x08 != 0 {
            let repeats = usize::from(*data.get(at)?);
            at += 1;
            flags.extend(std::iter::repeat_n(flag, repeats.min(count - flags.len())));
        }
    }
    let mut coordinates = |short: u8, same: u8| -> Option<Vec<f64>> {
        let mut value = 0i32;
        let mut values = Vec::with_capacity(count);
        for flag in &flags {
            if flag & short != 0 {
                let delta = i32::from(*data.get(at)?);
                at += 1;
                value += if flag & same != 0 { delta } else { -delta };
            } else if flag & same == 0 {
                value += i32::from(i16_at(data, at).ok()?);
                at += 2;
            }
            values.push(f64::from(value));
        }
        Some(values)
    };
    let xs = coordinates(0x02, 0x10)?;
    let ys = coordinates(0x04, 0x20)?;
    let mut first = 0;
    for contour in 0..contours {
        let end = end_of(contour)?;
        if end < first || end >= count {
            return None;
        }
        let size = end + 1 - first;
        let point = |index: usize| {
            let index = first + index % size;
            transform.apply(Point::new(xs[index], ys[index]))
        };
        let on_curve = |index: usize| flags[first + index % size] & 0x01 != 0;
        // Start on the curve: at the first such point, or between two
        // controls when there is none.
        let start_index = (0..size).find(|index| on_curve(*index));
        let start = match start_index {
            Some(index) => point(index),
            None => point(size - 1).lerp(point(0), 0.5),
        };
        path.move_to(start);
        let from = start_index.map_or(0, |index| index + 1);
        let steps = if start_index.is_some() {
            size - 1
        } else {
            size
        };
        let mut control: Option<Point> = None;
        for index in from..from + steps {
            let here = point(index);
            match (control, on_curve(index)) {
                (None, true) => path.line_to(here),
                (Some(before), true) => {
                    path.quad_to(before, here);
                    control = None;
                }
                (None, false) => control = Some(here),
                (Some(before), false) => {
                    path.quad_to(before, before.lerp(here, 0.5));
                    control = Some(here);
                }
            }
        }
        if let Some(before) = control {
            path.quad_to(before, start);
        }
        path.close();
        first = end + 1;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn droid() -> Font {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/fonts/DroidSans.ttf"
        );
        Font::parse(Arc::new(std::fs::read(path).expect("fixture")), 0).expect("parses")
    }

    #[test]
    fn a_letter_has_the_outline_its_shape_needs() {
        let font = droid();
        let outline = |char| font.glyf_outline(font.glyph(char).unwrap()).unwrap();
        let closes = |path: &Path| {
            path.segments
                .iter()
                .filter(|segment| matches!(segment, crate::draw::geom::Segment::Close))
                .count()
        };
        // An H is one contour, an O two; an accented letter is composed.
        assert_eq!(closes(&outline('H')), 1);
        assert_eq!(closes(&outline('O')), 2);
        assert!(closes(&outline('é')) >= 3);
        let bounds = outline('H').bounds();
        assert_eq!(bounds.top, 0.0);
        assert!((bounds.bottom - f64::from(font.cap_height)).abs() < 40.0);
    }

    #[test]
    fn a_face_is_described_by_its_names_and_weight() {
        let description = droid().description();
        assert_eq!(description.families, ["droid sans"]);
        assert_eq!((description.weight, description.italic), (400, false));
        assert_eq!(description.stretch, 100);
    }
}
