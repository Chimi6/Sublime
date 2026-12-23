//! Fonts as other files embed them (a PDF's `FontFile2`): cut down to the
//! glyphs used, often without the tables a font on a machine must have.
//! Every character map is read as it is numbered, since a PDF says which
//! one its codes are looked up in.

use std::sync::Arc;

use super::{CharMap, Font, FontError, fail, i16_at, table_directory, u16_at, u32_at};

impl Font {
    /// As `parse`, taking a font without a character map, names, or
    /// metrics: what is missing is empty or a usual value.
    pub fn parse_embedded(data: Arc<Vec<u8>>, face: u32) -> Result<Font, FontError> {
        let (_, tables) = table_directory(&data, face)?;
        let mut font = Font {
            data,
            tables,
            map: CharMap {
                format: 4,
                table: Vec::new(),
            },
            units_per_em: 1000,
            glyph_count: 0,
            long_loca: false,
            horizontal_metrics: 0,
            ascent: 0,
            descent: 0,
            cap_height: 0,
            bbox: [0; 4],
            italic_angle: 0.0,
            weight: 400,
            fixed_pitch: false,
            family: String::new(),
        };
        if font.table(b"glyf").is_none() && font.table(b"CFF ").is_none() {
            return Err(fail("the font has no outlines"));
        }
        if let Some(head) = font.table(b"head") {
            let units = u16_at(head, 18).unwrap_or(1000).max(16);
            let long_loca = i16_at(head, 50).unwrap_or(0) != 0;
            (font.units_per_em, font.long_loca) = (units, long_loca);
        }
        let count = font.table(b"maxp").and_then(|maxp| u16_at(maxp, 4).ok());
        let loca = font.table(b"loca").map_or(0, <[u8]>::len);
        // The glyphs are as many as `loca` holds, whatever is declared.
        let held = (loca / if font.long_loca { 4 } else { 2 }).saturating_sub(1);
        font.glyph_count = match count {
            Some(count) => count,
            None => u16::try_from(held).unwrap_or(u16::MAX),
        };
        let metrics = font.table(b"hhea").and_then(|hhea| u16_at(hhea, 34).ok());
        font.horizontal_metrics = metrics.unwrap_or(0);
        let map = font.table(b"cmap").map(CharMap::from_cmap);
        if let Some(Ok(map)) = map {
            font.map = map;
        }
        Ok(font)
    }

    /// The character map of a platform and encoding, when there is one.
    pub fn numbered_map(&self, platform: u16, encoding: u16) -> Option<NumberedMap<'_>> {
        let cmap = self.table(b"cmap")?;
        let count = usize::from(u16_at(cmap, 2).ok()?);
        (0..count).find_map(|index| {
            let record = 4 + 8 * index;
            let is_it = u16_at(cmap, record).ok()? == platform
                && u16_at(cmap, record + 2).ok()? == encoding;
            let offset = u32_at(cmap, record + 4).ok()? as usize;
            is_it.then_some(NumberedMap {
                table: cmap.get(offset..)?,
            })
        })
    }

    /// The first character map there is, whatever it is numbered.
    pub fn any_map(&self) -> Option<NumberedMap<'_>> {
        let cmap = self.table(b"cmap")?;
        let offset = u32_at(cmap, 8).ok()? as usize;
        Some(NumberedMap {
            table: cmap.get(offset..)?,
        })
    }

    /// The glyph names of a `post` table of version 2, by glyph.
    pub fn post_names(&self) -> Vec<String> {
        let Some(post) = self.table(b"post") else {
            return Vec::new();
        };
        if u32_at(post, 0).unwrap_or(0) != 0x0002_0000 {
            return Vec::new();
        }
        let count = usize::from(u16_at(post, 32).unwrap_or(0));
        let mut texts = Vec::new();
        let mut at = 34 + 2 * count;
        while let Some(length) = post.get(at).map(|length| usize::from(*length)) {
            let Some(bytes) = post.get(at + 1..at + 1 + length) else {
                break;
            };
            texts.push(bytes);
            at += 1 + length;
        }
        (0..count)
            .map(|glyph| {
                let index = usize::from(u16_at(post, 34 + 2 * glyph).unwrap_or(0));
                match index.checked_sub(MAC_GLYPHS) {
                    Some(own) => texts
                        .get(own)
                        .map(|text| String::from_utf8_lossy(text).into_owned())
                        .unwrap_or_default(),
                    None => mac_name(index).to_string(),
                }
            })
            .collect()
    }
}

