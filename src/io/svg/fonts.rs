//! The fonts text is set in: the ones the file embeds (`@font-face` with
//! a `data:` URL), the ones the caller gives, and the machine's, found by
//! family, weight, and slant as CSS asks. Nothing is fetched: a font
//! named by an address counts as missing.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::css::Declaration;
use super::picture::data_url;
use super::style::TextStyle;
use crate::draw::geom::Path;
use crate::io::font::Font;
use crate::io::font::cff::Charstrings;
use crate::io::font::layout::{Lookups, Shaped};
use crate::io::font::outline::Description;

/// The largest font inflated out of a WOFF file.
const MAX_FONT: usize = 64 << 20;

/// A font ready to draw with.
pub struct Face {
    pub font: Arc<Font>,
    pub description: Description,
    charstrings: Option<Charstrings>,
    outlines: HashMap<u16, Rc<Path>>,
    /// Lookups by script and what they are for.
    lookups: HashMap<([u8; 4], Purpose), Rc<Lookups>>,
}

/// What glyphs are looked up for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Purpose {
    Compose,
    Ligatures,
    SmallCaps,
    Isolated,
    Initial,
    Medial,
    Final,
    Kerning,
    Marks,
}

impl Face {
    fn new(font: Arc<Font>, description: Description) -> Face {
        let charstrings = font
            .cff_table()
            .filter(|_| !font.has_glyf())
            .and_then(|table| Charstrings::read(table).ok());
        Face {
            font,
            description,
            charstrings,
            outlines: HashMap::new(),
            lookups: HashMap::new(),
        }
    }

    /// Whether the font has outlines to draw at all.
    fn is_drawable(&self) -> bool {
        self.font.has_glyf() || self.charstrings.is_some()
    }

    /// A glyph's outline in font units, y up.
    pub fn outline(&mut self, glyph: u16) -> Rc<Path> {
        if let Some(outline) = self.outlines.get(&glyph) {
            return Rc::clone(outline);
        }
        let read = match (&self.charstrings, self.font.cff_table()) {
            (Some(charstrings), Some(table)) => charstrings.outline(table, glyph),
            _ => self.font.glyf_outline(glyph),
        };
        let outline = Rc::new(read.unwrap_or_default());
        self.outlines.insert(glyph, Rc::clone(&outline));
        outline
    }

    pub fn lookups(&mut self, script: [u8; 4], purpose: Purpose) -> Rc<Lookups> {
        let font = &self.font;
        let found = self.lookups.entry((script, purpose)).or_insert_with(|| {
            let features: &[&[u8; 4]] = match purpose {
                Purpose::Kerning => return Rc::new(font.pair_adjustments(&script)),
                Purpose::Marks => return Rc::new(font.mark_attachments(&script)),
                Purpose::Compose => &[b"ccmp", b"locl"],
                Purpose::Ligatures => &[b"liga", b"clig", b"rlig"],
                Purpose::SmallCaps => &[b"smcp"],
                Purpose::Isolated => &[b"isol"],
                Purpose::Initial => &[b"init"],
                Purpose::Medial => &[b"medi"],
                Purpose::Final => &[b"fina"],
            };
            Rc::new(font.substitutions(&script, features))
        });
        Rc::clone(found)
    }

    pub fn substitute(&mut self, script: [u8; 4], purpose: Purpose, glyphs: &mut Vec<Shaped>) {
        let lookups = self.lookups(script, purpose);
        self.font.substitute(&lookups, glyphs);
    }
}

/// A face known by its description and read when it is first used.
struct Entry {
    description: Description,
    source: Source,
    /// Where it is in `FontBook::faces` once read; `Some(None)` when it
    /// cannot be drawn with.
    loaded: Option<Option<usize>>,
}

enum Source {
    Given(Arc<Font>),
    #[cfg(not(target_arch = "wasm32"))]
    File(std::path::PathBuf, u32),
}

/// Where a face was found for a character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found {
    pub face: usize,
    /// Whether it is in none of the families asked for.
    pub is_substitute: bool,
}

/// What a face was asked for by: the family list, weight, slant and width.
type Asked = (Rc<str>, u16, bool, u16);

#[derive(Default)]
pub struct FontBook {
    /// The file's own fonts, then those given, then those installed.
    entries: Vec<Entry>,
    faces: Vec<Face>,
    /// Whether the machine's fonts are still to be listed.
    unlisted: bool,
    /// Faces found so far, by what was asked.
    found: HashMap<Asked, Rc<Vec<Found>>>,
    #[cfg(not(target_arch = "wasm32"))]
    installed: crate::io::font::system::SystemFonts,
    /// The face that took a character none of those asked for has.
    fallbacks: HashMap<(char, u16, bool), Option<usize>>,
}

