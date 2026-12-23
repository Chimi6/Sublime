//! Fonts for text whose own are not in the file. The 14 standard fonts,
//! and the common families cut to the same widths (Arial, Times New
//! Roman, Courier New), are drawn in outlines carried here
//! (`standard.bin`, written by `scripts/gen-pdf-fonts.py`), the same on
//! every machine. Another font is looked for by name among the fonts
//! given and the machine's, and else drawn in the standard one most like
//! it; a character those lack comes from any font that has it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::glyphs::Outline;
use crate::draw::geom::Transform;
use crate::io::font::Font as FontFile;
use crate::io::font::cff::Charstrings;
use crate::io::pdf::font::Font;
use crate::io::pdf::tables;

/// The standard faces, in the order `standard.bin` has them.
const STANDARD: &[u8] = include_bytes!("standard.bin");
const SANS: usize = 0;
const SERIF: usize = 2;
const MONO: usize = 6;
const SYMBOL: usize = 8;
const DINGBATS: usize = 9;

/// How far a slanted sans or mono leans (12 degrees).
const LEAN: f64 = 0.2126;

/// A font of whole tables, ready to be drawn from by character.
pub struct Drawable {
    font: Arc<FontFile>,
    charstrings: Option<Charstrings>,
    outlines: RefCell<HashMap<u16, Option<Outline>>>,
}

impl Drawable {
    fn new(font: Arc<FontFile>) -> Option<Drawable> {
        let charstrings = font
            .cff_table()
            .filter(|_| !font.has_glyf())
            .and_then(|table| Charstrings::read(table).ok());
        (font.has_glyf() || charstrings.is_some()).then(|| Drawable {
            font,
            charstrings,
            outlines: RefCell::new(HashMap::new()),
        })
    }

    pub fn outline(&self, character: char) -> Option<Outline> {
        let glyph = self.font.glyph(character)?;
        if let Some(known) = self.outlines.borrow().get(&glyph) {
            return known.clone();
        }
        let path = match (&self.charstrings, self.font.cff_table()) {
            (Some(charstrings), Some(table)) => charstrings.outline(table, glyph),
            _ => self.font.glyf_outline(glyph),
        };
        let scale = 1.0 / f64::from(self.font.units_per_em);
        let outline = path.map(|path| Outline {
            path: Rc::new(path),
            to_em: Transform::scale(scale, scale),
        });
        self.outlines.borrow_mut().insert(glyph, outline.clone());
        outline
    }

    /// A character's advance in ems.
    pub fn advance(&self, character: char) -> f64 {
        let glyph = self.font.glyph(character).unwrap_or(0);
        f64::from(self.font.advance(glyph)) / f64::from(self.font.units_per_em)
    }
}

/// What is known of a font that is not there.
#[derive(Debug, Clone)]
pub struct Wanted {
    /// Its name in lower case, without a subset's prefix.
    name: String,
    /// The name's family: its letters and digits before any style.
    family: String,
    bold: bool,
    italic: bool,
    serif: bool,
    fixed: bool,
}

impl Wanted {
    pub fn new(font: &Font, flags: Option<i64>) -> Wanted {
        let name = font.name.to_ascii_lowercase();
        let stem = name.split(['-', ',']).next().unwrap_or("");
        let mut family: String = stem.chars().filter(|char| char.is_alphanumeric()).collect();
        for ending in ["psmt", "mt", "ps", "bold", "italic", "regular"] {
            if let Some(cut) = family.strip_suffix(ending)
                && !cut.is_empty()
            {
                family = cut.to_string();
            }
        }
        let flags = flags.unwrap_or(0);
        let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
        let is_sans = has(&["sans", "arial", "helvet", "gothic", "verdana", "calibri"]);
        Wanted {
            bold: font.bold,
            italic: font.italic,
            serif: !is_sans
                && (flags & 2 != 0
                    || has(&[
                        "times", "serif", "roman", "georgia", "garamond", "palatino", "book",
                        "cambria", "minion", "century", "mincho", "song", "ming",
                    ])),
            fixed: flags & 1 != 0 || has(&["courier", "mono", "consolas", "typewriter"]),
            name,
            family,
        }
    }

