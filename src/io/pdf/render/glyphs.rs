//! A PDF font as drawing needs it: from a code in a string to an outline
//! and how far it moves the text along.
//!
//! The outlines come from the font program in the file (TrueType, CFF,
//! Type 1), found by glyph id, name or character as the font's kind has
//! it; a Type 3 font's glyphs are drawings, which the interpreter runs. A
//! font that is not in the file is drawn in one of `stand_in`'s, squeezed
//! to the widths the file gives.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use super::function::numbers;
use super::stand_in::{Drawable, StandIns, Wanted};
use crate::draw::geom::{Path, Transform};
use crate::io::font::Font as FontFile;
use crate::io::font::cff::{self, Charstrings, Naming};
use crate::io::font::embedded::{mac_index, mac_name};
use crate::io::font::type1::Type1;
use crate::io::pdf::document::Document;
use crate::io::pdf::font::{Code, Font, Glyph as Named, glyph_unicode};
use crate::io::pdf::object::{Dictionary, Object};
use crate::io::pdf::tables;

/// An outline and the map from its units to the text's em.
#[derive(Clone)]
pub struct Outline {
    pub path: Rc<Path>,
    pub to_em: Transform,
}

/// A Type 3 font: what draws each code, and where.
pub struct Drawn {
    pub glyphs: HashMap<u8, Object>,
    pub matrix: Transform,
    pub resources: Option<Dictionary>,
}

pub struct DrawFont {
    /// How strings split into codes, and what each is and how wide.
    pub text: Font,
    program: Program,
    /// The glyph names `/Differences` gives codes.
    names: HashMap<u8, String>,
    /// Whether the font has an encoding of its own beside its program's.
    has_encoding: bool,
    is_symbolic: bool,
    /// Whether a composite font's codes are characters: its ToUnicode map
    /// is the identity, by name.
    is_text: bool,
    /// Whether its codes are glyph ids of a font that is not here.
    is_numbered: bool,
    /// `/CIDToGIDMap`, when it is a stream.
    to_glyph: Option<Vec<u8>>,
    /// CIDs of Adobe-Japan1 by character, for encodings of characters.
    japan1: Option<HashMap<char, u32>>,
    /// The encoding a symbol font's codes are in, whatever is said.
    symbols: Option<&'static [u16; 256]>,
    /// How glyphs are placed in vertical writing.
    vertical: Option<Vertical>,
    outlines: RefCell<HashMap<u32, Option<Outline>>>,
    /// Why the font's own program is not what is drawn with.
    pub trouble: Option<Trouble>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// Not in the file, and not one of the standard fonts.
    Missing,
    /// In the file, but it cannot be read.
    Unreadable,
}

enum Program {
    TrueType(Box<FontFile>),
    Cff(Box<CffProgram>),
    Type1(Box<Type1Program>),
    Type3(Drawn),
    StandIn {
        face: Rc<Drawable>,
        /// How far the glyphs lean, for a slanted face there is none of.
        lean: f64,
    },
    /// A composite font not in the file: each character from whichever
    /// font has it.
    Search(Wanted),
}

struct CffProgram {
    table: Vec<u8>,
    charstrings: Charstrings,
    naming: Naming,
    by_name: HashMap<String, u16>,
    by_character: HashMap<u16, u16>,
    by_cid: HashMap<u16, u16>,
}

struct Type1Program {
    font: Type1,
    by_character: HashMap<u16, String>,
}

/// Vertical metrics: each glyph's advance and the place of its origin.
struct Vertical {
    default: [f64; 2],
    /// First and last CID, advance, and origin.
    ranges: Vec<(u32, u32, [f64; 3])>,
}

fn character_of(name: &str) -> Option<u16> {
    match glyph_unicode(name.as_bytes()) {
        Named::One(value) => Some(value),
        Named::Spelled("fi") => Some(0xFB01),
        Named::Spelled("fl") => Some(0xFB02),
        _ => None,
    }
}

/// The glyph a font of names calls a character: the usual name of it.
fn standard_name(code: u8) -> Option<String> {
    let character = tables::STANDARD[usize::from(code)];
    name_of(character)
}

/// The first name the glyph list has for a character, those of Zapf
/// Dingbats (`a48`) passed over.
fn name_of(character: u16) -> Option<String> {
    let mut start = 0;
    let ends = tables::GLYPH_ENDS.iter().map(|end| usize::from(*end));
    ends.zip(tables::GLYPH_CODES).find_map(|(end, code)| {
        let name = &tables::GLYPH_NAMES[start..end];
        start = end;
        let is_numbered = name.len() > 1 && name[1..].bytes().all(|byte| byte.is_ascii_digit());
        (code == character && !is_numbered).then(|| name.to_string())
    })
}