impl FontBook {
    /// A book of the fonts given, with the machine's when `installed`.
    pub fn new(given: impl IntoIterator<Item = Arc<Font>>, installed: bool) -> FontBook {
        let mut book = FontBook {
            unlisted: installed,
            ..FontBook::default()
        };
        for font in given {
            book.entries.push(Entry {
                description: font.description(),
                source: Source::Given(font),
                loaded: None,
            });
        }
        book
    }

    /// Adds the fonts `@font-face` rules carry; how many could not be used.
    pub fn embed(&mut self, rules: &[Vec<Declaration>]) -> usize {
        let mut unused = 0;
        for rule in rules {
            let value = |name: &str| {
                rule.iter()
                    .rev()
                    .find(|declaration| declaration.name == name)
                    .map(|declaration| declaration.value.as_str())
            };
            let family = value("font-family").and_then(|family| families(family).next());
            let (Some(family), Some(source)) = (family, value("src")) else {
                continue;
            };
            let Some(font) = embedded_font(source) else {
                unused += 1;
                continue;
            };
            let own = font.description();
            // The rule's words count over the font's own.
            let description = Description {
                families: vec![family.to_lowercase()],
                weight: match value("font-weight") {
                    Some("bold") => 700,
                    Some("normal") | None => 400,
                    Some(weight) => weight
                        .split_whitespace()
                        .next()
                        .and_then(|weight| weight.parse().ok())
                        .unwrap_or(own.weight),
                },
                italic: value("font-style")
                    .is_some_and(|style| style == "italic" || style.starts_with("oblique")),
                stretch: 100,
            };
            self.entries.insert(
                0,
                Entry {
                    description,
                    source: Source::Given(Arc::new(font)),
                    loaded: None,
                },
            );
            self.found.clear();
        }
        unused
    }

    pub fn face(&mut self, index: usize) -> &mut Face {
        &mut self.faces[index]
    }

    /// Lists the machine's fonts, once.
    fn list_installed(&mut self) {
        if !std::mem::take(&mut self.unlisted) {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        for face in crate::io::font::system::installed() {
            self.entries.push(Entry {
                description: face.description,
                source: Source::File(face.path, face.face),
                loaded: None,
            });
        }
    }

    /// Reads an entry's font; its place in `faces`.
    fn load(&mut self, index: usize) -> Option<usize> {
        let entry = &mut self.entries[index];
        if let Some(loaded) = entry.loaded {
            return loaded;
        }
        let font = match &entry.source {
            Source::Given(font) => Some(Arc::clone(font)),
            #[cfg(not(target_arch = "wasm32"))]
            Source::File(path, face) => std::fs::read(path)
                .ok()
                .and_then(|data| Font::parse(Arc::new(data), *face).ok())
                .map(Arc::new),
        };
        let face = font
            .map(|font| Face::new(font, entry.description.clone()))
            .filter(Face::is_drawable);
        let loaded = face.map(|face| {
            self.faces.push(face);
            self.faces.len() - 1
        });
        self.entries[index].loaded = Some(loaded);
        loaded
    }

    /// The best face of a family for a style.
    fn in_family(&mut self, family: &str, style: &TextStyle) -> Option<usize> {
        let mut candidates: Vec<(u32, usize)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.description.families.iter().any(|name| name == family))
            .map(|(index, entry)| (distance(&entry.description, style), index))
            .collect();
        crate::order::sort(&mut candidates);
        candidates
            .into_iter()
            .find_map(|(_, index)| self.load(index))
    }

    /// The faces the style's families give, in order.
    fn asked_for(&mut self, style: &TextStyle) -> Rc<Vec<Found>> {
        let key = (
            Rc::clone(&style.family),
            style.weight,
            style.italic,
            style.stretch,
        );
        if let Some(found) = self.found.get(&key) {
            return Rc::clone(found);
        }
        self.list_installed();
        let mut faces: Vec<Found> = Vec::new();
        let mut add = |face: Option<usize>, is_substitute: bool| {
            if let Some(face) = face
                && faces.iter().all(|found| found.face != face)
            {
                faces.push(Found {
                    face,
                    is_substitute,
                });
            }
        };
        for family in families(&style.family) {
            let family = family.to_lowercase();
            let own = self.in_family(&family, style);
            add(own, false);
            let is_generic = is_generic(&family);
            if own.is_none() {
                for stand_in in stand_ins(&family) {
                    let face = self.in_family(stand_in, style);
                    add(face, !is_generic);
                    if face.is_some() {
                        break;
                    }
                }
            }
        }
        // With no family found, the browsers' own default: a serif face.
        if faces.is_empty() {
            let is_asked = !style.family.trim().is_empty();
            for family in stand_ins("serif") {
                if let Some(face) = self.in_family(family, style) {
                    faces.push(Found {
                        face,
                        is_substitute: is_asked,
                    });
                    break;
                }
            }
        }
        let faces = Rc::new(faces);
        self.found.insert(key, Rc::clone(&faces));
        faces
    }