    /// The encoding of the two standard fonts that are not of letters.
    pub fn symbols(&self) -> Option<&'static [u16; 256]> {
        match self.standard().0 {
            SYMBOL => Some(&tables::SYMBOL),
            DINGBATS => Some(&tables::ZAPF_DINGBATS),
            _ => None,
        }
    }

    /// The standard face for the font, and whether it is one of the
    /// standard fonts or cut to one's widths.
    fn standard(&self) -> (usize, bool) {
        let is = |families: &[&str]| families.contains(&self.family.as_str());
        if self.name.contains("dingbats") || self.name == "zadb" {
            return (DINGBATS, true);
        }
        if is(&["symbol", "symbolmt"]) {
            return (SYMBOL, true);
        }
        let bold = usize::from(self.bold);
        let italic = usize::from(self.italic);
        let is_sans = is(&[
            "helvetica",
            "arial",
            "liberationsans",
            "arimo",
            "nimbussans",
        ]);
        let is_serif = is(&[
            "times",
            "timesroman",
            "timesnewroman",
            "liberationserif",
            "tinos",
        ]);
        let is_mono = is(&[
            "courier",
            "couriernew",
            "liberationmono",
            "cousine",
            "courierstd",
        ]);
        let base = if is_mono || (self.fixed && !is_sans && !is_serif) {
            MONO + bold
        } else if is_serif || (self.serif && !is_sans) {
            SERIF + bold + 2 * italic
        } else {
            SANS + bold
        };
        (base, is_sans || is_serif || is_mono)
    }
}

pub struct StandIns {
    standard: HashMap<usize, Option<Rc<Drawable>>>,
    given: Vec<Arc<FontFile>>,
    /// Faces for characters nothing asked for has, by character and the
    /// standard face the font is most like.
    found: HashMap<(char, usize), Option<Rc<Drawable>>>,
    loaded: Vec<(Arc<FontFile>, Rc<Drawable>)>,
    /// Whether the machine's fonts are looked through.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    installed: bool,
    #[cfg(not(target_arch = "wasm32"))]
    system: crate::io::font::system::SystemFonts,
    /// Font files read, by path and face.
    #[cfg(not(target_arch = "wasm32"))]
    read: HashMap<(std::path::PathBuf, u32), Arc<FontFile>>,
    #[cfg(not(target_arch = "wasm32"))]
    listed: Option<Vec<crate::io::font::system::Installed>>,
}

impl StandIns {
    pub fn new(given: Vec<Arc<FontFile>>, installed: bool) -> StandIns {
        StandIns {
            standard: HashMap::new(),
            given,
            found: HashMap::new(),
            loaded: Vec::new(),
            installed,
            #[cfg(not(target_arch = "wasm32"))]
            system: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            read: HashMap::new(),
            #[cfg(not(target_arch = "wasm32"))]
            listed: None,
        }
    }

    /// Fonts given since: what was not found may be now.
    pub fn give(&mut self, fonts: Vec<Arc<FontFile>>) {
        self.given = fonts;
        self.found.clear();
    }

    fn standard(&mut self, index: usize) -> Option<Rc<Drawable>> {
        let face = self.standard.entry(index).or_insert_with(|| {
            let font = FontFile::parse_embedded(Arc::new(standard_face(index)?), 0).ok()?;
            Drawable::new(Arc::new(font)).map(Rc::new)
        });
        face.clone()
    }

    /// The face for a font, how far to lean it, and whether it is the
    /// font asked for or as good as it.
    pub fn face(&mut self, wanted: &Wanted) -> (Option<Rc<Drawable>>, f64, bool) {
        let (index, is_known) = wanted.standard();
        if !is_known {
            if let Some(face) = self.named(wanted) {
                return (Some(face), 0.0, true);
            }
        }
        let is_leaned = wanted.italic && (index < SERIF || (MONO..SYMBOL).contains(&index));
        let lean = if is_leaned { LEAN } else { 0.0 };
        (self.standard(index), lean, is_known)
    }