/// How many names the Macintosh's standard order holds.
const MAC_GLYPHS: usize = 258;

/// The names of the standard order past the characters of ASCII, which it
/// starts with (space at 3 to tilde at 97).
const MAC_REST: &str = "Adieresis Aring Ccedilla Eacute Ntilde Odieresis Udieresis aacute agrave acircumflex adieresis atilde aring ccedilla eacute egrave ecircumflex edieresis iacute igrave icircumflex idieresis ntilde oacute ograve ocircumflex odieresis otilde uacute ugrave ucircumflex udieresis dagger degree cent sterling section bullet paragraph germandbls registered copyright trademark acute dieresis notequal AE Oslash infinity plusminus lessequal greaterequal yen mu partialdiff summation product pi integral ordfeminine ordmasculine Omega ae oslash questiondown exclamdown logicalnot radical florin approxequal Delta guillemotleft guillemotright ellipsis nonbreakingspace Agrave Atilde Otilde OE oe endash emdash quotedblleft quotedblright quoteleft quoteright divide lozenge ydieresis Ydieresis fraction currency guilsinglleft guilsinglright fi fl daggerdbl periodcentered quotesinglbase quotedblbase perthousand Acircumflex Ecircumflex Aacute Edieresis Egrave Iacute Icircumflex Idieresis Igrave Oacute Ocircumflex apple Ograve Uacute Ucircumflex Ugrave dotlessi circumflex tilde macron breve dotaccent ring cedilla hungarumlaut ogonek caron Lslash lslash Scaron scaron Zcaron zcaron brokenbar Eth eth Yacute yacute Thorn thorn minus multiply onesuperior twosuperior threesuperior onehalf onequarter threequarters franc Gbreve gbreve Idotaccent Scedilla scedilla Cacute cacute Ccaron ccaron dcroat";

const MAC_ASCII: &str = "space exclam quotedbl numbersign dollar percent ampersand quotesingle parenleft parenright asterisk plus comma hyphen period slash zero one two three four five six seven eight nine colon semicolon less equal greater question at A B C D E F G H I J K L M N O P Q R S T U V W X Y Z bracketleft backslash bracketright asciicircum underscore grave a b c d e f g h i j k l m n o p q r s t u v w x y z braceleft bar braceright asciitilde";

pub fn mac_name(index: usize) -> &'static str {
    let name = match index {
        0..=2 => None,
        3..=97 => MAC_ASCII.split(' ').nth(index - 3),
        _ => MAC_REST.split(' ').nth(index - 98),
    };
    name.unwrap_or(".notdef")
}

/// Where the standard order has a name.
pub fn mac_index(name: &str) -> Option<u16> {
    let known = MAC_ASCII.split(' ').chain(MAC_REST.split(' '));
    let at = known.into_iter().position(|known| known == name)?;
    u16::try_from(at + 3).ok()
}

/// One character map, from codes to glyphs.
pub struct NumberedMap<'a> {
    table: &'a [u8],
}

impl NumberedMap<'_> {
    /// The glyph of a code; `None` for the missing glyph (0).
    pub fn glyph(&self, code: u32) -> Option<u16> {
        let table = self.table;
        let format = u16_at(table, 0).ok()?;
        let glyph = match format {
            0 => u16::from(*table.get(6 + usize::try_from(code).ok().filter(|code| *code < 256)?)?),
            6 => {
                let first = u32::from(u16_at(table, 6).ok()?);
                let count = u32::from(u16_at(table, 8).ok()?);
                let index = code.checked_sub(first).filter(|index| *index < count)?;
                u16_at(table, 10 + 2 * index as usize).ok()?
            }
            4 | 12 => {
                let length = if format == 12 {
                    u32_at(table, 4).ok()? as usize
                } else {
                    // Some subsets write a length that is short: a map runs
                    // to the end of the table at most.
                    table.len()
                };
                let map = CharMap {
                    format,
                    table: Vec::new(),
                };
                return map.glyph_in(&table[..length.min(table.len())], code);
            }
            _ => return None,
        };
        (glyph != 0).then_some(glyph)
    }
}