    /// The face to set `char` in; `None` when no font has it.
    pub fn face_for(&mut self, char: char, style: &TextStyle) -> Option<Found> {
        for found in self.asked_for(style).iter() {
            if self.faces[found.face].font.glyph(char).is_some() {
                return Some(*found);
            }
        }
        let key = (char, style.weight, style.italic);
        let face = match self.fallbacks.get(&key) {
            Some(face) => *face,
            None => {
                let face = self.fallback(char, style);
                self.fallbacks.insert(key, face);
                face
            }
        };
        face.map(|face| Found {
            face,
            is_substitute: true,
        })
    }

    /// Any face with the character: the fonts read already first, then the
    /// one the machine's order prefers, in the style's weight when its
    /// family has it.
    fn fallback(&mut self, char: char, style: &TextStyle) -> Option<usize> {
        let has = |face: &Face| face.font.glyph(char).is_some() && !face.font.has_color_glyphs();
        if let Some(face) = self.faces.iter().position(has) {
            return Some(face);
        }
        for index in 0..self.entries.len() {
            if !matches!(self.entries[index].source, Source::Given(_)) {
                break;
            }
            if let Some(face) = self.load(index)
                && self.faces[face].font.glyph(char).is_some()
            {
                return Some(face);
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !self.entries.is_empty() {
            let (path, _) = self.installed.font_for(char)?;
            let entry = self.entries.iter().position(
                |entry| matches!(&entry.source, Source::File(known, 0) if *known == path),
            )?;
            let family = self.entries[entry].description.families.first().cloned();
            return family
                .and_then(|family| self.in_family(&family, style))
                .filter(|face| self.faces[*face].font.glyph(char).is_some())
                .or_else(|| self.load(entry));
        }
        let _ = style;
        None
    }
}

/// How far a face is from what a style asks: width first, then slant, then
/// weight, a weight on the asked side of normal being nearer (CSS Fonts).
fn distance(face: &Description, style: &TextStyle) -> u32 {
    let stretch = u32::from(face.stretch.abs_diff(style.stretch)) * 10_000;
    let slant = if face.italic == style.italic {
        0
    } else {
        5_000
    };
    let wants_heavy = style.weight > 500;
    let is_heavier = face.weight >= style.weight;
    let wrong_side = if wants_heavy != is_heavier && face.weight != style.weight {
        1_000
    } else {
        0
    };
    stretch + slant + wrong_side + u32::from(face.weight.abs_diff(style.weight))
}

/// The names in a `font-family` list, their quotes taken off.
pub fn families(list: &str) -> impl Iterator<Item = &str> {
    list.split(',')
        .map(|name| name.trim().trim_matches(['"', '\'']).trim())
        .filter(|name| !name.is_empty())
}

fn is_generic(family: &str) -> bool {
    matches!(
        family,
        "serif"
            | "sans-serif"
            | "monospace"
            | "cursive"
            | "fantasy"
            | "system-ui"
            | "ui-sans-serif"
    )
}

/// The families that stand for a generic one, or for a common one that is
/// not installed: the first that is.
fn stand_ins(family: &str) -> &'static [&'static str] {
    const SANS: &[&str] = &[
        "noto sans",
        "dejavu sans",
        "liberation sans",
        "arial",
        "helvetica",
        "roboto",
        "droid sans",
    ];
    const SERIF: &[&str] = &[
        "times new roman",
        "liberation serif",
        "noto serif",
        "dejavu serif",
        "times",
        "georgia",
    ];
    const MONO: &[&str] = &[
        "noto sans mono",
        "dejavu sans mono",
        "liberation mono",
        "menlo",
        "consolas",
        "courier new",
        "courier",
    ];
    match family {
        "serif" | "ui-serif" | "garamond" | "palatino" | "times" | "times new roman" => SERIF,
        "monospace" | "ui-monospace" | "consolas" | "menlo" | "monaco" | "sf mono" => MONO,
        "courier" | "courier new" => &["liberation mono", "cousine", "noto sans mono", "courier"],
        "arial" | "helvetica" | "helvetica neue" => &[
            "arial",
            "liberation sans",
            "arimo",
            "helvetica",
            "noto sans",
            "dejavu sans",
        ],
        "georgia" => &["gelasio", "liberation serif", "noto serif", "dejavu serif"],
        "cambria" => &["caladea", "liberation serif", "noto serif", "dejavu serif"],
        "calibri" => &["carlito", "noto sans", "dejavu sans", "arial"],
        "verdana" | "tahoma" => &["dejavu sans", "noto sans", "arial"],
        "cursive" => &["comic sans ms", "comic neue", "apple chancery", "noto sans"],
        "fantasy" => &["impact", "papyrus", "noto sans", "dejavu sans"],
        "sans-serif" | "system-ui" | "ui-sans-serif" | "-apple-system" | "inter" | "roboto"
        | "segoe ui" | "open sans" | "lato" | "ubuntu" | "blinkmacsystemfont" => SANS,
        _ => &[],
    }
}

/// The first font in an `@font-face` rule's `src` that is in the file
/// itself and can be read.
fn embedded_font(source: &str) -> Option<Font> {
    source.match_indices("url(").find_map(|(at, _)| {
        let inner = &source[at + 4..];
        let end = super::css::closing_parenthesis(inner)?;
        let address = inner[..end].trim().trim_matches(['"', '\'']);
        let data = data_url(address.strip_prefix("data:")?)?.into_owned();
        let data = if data.starts_with(b"wOFF") {
            from_woff(&data)?
        } else {
            data
        };
        Font::parse(Arc::new(data), 0).ok()
    })
}

/// The font in a WOFF file (version 1): its tables inflated and laid out
/// again behind a TrueType directory.
fn from_woff(data: &[u8]) -> Option<Vec<u8>> {
    let word = |at: usize| -> Option<u32> {
        let bytes = data.get(at..at + 4)?;
        Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    let count = usize::from(u16::from_be_bytes([*data.get(12)?, *data.get(13)?]));
    let mut out = Vec::new();
    out.extend_from_slice(data.get(4..8)?);
    out.extend_from_slice(&(count as u16).to_be_bytes());
    out.resize(12 + 16 * count, 0);
    for index in 0..count {
        let entry = 44 + 20 * index;
        let start = word(entry + 4)? as usize;
        let stored = word(entry + 8)? as usize;
        let length = word(entry + 12)? as usize;
        let table = data.get(start..start.checked_add(stored)?)?;
        let at = out.len();
        if length > MAX_FONT || at + length > MAX_FONT {
            return None;
        }
        if stored < length {
            // A zlib stream: past its two-byte header is the deflate data.
            let mut inflated = Vec::new();
            crate::io::deflate::inflate::inflate(table.get(2..)?, &mut inflated, length).ok()?;
            out.extend_from_slice(&inflated);
        } else {
            out.extend_from_slice(table);
        }
        out.resize((at + length).div_ceil(4) * 4, 0);
        let record = 12 + 16 * index;
        out[record..record + 4].copy_from_slice(data.get(entry..entry + 4)?);
        out[record + 8..record + 12].copy_from_slice(&(at as u32).to_be_bytes());
        out[record + 12..record + 16].copy_from_slice(&(length as u32).to_be_bytes());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::super::style::Context;
    use super::*;

    fn droid() -> Arc<Font> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/fonts/DroidSans.ttf"
        );
        Arc::new(Font::parse(Arc::new(std::fs::read(path).expect("fixture")), 0).expect("parses"))
    }

    fn style(family: &str) -> TextStyle {
        TextStyle {
            family: Rc::from(family),
            ..(*Context::initial().style.text).clone()
        }
    }

    #[test]
    fn a_family_is_found_by_name_and_another_is_a_substitute() {
        let mut book = FontBook::new([droid()], false);
        let own = book.face_for('a', &style("Nothing, 'Droid Sans'"));
        assert_eq!(own.map(|found| found.is_substitute), Some(false));
        let other = book.face_for('a', &style("Nothing"));
        assert_eq!(other.map(|found| found.is_substitute), Some(true));
        assert_eq!(book.face_for('\u{378}', &style("Droid Sans")), None);
    }

    #[test]
    fn no_font_sets_nothing() {
        let mut book = FontBook::new([], false);
        assert_eq!(book.face_for('a', &style("Arial")), None);
    }

    #[test]
    fn a_heavier_face_is_nearer_to_bold() {
        let face = |weight, italic| Description {
            families: Vec::new(),
            weight,
            italic,
            stretch: 100,
        };
        let mut bold = style("x");
        bold.weight = 700;
        assert!(distance(&face(900, false), &bold) < distance(&face(400, false), &bold));
        assert!(distance(&face(400, false), &bold) < distance(&face(700, true), &bold));
        let normal = style("x");
        assert!(distance(&face(300, false), &normal) < distance(&face(700, false), &normal));
    }
}