    /// The font itself, among those given or installed.
    fn named(&mut self, wanted: &Wanted) -> Option<Rc<Drawable>> {
        let squeezed = |name: &str| -> String {
            name.chars()
                .filter(|char| char.is_alphanumeric())
                .collect::<String>()
                .to_lowercase()
        };
        if wanted.family.is_empty() {
            return None;
        }
        let is_it = |description: &crate::io::font::outline::Description| {
            let is_bold = description.weight >= 600;
            is_bold == wanted.bold
                && description.italic == wanted.italic
                && description
                    .families
                    .iter()
                    .any(|family| squeezed(family) == wanted.family)
        };
        let given = self.given.iter().find(|font| is_it(&font.description()));
        if let Some(font) = given.cloned() {
            return self.loaded(font);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self.installed {
            let listed = self
                .listed
                .get_or_insert_with(crate::io::font::system::installed);
            let found = listed.iter().find(|font| is_it(&font.description))?;
            let data = std::fs::read(&found.path).ok()?;
            let font = FontFile::parse(Arc::new(data), found.face).ok()?;
            return self.loaded(Arc::new(font));
        }
        None
    }

    /// An installed font of the common families with `character`, in the
    /// weight and slant wanted.
    #[cfg(not(target_arch = "wasm32"))]
    fn in_style(&mut self, character: char, like: usize, wanted: &Wanted) -> Option<Arc<FontFile>> {
        let families: &[&str] = match like {
            SERIF..MONO => &[
                "liberation serif",
                "times new roman",
                "dejavu serif",
                "noto serif",
            ],
            MONO..SYMBOL => &[
                "liberation mono",
                "courier new",
                "dejavu sans mono",
                "menlo",
            ],
            _ => &["liberation sans", "arial", "noto sans", "dejavu sans"],
        };
        let listed = self
            .listed
            .get_or_insert_with(crate::io::font::system::installed);
        families.iter().find_map(|family| {
            let face = listed.iter().find(|face| {
                (face.description.weight >= 600) == wanted.bold
                    && face.description.italic == wanted.italic
                    && face.description.families.iter().any(|name| name == family)
            })?;
            let known = self.read.get(&(face.path.clone(), face.face)).cloned();
            let font = known.or_else(|| {
                let data = std::fs::read(&face.path).ok()?;
                FontFile::parse(Arc::new(data), face.face)
                    .ok()
                    .map(Arc::new)
            })?;
            self.read
                .insert((face.path.clone(), face.face), Arc::clone(&font));
            font.glyph(character).is_some().then_some(font)
        })
    }

    fn loaded(&mut self, font: Arc<FontFile>) -> Option<Rc<Drawable>> {
        let known = self
            .loaded
            .iter()
            .find(|(known, _)| Arc::ptr_eq(known, &font));
        if let Some((_, face)) = known {
            return Some(Rc::clone(face));
        }
        let face = Rc::new(Drawable::new(Arc::clone(&font))?);
        self.loaded.push((font, Rc::clone(&face)));
        Some(face)
    }

    /// A face with `character`: the standard one like the font wanted, or
    /// any that has it.
    pub fn with(&mut self, character: char, wanted: &Wanted) -> Option<Rc<Drawable>> {
        let (like, _) = wanted.standard();
        let key = (character, like);
        for index in [like, SANS, SYMBOL, DINGBATS] {
            if let Some(face) = self.standard(index)
                && face.font.glyph(character).is_some()
            {
                return Some(face);
            }
        }
        if let Some(known) = self.found.get(&key) {
            return known.clone();
        }
        let mut font = self
            .given
            .iter()
            .find(|font| font.glyph(character).is_some())
            .cloned();
        // What a private character is only its own font knows.
        #[cfg(not(target_arch = "wasm32"))]
        let is_private = ('\u{E000}'..='\u{F8FF}').contains(&character);
        #[cfg(not(target_arch = "wasm32"))]
        if font.is_none() && self.installed && !is_private {
            font = self.in_style(character, like, wanted);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if font.is_none() && self.installed && !is_private {
            font = self.system.font_for(character).map(|(_, font)| font);
        }
        let face = font.take().and_then(|font| self.loaded(font));
        self.found.insert(key, face.clone());
        face
    }
}

/// A face of `standard.bin`, inflated.
fn standard_face(index: usize) -> Option<Vec<u8>> {
    let word = |at: usize| -> Option<usize> {
        let bytes = STANDARD.get(at..at + 4)?;
        Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
    };
    let count = word(0)?;
    let mut start = 4 + 8 * count;
    for before in 0..index {
        start += word(4 + 8 * before)?;
    }
    let packed = STANDARD.get(start..start + word(4 + 8 * index)?)?;
    let mut out = Vec::new();
    crate::io::deflate::inflate::inflate(packed, &mut out, word(8 + 8 * index)?).ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_standard_face_draws_its_letters() {
        let mut stand_ins = StandIns::new(Vec::new(), false);
        for index in 0..SYMBOL {
            let face = stand_ins.standard(index).unwrap();
            for character in 'A'..='z' {
                assert!(face.outline(character).is_some(), "{index} {character}");
            }
            assert!(face.advance('A') > 0.5);
        }
        let symbol = stand_ins.standard(SYMBOL).unwrap();
        assert!(symbol.outline('α').is_some());
        let dingbats = stand_ins.standard(DINGBATS).unwrap();
        assert!(dingbats.outline('✓').is_some());
    }
}