impl CffProgram {
    fn read(table: Vec<u8>) -> Option<CffProgram> {
        let charstrings = Charstrings::read(&table).ok()?;
        let naming = cff::naming(&table)?;
        let mut by_name = HashMap::new();
        let mut by_character = HashMap::new();
        for (glyph, name) in naming.names.iter().enumerate() {
            by_name.entry(name.clone()).or_insert(glyph as u16);
            // `a.sc` is an a, but only where there is no plain one.
            if let Some(character) = character_of(name) {
                if name.contains('.') {
                    by_character.entry(character).or_insert(glyph as u16);
                } else {
                    by_character.insert(character, glyph as u16);
                }
            }
        }
        let cids = naming.cids.iter().enumerate();
        let by_cid = cids.map(|(glyph, cid)| (*cid, glyph as u16)).collect();
        Some(CffProgram {
            table,
            charstrings,
            naming,
            by_name,
            by_character,
            by_cid,
        })
    }

    fn outline(&self, glyph: u16) -> Option<Outline> {
        let (mut path, accented) = self.charstrings.drawn(&self.table, glyph)?;
        if let Some([dx, dy, base, accent]) = accented {
            for (code, x, y) in [(base, 0.0, 0.0), (accent, dx, dy)] {
                let part = standard_name(code as u8)
                    .and_then(|name| self.by_name.get(&name))
                    .and_then(|part| self.charstrings.drawn(&self.table, *part));
                if let Some((part, _)) = part {
                    path.append(&part, &Transform::translate(x, y));
                }
            }
        }
        let [a, b, c, d, e, f] = self
            .charstrings
            .matrix(&self.table, glyph)
            .unwrap_or([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
        Some(Outline {
            path: Rc::new(path),
            to_em: Transform::new(a, b, c, d, e, f),
        })
    }
}

fn file_outline(font: &FontFile, glyph: u16) -> Option<Outline> {
    let path = font.glyf_outline(glyph)?;
    let scale = 1.0 / f64::from(font.units_per_em);
    Some(Outline {
        path: Rc::new(path),
        to_em: Transform::scale(scale, scale),
    })
}

/// The descendant of a composite font.
fn descendant(document: &Document<'_>, dictionary: &Dictionary) -> Option<Dictionary> {
    let fonts = document.resolve(dictionary.get(b"DescendantFonts")?).ok()?;
    let font = match &fonts {
        Object::Array(items) => document.resolve(items.first()?).ok()?,
        _ => fonts,
    };
    font.as_dictionary().cloned()
}

impl DrawFont {
    pub fn load(
        document: &Document<'_>,
        dictionary: &Dictionary,
        stand_ins: &mut StandIns,
    ) -> DrawFont {
        // Entries of a font dictionary may be references: `Font` reads
        // some of them only in place.
        let dictionary = &document.shallow(dictionary);
        let text = Font::load(document, dictionary);
        let entry = |key: &[u8]| dictionary.get(key);
        let descendant = if text.is_composite() {
            descendant(document, dictionary).map(|font| document.shallow(&font))
        } else {
            None
        };
        let holder = descendant.as_ref().unwrap_or(dictionary);
        let descriptor = holder
            .get(b"FontDescriptor")
            .and_then(Object::as_dictionary)
            .map(|descriptor| document.shallow(descriptor));
        let flags = descriptor
            .as_ref()
            .and_then(|descriptor| descriptor.get(b"Flags"))
            .and_then(Object::as_integer);
        let mut names = HashMap::new();
        let mut has_encoding = false;
        match entry(b"Encoding") {
            Some(Object::Name(name)) => {
                has_encoding = matches!(
                    name.as_slice(),
                    b"WinAnsiEncoding" | b"MacRomanEncoding" | b"StandardEncoding"
                );
            }
            Some(Object::Dictionary(encoding)) => {
                has_encoding = encoding.get(b"BaseEncoding").is_some();
                let differences = encoding
                    .get(b"Differences")
                    .and_then(|object| document.resolve(object).ok());
                let mut code = 0i64;
                for item in differences.iter().filter_map(Object::as_array).flatten() {
                    match document.resolve(item) {
                        Ok(Object::Name(name)) => {
                            if let Ok(code) = u8::try_from(code) {
                                names.insert(code, String::from_utf8_lossy(&name).into_owned());
                            }
                            code = code.saturating_add(1);
                        }
                        Ok(other) => code = other.as_integer().unwrap_or(code),
                        Err(_) => {}
                    }
                }
            }
            _ => {}
        }
        let mut symbols = None;
        let is_type3 = entry(b"Subtype").and_then(Object::as_name) == Some(b"Type3");
        let mut trouble = None;
        let program = if is_type3 {
            type3(document, dictionary, &names)
        } else {
            let read = descriptor
                .as_ref()
                .map_or(Ok(None), |descriptor| embedded(document, descriptor));
            match read {
                Ok(Some(program)) => program,
                other => {
                    let wanted = Wanted::new(&text, flags);
                    symbols = wanted.symbols();
                    let (program, is_known) = substitute(&text, wanted, stand_ins);
                    trouble = match other {
                        Err(()) => Some(Trouble::Unreadable),
                        Ok(_) if is_known => None,
                        Ok(_) => Some(Trouble::Missing),
                    };
                    program
                }
            }
        };
        let to_glyph = descendant
            .as_ref()
            .and_then(|font| font.get(b"CIDToGIDMap"))
            .filter(|map| matches!(map, Object::Stream(..)))
            .and_then(|map| document.stream_data(map).ok())
            .map(|(_, data)| data);
        let needs_cids = text.is_composite()
            && text.is_japan1()
            && matches!(program, Program::TrueType(_) | Program::Cff(_));
        let japan1 = needs_cids.then(|| {
            let mut characters = HashMap::new();
            let mut spelled = String::new();
            for cid in 0..24_000 {
                spelled.clear();
                crate::io::cjk::japan1(cid, &mut spelled);
                let mut parts = spelled.chars();
                if let (Some(character), None) = (parts.next(), parts.next()) {
                    characters.entry(character).or_insert(cid);
                }
            }
            characters
        });
        let vertical = text
            .vertical
            .then(|| vertical(document, descendant.as_ref().unwrap_or(dictionary)));
        DrawFont {
            is_symbolic: flags.is_some_and(|flags| flags & 4 != 0 && flags & 32 == 0),
            is_text: entry(b"ToUnicode")
                .and_then(Object::as_name)
                .is_some_and(|name| name.starts_with(b"Identity")),
            is_numbered: matches!(program, Program::Search(_))
                && entry(b"Encoding")
                    .and_then(Object::as_name)
                    .is_some_and(|name| name.starts_with(b"Identity")),
            text,
            program,
            names,
            has_encoding,
            to_glyph,
            japan1,
            symbols,
            vertical,
            outlines: RefCell::new(HashMap::new()),
            trouble,
        }
    }

    /// The glyph drawings of a Type 3 font.
    pub fn drawn(&self) -> Option<&Drawn> {
        match &self.program {
            Program::Type3(drawn) => Some(drawn),
            _ => None,
        }
    }

    /// In vertical writing, a code's advance down and its origin, in ems.
    pub fn vertical(&self, code: &Code) -> Option<[f64; 3]> {
        let vertical = self.vertical.as_ref()?;
        let cid = self.text.cid(code.code).unwrap_or(0);
        let own = vertical
            .ranges
            .iter()
            .find(|(first, last, _)| (*first..=*last).contains(&cid));
        let metrics = match own {
            Some((_, _, metrics)) => *metrics,
            None => {
                let [origin, advance] = vertical.default;
                [advance, code.advance * 500.0, origin]
            }
        };
        Some(metrics.map(|metric| metric / 1000.0))
    }

    /// The outline of a code; `None` when there is nothing to draw it with.
    pub fn outline(&self, code: &Code, stand_ins: &mut StandIns) -> Option<Outline> {
        if let Some(known) = self.outlines.borrow().get(&code.code) {
            return known.clone();
        }
        let found = self.find(code, stand_ins);
        self.outlines.borrow_mut().insert(code.code, found.clone());
        found
    }

    fn find(&self, code: &Code, stand_ins: &mut StandIns) -> Option<Outline> {
        match &self.program {
            Program::TrueType(font) => {
                let glyph = if self.text.is_composite() {
                    self.numbered(code.code)
                } else {
                    self.true_type_glyph(font, code.code as u8)
                };
                file_outline(font, glyph.unwrap_or(0))
            }
            Program::Cff(program) => {
                let glyph = if self.text.is_composite() {
                    let cid = self.cid(code.code)?;
                    if self.to_glyph.is_some() {
                        self.numbered(code.code)
                    } else if program.naming.is_cid {
                        program.by_cid.get(&u16::try_from(cid).ok()?).copied()
                    } else {
                        u16::try_from(cid).ok()
                    }
                } else {
                    self.cff_glyph(program, code.code as u8)
                };
                program.outline(glyph.unwrap_or(0))
            }
            Program::Type1(program) => {
                let name = self.type1_name(program, code.code as u8)?;
                let path = program.font.outline(&name, &standard_name)?;
                let [a, b, c, d, e, f] = program.font.matrix;
                Some(Outline {
                    path: Rc::new(path),
                    to_em: Transform::new(a, b, c, d, e, f),
                })
            }
            Program::Type3(_) => None,
            Program::StandIn { face, lean } => {
                let character = self.character(code.code)?;
                let outline = face.outline(character)?;
                Some(self.fitted(outline, face.advance(character), code.advance, *lean))
            }
            Program::Search(wanted) => {
                let character = self.character(code.code)?;
                let face = stand_ins.with(character, wanted)?;
                let outline = face.outline(character)?;
                Some(self.fitted(outline, face.advance(character), code.advance, 0.0))
            }
        }
    }

    /// A stand-in's outline, leaned, and squeezed where it is wider than
    /// the file says the glyph is.
    fn fitted(&self, outline: Outline, own: f64, asked: f64, lean: f64) -> Outline {
        let squeeze = if asked > 0.0 && own > asked * 1.01 {
            asked / own
        } else {
            1.0
        };
        let shaped = Transform::new(squeeze, 0.0, lean, 1.0, 0.0, 0.0);
        Outline {
            path: outline.path,
            to_em: shaped.then(&outline.to_em),
        }
    }

    /// The character a code stands for, for finding it in another font.
    pub fn character(&self, code: u32) -> Option<char> {
        if let Some(symbols) = self.symbols
            && !self.text.is_composite()
            && let Ok(byte) = u8::try_from(code)
            && !self.names.contains_key(&byte)
        {
            let character = char::from_u32(u32::from(symbols[usize::from(byte)]));
            return character.filter(|character| *character != '\0');
        }
        if !self.text.is_composite()
            && let Some(character) = u8::try_from(code)
                .ok()
                .and_then(|code| self.text.encoded(code))
        {
            return Some(character);
        }
        if self.is_text {
            return char::from_u32(code);
        }
        let mut spelled = String::new();
        self.text.text(code, &mut spelled);
        if spelled.is_empty() && self.is_numbered {
            // Glyphs of a font that is not here: the first few hundred are
            // in the same order in every font of Microsoft's.
            let name = mac_name(code as usize);
            return character_of(name).and_then(|value| char::from_u32(u32::from(value)));
        }
        let mut parts = spelled.chars();
        match (parts.next(), parts.next()) {
            (Some('f'), Some('i')) => Some('\u{FB01}'),
            (Some('f'), Some('l')) => Some('\u{FB02}'),
            // Symbol fonts of Windows give their codes in a private area.
            (Some(private @ '\u{F000}'..='\u{F0FF}'), None) => match self.symbols {
                Some(symbols) => {
                    let character = symbols[private as usize & 0xFF];
                    char::from_u32(u32::from(character))
                }
                None => Some(private),
            },
            (first, _) => first,
        }
    }

    fn cid(&self, code: u32) -> Option<u32> {
        if let Some(cid) = self.text.cid(code) {
            return Some(cid);
        }
        let character = self.character(code)?;
        self.japan1.as_ref()?.get(&character).copied()
    }

    /// The glyph of a composite TrueType font's code.
    fn numbered(&self, code: u32) -> Option<u16> {
        let cid = self.cid(code)?;
        match &self.to_glyph {
            Some(map) => {
                let at = 2 * cid as usize;
                let pair = map.get(at..at + 2)?;
                Some(u16::from_be_bytes([pair[0], pair[1]]))
            }
            None => u16::try_from(cid).ok(),
        }
    }

    fn true_type_glyph(&self, font: &FontFile, code: u8) -> Option<u16> {
        let number = u32::from(code);
        let symbol = font.numbered_map(3, 0);
        let mac = font.numbered_map(1, 0);
        let by_code = || {
            let symbolic = symbol.as_ref().and_then(|map| {
                map.glyph(0xF000 + number)
                    .or_else(|| map.glyph(number))
                    .or_else(|| map.glyph(0xF100 + number))
            });
            symbolic.or_else(|| mac.as_ref()?.glyph(number))
        };
        let is_encoded = self.has_encoding || !self.names.is_empty();
        if (self.is_symbolic && symbol.is_some()) || !is_encoded {
            if let Some(glyph) = by_code() {
                return Some(glyph);
            }
        }
        let name = self.names.get(&code);
        let character = match name {
            Some(name) => character_of(name),
            None => self.text.encoded(code).map(|char| char as u32 as u16),
        };
        let unicode = font.numbered_map(3, 1).or_else(|| font.numbered_map(0, 3));
        let by_character = character.and_then(|character| {
            unicode
                .as_ref()
                .and_then(|map| map.glyph(u32::from(character)))
                .or_else(|| font.glyph(char::from_u32(u32::from(character))?))
                .or_else(|| {
                    let place = tables::MAC_ROMAN
                        .iter()
                        .position(|known| *known == character)?;
                    mac.as_ref()?.glyph(place as u32)
                })
        });
        let by_name = || {
            let own = name.cloned().or_else(|| name_of(character?))?;
            if let Some(glyph) = font.post_names().iter().position(|known| *known == own) {
                return u16::try_from(glyph).ok();
            }
            // `g37` and `glyph37`: a glyph by its number.
            let digits = own.trim_start_matches(|char: char| !char.is_ascii_digit());
            let is_number = own.starts_with('g') && !digits.is_empty();
            digits.parse().ok().filter(|_| is_number)
        };
        by_character
            .or_else(by_name)
            .or_else(by_code)
            .or_else(|| font.any_map()?.glyph(number))
            .or_else(|| {
                // With no map at all, glyphs are in the usual order of
                // their names, or codes are glyphs.
                if font.any_map().is_some() {
                    return None;
                }
                let own = name.cloned().or_else(|| name_of(character?));
                let named = own.filter(|_| is_encoded);
                named
                    .and_then(|name| mac_index(&name))
                    .or(Some(u16::from(code)))
            })
    }

    fn cff_glyph(&self, program: &CffProgram, code: u8) -> Option<u16> {
        if program.naming.is_cid {
            return Some(u16::from(code));
        }
        if let Some(name) = self.names.get(&code) {
            let named = program.by_name.get(name).copied();
            return named.or_else(|| program.by_character.get(&character_of(name)?).copied());
        }
        if !self.has_encoding
            && let Some(encoding) = &program.naming.encoding
        {
            let own = encoding.iter().find(|(known, _)| *known == code);
            return own.map(|(_, glyph)| *glyph);
        }
        let character = self.text.encoded(code)? as u32 as u16;
        program
            .by_character
            .get(&character)
            .or_else(|| program.by_character.get(&twin(character)?))
            .copied()
    }

    fn type1_name(&self, program: &Type1Program, code: u8) -> Option<String> {
        if let Some(name) = self.names.get(&code) {
            if program.font.has(name) {
                return Some(name.clone());
            }
            return program.by_character.get(&character_of(name)?).cloned();
        }
        if !self.has_encoding
            && let Some(encoding) = &program.font.encoding
        {
            let own = encoding.iter().rev().find(|(known, _)| *known == code);
            return own.map(|(_, name)| name.clone());
        }
        let character = self.text.encoded(code)? as u32 as u16;
        program
            .by_character
            .get(&character)
            .or_else(|| program.by_character.get(&twin(character)?))
            .cloned()
    }
}

/// The other code of a character that has two.
fn twin(character: u16) -> Option<u16> {
    Some(match character {
        0x00A0 => 0x0020,
        0x00AD => 0x002D,
        0x03BC => 0x00B5,
        0x00B5 => 0x03BC,
        0x2126 => 0x03A9,
        0x03A9 => 0x2126,
        0x2206 => 0x0394,
        0x0394 => 0x2206,
        0x2215 => 0x2044,
        0x2219 => 0x00B7,
        0x02C9 => 0x00AF,
        _ => return None,
    })
}

/// The font program a descriptor holds: none, or one that cannot be read.
fn embedded(document: &Document<'_>, descriptor: &Dictionary) -> Result<Option<Program>, ()> {
    let file = [&b"FontFile"[..], b"FontFile2", b"FontFile3"]
        .into_iter()
        .find_map(|key| descriptor.get(key))
        .filter(|file| matches!(file, Object::Stream(..)));
    let Some(file) = file else {
        return Ok(None);
    };
    let data = document.whole_stream(file).ok_or(())?;
    if data.is_empty() {
        return Err(());
    }
    // What the bytes are counts, not which key they are under.
    let is_sfnt = [&b"\0\x01\0\0"[..], b"true", b"OTTO", b"ttcf"]
        .iter()
        .any(|magic| data.starts_with(magic));
    if is_sfnt {
        let font = FontFile::parse_embedded(Arc::new(data), 0).map_err(|_| ())?;
        if font.has_glyf() {
            return Ok(Some(Program::TrueType(Box::new(font))));
        }
        let table = font.cff_table().ok_or(())?.to_vec();
        let program = CffProgram::read(table).ok_or(())?;
        return Ok(Some(Program::Cff(Box::new(program))));
    }
    if data.starts_with(b"%!") || data[0] == 0x80 {
        let font = Type1::read(&data).map_err(|_| ())?;
        let mut names: Vec<&str> = font.names().collect();
        // Plain names last, to stand over `a.sc` and the like.
        crate::order::sort_by_key(&mut names, |name| (!name.contains('.'), *name));
        let by_character = names
            .into_iter()
            .filter_map(|name| Some((character_of(name)?, name.to_string())))
            .collect();
        return Ok(Some(Program::Type1(Box::new(Type1Program {
            by_character,
            font,
        }))));
    }
    let program = CffProgram::read(data).ok_or(())?;
    Ok(Some(Program::Cff(Box::new(program))))
}

fn type3(document: &Document<'_>, dictionary: &Dictionary, names: &HashMap<u8, String>) -> Program {
    let procedures = dictionary
        .get(b"CharProcs")
        .and_then(|object| document.resolve(object).ok());
    let mut glyphs = HashMap::new();
    if let Some(procedures) = procedures.as_ref().and_then(Object::as_dictionary) {
        for (code, name) in names {
            if let Some(glyph) = procedures.get(name.as_bytes()) {
                glyphs.insert(*code, glyph.clone());
            }
        }
    }
    let matrix = numbers(document, dictionary.get(b"FontMatrix"));
    let matrix = match matrix[..] {
        [a, b, c, d, e, f] => Transform::new(a, b, c, d, e, f),
        _ => Transform::scale(0.001, 0.001),
    };
    Program::Type3(Drawn {
        glyphs,
        matrix,
        resources: dictionary
            .get(b"Resources")
            .and_then(Object::as_dictionary)
            .cloned(),
    })
}

/// What draws a font that is not in the file, and whether that is as it
/// should be: a standard font's double, or the font itself, installed.
fn substitute(text: &Font, wanted: Wanted, stand_ins: &mut StandIns) -> (Program, bool) {
    if text.is_composite() {
        return (Program::Search(wanted), false);
    }
    let (face, lean, is_known) = stand_ins.face(&wanted);
    match face {
        Some(face) => (Program::StandIn { face, lean }, is_known),
        None => (Program::Search(wanted), false),
    }
}

fn vertical(document: &Document<'_>, font: &Dictionary) -> Vertical {
    let default = numbers(document, font.get(b"DW2"));
    let mut ranges = Vec::new();
    let items = font
        .get(b"W2")
        .and_then(|object| document.resolve(object).ok());
    let items = items.as_ref().and_then(Object::as_array).unwrap_or(&[]);
    let number = |at: usize| items.get(at).and_then(Object::as_number);
    let mut at = 0;
    while let (Some(first), Some(second)) = (number(at), items.get(at + 1)) {
        let first = first.max(0.0) as u32;
        if let (Some(last), Some(advance), Some(x), Some(y)) = (
            second.as_number(),
            number(at + 2),
            number(at + 3),
            number(at + 4),
        ) {
            ranges.push((first, last.max(0.0) as u32, [advance, x, y]));
            at += 5;
        } else {
            let own = numbers(document, Some(second));
            for (index, metrics) in own.chunks_exact(3).enumerate() {
                let cid = first.saturating_add(index as u32);
                ranges.push((cid, cid, [metrics[0], metrics[1], metrics[2]]));
            }
            at += 2;
        }
    }
    Vertical {
        default: <[f64; 2]>::try_from(default).unwrap_or([880.0, -1000.0]),
        ranges,
    }
}
