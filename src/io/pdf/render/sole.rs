//! Pages that are one picture: a scan, or an image made into a PDF. Such
//! a picture is worth more as it is than drawn at some size.

use super::Sheet;
use super::function::numbers;
use crate::draw::geom::{Rect, Transform};
use crate::io::orient::orientation_of;
use crate::io::pdf::document::{Document, Page};
use crate::io::pdf::lexer::{Lexer, Token};
use crate::io::pdf::object::{Dictionary, Object};

pub struct OnlyPicture {
    pub dictionary: Dictionary,
    pub range: std::ops::Range<usize>,
    /// The size its pixels are stored at.
    pub width: u32,
    pub height: u32,
    /// How the page shows them turned or mirrored, as Exif names it.
    pub orientation: u16,
}

impl OnlyPicture {
    /// The size as the page shows it.
    pub fn shown_size(&self) -> (u32, u32) {
        if self.orientation >= 5 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

/// How a picture set by `matrix` on a page that `to_device` shows is
/// turned, when that is by quarters: `None` for one that slants.
fn orientation(matrix: &Transform, to_device: &Transform) -> Option<u16> {
    let placed = to_device.then(matrix);
    let sign = |value: f64, beside: f64| {
        // A quarter turn's cosine is seldom written as quite nothing.
        if value.abs() <= 1e-6 * beside.abs() {
            0
        } else if value > 0.0 {
            1
        } else {
            -1
        }
    };
    let across = [sign(placed.a, placed.b), sign(placed.b, placed.a)];
    // A picture's rows run down where its square's y runs up.
    let down = [-sign(placed.c, placed.d), -sign(placed.d, placed.c)];
    let is_square = across[0] * across[1] == 0
        && down[0] * down[1] == 0
        && across[0] * down[0] + across[1] * down[1] == 0
        && across != [0, 0]
        && down != [0, 0];
    is_square.then(|| orientation_of(across, down))
}

/// The most content such a page has: scans carry their unseen text.
const MOST: usize = 4 << 20;

pub fn picture(document: &Document<'_>, page: &Page, sheet: &Sheet) -> Option<OnlyPicture> {
    let annotations = page
        .dictionary
        .get(b"Annots")
        .and_then(|object| document.resolve(object).ok());
    let has_annotations = annotations
        .as_ref()
        .and_then(Object::as_array)
        .is_some_and(|items| !items.is_empty());
    if has_annotations {
        return None;
    }
    let content = super::page_content(document, page);
    if content.len() > MOST {
        return None;
    }
    let mut matrix = Transform::IDENTITY;
    let mut saved = Vec::new();
    let mut mode = 0;
    let mut found: Option<(Vec<u8>, Transform)> = None;
    let mut operands: Vec<Object> = Vec::new();
    let mut lexer = Lexer::new(&content);
    while let Some(token) = lexer.next_token() {
        let operator = match token {
            Token::Operand(object) => {
                operands.push(object);
                if operands.len() > 64 {
                    return None;
                }
                continue;
            }
            Token::Operator(operator) => operator,
        };
        match operator {
            b"q" => saved.push((matrix, mode)),
            b"Q" => (matrix, mode) = saved.pop()?,
            b"cm" => {
                let list = numbers(document, Some(&Object::Array(operands.clone())));
                let [a, b, c, d, e, f] = list[..] else {
                    return None;
                };
                matrix = matrix.then(&Transform::new(a, b, c, d, e, f));
            }
            b"Do" => {
                let name = operands.first()?.as_name()?.to_vec();
                if found.replace((name, matrix)).is_some() {
                    return None;
                }
            }
            b"Tr" => mode = operands.first()?.as_integer()?,
            // Text is as good as not there when it is not seen.
            b"Tj" | b"TJ" | b"'" | b"\"" if mode == 3 => {}
            b"BT" | b"ET" | b"Tf" | b"Td" | b"TD" | b"Tm" | b"T*" | b"Tc" | b"Tw" | b"Tz"
            | b"TL" | b"Ts" | b"BMC" | b"BDC" | b"EMC" | b"MP" | b"DP" | b"g" | b"G" | b"rg"
            | b"RG" | b"k" | b"K" | b"w" | b"J" | b"j" | b"M" | b"d" | b"ri" | b"i" => {}
            _ => return None,
        }
        operands.clear();
    }
    let (name, matrix) = found?;
    let objects = page.resources.as_ref()?.get(b"XObject")?;
    let objects = document.resolve(objects).ok()?;
    let entry = objects.as_dictionary()?.get(&name)?;
    let Object::Stream(dictionary, range) = document.resolve(entry).ok()? else {
        return None;
    };
    let is_image = dictionary.get(b"Subtype").and_then(Object::as_name) == Some(b"Image");
    let is_masked = dictionary.get(b"Mask").is_some() || dictionary.get(b"OC").is_some();
    if !is_image || is_masked || matches!(dictionary.get(b"ImageMask"), Some(Object::Bool(true))) {
        return None;
    }
    let side = |key: &[u8]| {
        let side = document.resolve(dictionary.get(key)?).ok()?.as_integer()?;
        u32::try_from(side).ok().filter(|side| *side > 0)
    };
    let (width, height) = (side(b"Width")?, side(b"Height")?);
    let orientation = orientation(&matrix, &sheet.to_device(1.0, 1.0))?;
    // Over the whole page but for a hair.
    let area = Rect::new(0.0, 0.0, 1.0, 1.0).transformed(&matrix);
    let sheet = sheet.area;
    let hair = 0.005 * sheet.width().max(sheet.height());
    let is_over = [
        area.left - sheet.left,
        area.top - sheet.top,
        area.right - sheet.right,
        area.bottom - sheet.bottom,
    ]
    .iter()
    .all(|gap| gap.abs() <= hair);
    is_over.then_some(OnlyPicture {
        dictionary,
        range,
        width,
        height,
        orientation,
    })
}
