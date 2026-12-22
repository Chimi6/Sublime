//! Attribute values: numbers, lengths, path data, transform lists, and
//! colours, each parsed as the SVG specification and CSS write them.

use crate::draw::geom::{Path, Point, Transform, arc_to};
use crate::draw::paint::Color;

/// A cursor over an attribute's text that reads SVG's compact number
/// syntax: `10-5.5.5` is three numbers, separators optional.
pub struct Scanner<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Scanner<'a> {
    pub fn new(text: &'a str) -> Scanner<'a> {
        Scanner {
            bytes: text.as_bytes(),
            position: 0,
        }
    }

    pub fn skip_space(&mut self) {
        while self
            .bytes
            .get(self.position)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            self.position += 1;
        }
    }

    /// Skips spaces and at most one comma.
    pub fn skip_separator(&mut self) {
        self.skip_space();
        if self.bytes.get(self.position) == Some(&b',') {
            self.position += 1;
            self.skip_space();
        }
    }

    pub fn at_end(&mut self) -> bool {
        self.skip_space();
        self.position >= self.bytes.len()
    }

    pub fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    pub fn bump(&mut self) {
        self.position += 1;
    }

    pub fn rest(&self) -> &'a str {
        // The scanner only stops on ASCII bytes, so this is a boundary.
        std::str::from_utf8(&self.bytes[self.position.min(self.bytes.len())..]).unwrap_or("")
    }

    /// A number at the cursor (after spaces), or `None` without moving.
    pub fn number(&mut self) -> Option<f64> {
        self.skip_space();
        let start = self.position;
        let mut at = start;
        let bytes = self.bytes;
        if matches!(bytes.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        let mut digits = 0;
        while bytes.get(at).is_some_and(u8::is_ascii_digit) {
            at += 1;
            digits += 1;
        }
        if bytes.get(at) == Some(&b'.') {
            at += 1;
            while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                at += 1;
                digits += 1;
            }
        }
        if digits == 0 {
            return None;
        }
        // An exponent, but not the start of a unit such as `em` or `ex`.
        if matches!(bytes.get(at), Some(b'e' | b'E')) {
            let mut exponent = at + 1;
            if matches!(bytes.get(exponent), Some(b'+' | b'-')) {
                exponent += 1;
            }
            if bytes.get(exponent).is_some_and(u8::is_ascii_digit) {
                while bytes.get(exponent).is_some_and(u8::is_ascii_digit) {
                    exponent += 1;
                }
                at = exponent;
            }
        }
        let text = std::str::from_utf8(&bytes[start..at]).ok()?;
        let value = text.parse::<f64>().ok()?;
        self.position = at;
        Some(value)
    }

    /// The unit after a transform's number, as what it multiplies by to
    /// be pixels or degrees; `None` for one that is neither.
    fn transform_unit(&mut self) -> Option<f64> {
        let start = self.position;
        while self
            .peek()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'%')
        {
            self.position += 1;
        }
        match &self.bytes[start..self.position] {
            b"" | b"px" | b"deg" => Some(1.0),
            b"rad" => Some(180.0 / std::f64::consts::PI),
            b"grad" => Some(0.9),
            b"turn" => Some(360.0),
            _ => None,
        }
    }

    /// An arc flag: one `0` or `1`, which needs no separator after it.
    fn flag(&mut self) -> Option<bool> {
        self.skip_space();
        let value = match self.peek()? {
            b'0' => false,
            b'1' => true,
            _ => return None,
        };
        self.position += 1;
        Some(value)
    }
}

/// Every number in a list such as `points`, `viewBox`, or a dash array.
pub fn numbers(text: &str) -> Vec<f64> {
    let mut scanner = Scanner::new(text);
    let mut values = Vec::new();
    while let Some(value) = scanner.number() {
        values.push(value);
        scanner.skip_separator();
    }
    values
}

/// Path data. An error stops the path where it is, as the specification
/// says: everything up to the bad command is drawn.
pub fn path_data(text: &str) -> Path {
    let mut path = Path::default();
    let mut scanner = Scanner::new(text);
    let mut current = Point::default();
    let mut start = Point::default();
    // The last control point, for the smooth curve commands.
    let mut last_cubic: Option<Point> = None;
    let mut last_quad: Option<Point> = None;
    let mut command: Option<u8> = None;
    let mut started = false;
    loop {
        scanner.skip_space();
        let Some(byte) = scanner.peek() else {
            break;
        };
        if byte.is_ascii_alphabetic() {
            scanner.bump();
            command = Some(byte);
        } else if command.is_none() {
            break;
        }
        let Some(letter) = command else {
            break;
        };
        let relative = letter.is_ascii_lowercase();
        let base = if relative { current } else { Point::default() };
        let mut cubic_control = None;
        let mut quad_control = None;
        let ok = match letter.to_ascii_uppercase() {
            b'M' => match pair(&mut scanner) {
                Some(point) => {
                    let point = point.plus(base);
                    path.move_to(point);
                    current = point;
                    start = point;
                    started = true;
                    // Pairs after the first are lines.
                    command = Some(if relative { b'l' } else { b'L' });
                    true
                }
                None => false,
            },
            _ if !started => false,
            b'L' => match pair(&mut scanner) {
                Some(point) => {
                    current = point.plus(base);
                    path.line_to(current);
                    true
                }
                None => false,
            },
            b'H' => match scanner.number() {
                Some(x) => {
                    current = Point::new(x + base.x, current.y);
                    path.line_to(current);
                    true
                }
                None => false,
            },
            b'V' => match scanner.number() {
                Some(y) => {
                    current = Point::new(current.x, y + base.y);
                    path.line_to(current);
                    true
                }
                None => false,
            },
            b'C' => match (pair(&mut scanner), pair(&mut scanner), pair(&mut scanner)) {
                (Some(first), Some(second), Some(end)) => {
                    let (first, second, end) =
                        (first.plus(base), second.plus(base), end.plus(base));
                    path.cubic_to(first, second, end);
                    cubic_control = Some(second);
                    current = end;
                    true
                }
                _ => false,
            },
            b'S' => match (pair(&mut scanner), pair(&mut scanner)) {
                (Some(second), Some(end)) => {
                    let first = match last_cubic {
                        Some(control) => current.scale(2.0).minus(control),
                        None => current,
                    };
                    let (second, end) = (second.plus(base), end.plus(base));
                    path.cubic_to(first, second, end);
                    cubic_control = Some(second);
                    current = end;
                    true
                }
                _ => false,
            },
            b'Q' => match (pair(&mut scanner), pair(&mut scanner)) {
                (Some(control), Some(end)) => {
                    let (control, end) = (control.plus(base), end.plus(base));
                    path.segments
                        .push(crate::draw::geom::Segment::Quad(control, end));
                    quad_control = Some(control);
                    current = end;
                    true
                }
                _ => false,
            },
            b'T' => match pair(&mut scanner) {
                Some(end) => {
                    let control = match last_quad {
                        Some(control) => current.scale(2.0).minus(control),
                        None => current,
                    };
                    let end = end.plus(base);
                    path.segments
                        .push(crate::draw::geom::Segment::Quad(control, end));
                    quad_control = Some(control);
                    current = end;
                    true
                }
                None => false,
            },
            b'A' => {
                let radius_x = scanner.number();
                scanner.skip_separator();
                let radius_y = scanner.number();
                scanner.skip_separator();
                let rotation = scanner.number();
                scanner.skip_separator();
                let large = scanner.flag();
                scanner.skip_separator();
                let sweep = scanner.flag();
                scanner.skip_separator();
                let end = pair(&mut scanner);
                match (radius_x, radius_y, rotation, large, sweep, end) {
                    (Some(rx), Some(ry), Some(rotation), Some(large), Some(sweep), Some(end)) => {
                        let end = end.plus(base);
                        arc_to(&mut path, current, rx, ry, rotation, large, sweep, end);
                        current = end;
                        true
                    }
                    _ => false,
                }
            }
            b'Z' => {
                path.close();
                current = start;
                // A command letter must follow a close.
                command = None;
                true
            }
            _ => false,
        };
        if !ok {
            break;
        }
        last_cubic = cubic_control;
        last_quad = quad_control;
        scanner.skip_separator();
    }
    path
}

fn pair(scanner: &mut Scanner<'_>) -> Option<Point> {
    let x = scanner.number()?;
    scanner.skip_separator();
    let y = scanner.number()?;
    scanner.skip_separator();
    Some(Point::new(x, y))
}

/// A transform list (`translate(10) rotate(45 5 5)`); `None` when it does
/// not parse, which the specification treats as no transform. CSS's form
/// (`translate(10px, 20px) rotate(0.5turn)`) reads the same.
pub fn transform_list(text: &str) -> Option<Transform> {
    let mut result = Transform::IDENTITY;
    let mut rest = text.trim();
    if rest == "none" {
        return Some(result);
    }
    while !rest.is_empty() {
        let open = rest.find('(')?;
        let name = rest[..open].trim();
        let close = rest[open..].find(')')? + open;
        let mut arguments = [0.0; 6];
        let mut count = 0;
        let mut scanner = Scanner::new(&rest[open + 1..close]);
        while !scanner.at_end() {
            *arguments.get_mut(count)? = scanner.number()? * scanner.transform_unit()?;
            count += 1;
            scanner.skip_separator();
        }
        let item = match (name, &arguments[..count]) {
            ("matrix", [a, b, c, d, e, f]) => Transform::new(*a, *b, *c, *d, *e, *f),
            ("translate" | "translateX", [x]) => Transform::translate(*x, 0.0),
            ("translateY", [y]) => Transform::translate(0.0, *y),
            ("translate", [x, y]) => Transform::translate(*x, *y),
            ("scale", [factor]) => Transform::scale(*factor, *factor),
            ("scale", [x, y]) => Transform::scale(*x, *y),
            ("scaleX", [x]) => Transform::scale(*x, 1.0),
            ("scaleY", [y]) => Transform::scale(1.0, *y),
            ("rotate", [angle]) => Transform::rotate(*angle),
            ("rotate", [angle, x, y]) => Transform::translate(*x, *y)
                .then(&Transform::rotate(*angle))
                .then(&Transform::translate(-x, -y)),
            ("skewX", [angle]) => Transform::skew_x(*angle),
            ("skewY", [angle]) => Transform::skew_y(*angle),
            _ => return None,
        };
        result = result.then(&item);
        rest = rest[close + 1..].trim_start_matches(|ch: char| ch == ',' || ch.is_whitespace());
    }
    result.is_finite().then_some(result)
}

/// A length's unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unit {
    None,
    Px,
    Pt,
    Pc,
    Mm,
    Cm,
    In,
    Em,
    Ex,
    Rem,
    Percent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Length {
    pub value: f64,
    pub unit: Unit,
}

impl Length {
    pub const fn new(value: f64, unit: Unit) -> Length {
        Length { value, unit }
    }

    pub const ZERO: Length = Length::new(0.0, Unit::None);
}

pub fn length(text: &str) -> Option<Length> {
    let mut scanner = Scanner::new(text);
    let value = scanner.number()?;
    // The unit follows the number directly: `12 px` is not a length.
    let unit = match scanner.rest().trim_end() {
        "" => Unit::None,
        "px" => Unit::Px,
        "pt" => Unit::Pt,
        "pc" => Unit::Pc,
        "mm" => Unit::Mm,
        "cm" => Unit::Cm,
        "in" => Unit::In,
        "em" => Unit::Em,
        "ex" => Unit::Ex,
        "rem" => Unit::Rem,
        "%" => Unit::Percent,
        _ => return None,
    };
    Some(Length { value, unit })
}

/// A list of lengths (a dash array).
pub fn lengths(text: &str) -> Option<Vec<Length>> {
    text.split(|ch: char| ch == ',' || ch.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .map(length)
        .collect()
}

/// A CSS colour: hex, `rgb()`/`rgba()`, `hsl()`/`hsla()`, a keyword, or
/// `transparent`. `currentColor` is the caller's.
pub fn color(text: &str) -> Option<Color> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        return hex_color(hex);
    }
    let lower = text.to_ascii_lowercase();
    if let Some(open) = lower.find('(') {
        let name = lower[..open].trim();
        let inner = lower[open + 1..].trim_end().strip_suffix(')')?;
        let parts: Vec<&str> = inner
            .split(|ch: char| ch == ',' || ch == '/' || ch.is_ascii_whitespace())
            .filter(|part| !part.is_empty())
            .collect();
        return match name {
            "rgb" | "rgba" => rgb_function(&parts),
            "hsl" | "hsla" => hsl_function(&parts),
            _ => None,
        };
    }
    if lower == "transparent" {
        return Some(Color::TRANSPARENT);
    }
    NAMED
        .binary_search_by(|(name, _)| name.cmp(&lower.as_str()))
        .ok()
        .map(|index| {
            let [red, green, blue] = NAMED[index].1;
            Color::rgb(red, green, blue)
        })
}

fn hex_color(hex: &str) -> Option<Color> {
    let digits: Option<Vec<u8>> = hex
        .chars()
        .map(|ch| ch.to_digit(16).map(|digit| digit as u8))
        .collect();
    let digits = digits?;
    let (red, green, blue, alpha) = match digits.len() {
        3 => (digits[0] * 17, digits[1] * 17, digits[2] * 17, 255),
        4 => (
            digits[0] * 17,
            digits[1] * 17,
            digits[2] * 17,
            digits[3] * 17,
        ),
        6 => (
            digits[0] * 16 + digits[1],
            digits[2] * 16 + digits[3],
            digits[4] * 16 + digits[5],
            255,
        ),
        8 => (
            digits[0] * 16 + digits[1],
            digits[2] * 16 + digits[3],
            digits[4] * 16 + digits[5],
            digits[6] * 16 + digits[7],
        ),
        _ => return None,
    };
    let mut color = Color::rgb(red, green, blue);
    color.alpha = f32::from(alpha) / 255.0;
    Some(color)
}

/// An alpha component: a number or a percentage.
fn alpha_part(part: &str) -> Option<f32> {
    let value = match part.strip_suffix('%') {
        Some(percent) => percent.parse::<f32>().ok()? / 100.0,
        None => part.parse::<f32>().ok()?,
    };
    Some(value.clamp(0.0, 1.0))
}

fn rgb_function(parts: &[&str]) -> Option<Color> {
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    // The three channels are all numbers or all percentages.
    let percents = parts[..3].iter().filter(|part| part.ends_with('%')).count();
    if percents != 0 && percents != 3 {
        return None;
    }
    let channel = |part: &str| -> Option<f32> {
        let value = match part.strip_suffix('%') {
            Some(percent) => percent.parse::<f32>().ok()? / 100.0,
            None => part.parse::<f32>().ok()? / 255.0,
        };
        Some(value.clamp(0.0, 1.0))
    };
    Some(Color {
        red: channel(parts[0])?,
        green: channel(parts[1])?,
        blue: channel(parts[2])?,
        alpha: match parts.get(3) {
            Some(part) => alpha_part(part)?,
            None => 1.0,
        },
    })
}

fn hsl_function(parts: &[&str]) -> Option<Color> {
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let hue = parts[0].trim_end_matches("deg").parse::<f32>().ok()?;
    let saturation = parts[1].strip_suffix('%')?.parse::<f32>().ok()? / 100.0;
    let lightness = parts[2].strip_suffix('%')?.parse::<f32>().ok()? / 100.0;
    let (saturation, lightness) = (saturation.clamp(0.0, 1.0), lightness.clamp(0.0, 1.0));
    let hue = hue.rem_euclid(360.0) / 360.0;
    let high = if lightness <= 0.5 {
        lightness * (1.0 + saturation)
    } else {
        lightness + saturation - lightness * saturation
    };
    let low = 2.0 * lightness - high;
    let channel = |offset: f32| -> f32 {
        let mut t = hue + offset;
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            low + (high - low) * 6.0 * t
        } else if t < 0.5 {
            high
        } else if t < 2.0 / 3.0 {
            low + (high - low) * (2.0 / 3.0 - t) * 6.0
        } else {
            low
        }
    };
    Some(Color {
        red: channel(1.0 / 3.0),
        green: channel(0.0),
        blue: channel(-1.0 / 3.0),
        alpha: match parts.get(3) {
            Some(part) => alpha_part(part)?,
            None => 1.0,
        },
    })
}

/// The CSS colour keywords, sorted for binary search.
const NAMED: [(&str, [u8; 3]); 148] = [
    ("aliceblue", [240, 248, 255]),
    ("antiquewhite", [250, 235, 215]),
    ("aqua", [0, 255, 255]),
    ("aquamarine", [127, 255, 212]),
    ("azure", [240, 255, 255]),
    ("beige", [245, 245, 220]),
    ("bisque", [255, 228, 196]),
    ("black", [0, 0, 0]),
    ("blanchedalmond", [255, 235, 205]),
    ("blue", [0, 0, 255]),
    ("blueviolet", [138, 43, 226]),
    ("brown", [165, 42, 42]),
    ("burlywood", [222, 184, 135]),
    ("cadetblue", [95, 158, 160]),
    ("chartreuse", [127, 255, 0]),
    ("chocolate", [210, 105, 30]),
    ("coral", [255, 127, 80]),
    ("cornflowerblue", [100, 149, 237]),
    ("cornsilk", [255, 248, 220]),
    ("crimson", [220, 20, 60]),
    ("cyan", [0, 255, 255]),
    ("darkblue", [0, 0, 139]),
    ("darkcyan", [0, 139, 139]),
    ("darkgoldenrod", [184, 134, 11]),
    ("darkgray", [169, 169, 169]),
    ("darkgreen", [0, 100, 0]),
    ("darkgrey", [169, 169, 169]),
    ("darkkhaki", [189, 183, 107]),
    ("darkmagenta", [139, 0, 139]),
    ("darkolivegreen", [85, 107, 47]),
    ("darkorange", [255, 140, 0]),
    ("darkorchid", [153, 50, 204]),
    ("darkred", [139, 0, 0]),
    ("darksalmon", [233, 150, 122]),
    ("darkseagreen", [143, 188, 143]),
    ("darkslateblue", [72, 61, 139]),
    ("darkslategray", [47, 79, 79]),
    ("darkslategrey", [47, 79, 79]),
    ("darkturquoise", [0, 206, 209]),
    ("darkviolet", [148, 0, 211]),
    ("deeppink", [255, 20, 147]),
    ("deepskyblue", [0, 191, 255]),
    ("dimgray", [105, 105, 105]),
    ("dimgrey", [105, 105, 105]),
    ("dodgerblue", [30, 144, 255]),
    ("firebrick", [178, 34, 34]),
    ("floralwhite", [255, 250, 240]),
    ("forestgreen", [34, 139, 34]),
    ("fuchsia", [255, 0, 255]),
    ("gainsboro", [220, 220, 220]),
    ("ghostwhite", [248, 248, 255]),
    ("gold", [255, 215, 0]),
    ("goldenrod", [218, 165, 32]),
    ("gray", [128, 128, 128]),
    ("green", [0, 128, 0]),
    ("greenyellow", [173, 255, 47]),
    ("grey", [128, 128, 128]),
    ("honeydew", [240, 255, 240]),
    ("hotpink", [255, 105, 180]),
    ("indianred", [205, 92, 92]),
    ("indigo", [75, 0, 130]),
    ("ivory", [255, 255, 240]),
    ("khaki", [240, 230, 140]),
    ("lavender", [230, 230, 250]),
    ("lavenderblush", [255, 240, 245]),
    ("lawngreen", [124, 252, 0]),
    ("lemonchiffon", [255, 250, 205]),
    ("lightblue", [173, 216, 230]),
    ("lightcoral", [240, 128, 128]),
    ("lightcyan", [224, 255, 255]),
    ("lightgoldenrodyellow", [250, 250, 210]),
    ("lightgray", [211, 211, 211]),
    ("lightgreen", [144, 238, 144]),
    ("lightgrey", [211, 211, 211]),
    ("lightpink", [255, 182, 193]),
    ("lightsalmon", [255, 160, 122]),
    ("lightseagreen", [32, 178, 170]),
    ("lightskyblue", [135, 206, 250]),
    ("lightslategray", [119, 136, 153]),
    ("lightslategrey", [119, 136, 153]),
    ("lightsteelblue", [176, 196, 222]),
    ("lightyellow", [255, 255, 224]),
    ("lime", [0, 255, 0]),
    ("limegreen", [50, 205, 50]),
    ("linen", [250, 240, 230]),
    ("magenta", [255, 0, 255]),
    ("maroon", [128, 0, 0]),
    ("mediumaquamarine", [102, 205, 170]),
    ("mediumblue", [0, 0, 205]),
    ("mediumorchid", [186, 85, 211]),
    ("mediumpurple", [147, 112, 219]),
    ("mediumseagreen", [60, 179, 113]),
    ("mediumslateblue", [123, 104, 238]),
    ("mediumspringgreen", [0, 250, 154]),
    ("mediumturquoise", [72, 209, 204]),
    ("mediumvioletred", [199, 21, 133]),
    ("midnightblue", [25, 25, 112]),
    ("mintcream", [245, 255, 250]),
    ("mistyrose", [255, 228, 225]),
    ("moccasin", [255, 228, 181]),
    ("navajowhite", [255, 222, 173]),
    ("navy", [0, 0, 128]),
    ("oldlace", [253, 245, 230]),
    ("olive", [128, 128, 0]),
    ("olivedrab", [107, 142, 35]),
    ("orange", [255, 165, 0]),
    ("orangered", [255, 69, 0]),
    ("orchid", [218, 112, 214]),
    ("palegoldenrod", [238, 232, 170]),
    ("palegreen", [152, 251, 152]),
    ("paleturquoise", [175, 238, 238]),
    ("palevioletred", [219, 112, 147]),
    ("papayawhip", [255, 239, 213]),
    ("peachpuff", [255, 218, 185]),
    ("peru", [205, 133, 63]),
    ("pink", [255, 192, 203]),
    ("plum", [221, 160, 221]),
    ("powderblue", [176, 224, 230]),
    ("purple", [128, 0, 128]),
    ("rebeccapurple", [102, 51, 153]),
    ("red", [255, 0, 0]),
    ("rosybrown", [188, 143, 143]),
    ("royalblue", [65, 105, 225]),
    ("saddlebrown", [139, 69, 19]),
    ("salmon", [250, 128, 114]),
    ("sandybrown", [244, 164, 96]),
    ("seagreen", [46, 139, 87]),
    ("seashell", [255, 245, 238]),
    ("sienna", [160, 82, 45]),
    ("silver", [192, 192, 192]),
    ("skyblue", [135, 206, 235]),
    ("slateblue", [106, 90, 205]),
    ("slategray", [112, 128, 144]),
    ("slategrey", [112, 128, 144]),
    ("snow", [255, 250, 250]),
    ("springgreen", [0, 255, 127]),
    ("steelblue", [70, 130, 180]),
    ("tan", [210, 180, 140]),
    ("teal", [0, 128, 128]),
    ("thistle", [216, 191, 216]),
    ("tomato", [255, 99, 71]),
    ("turquoise", [64, 224, 208]),
    ("violet", [238, 130, 238]),
    ("wheat", [245, 222, 179]),
    ("white", [255, 255, 255]),
    ("whitesmoke", [245, 245, 245]),
    ("yellow", [255, 255, 0]),
    ("yellowgreen", [154, 205, 50]),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::geom::Segment;

    #[test]
    fn named_colors_are_sorted() {
        for pair in NAMED.windows(2) {
            assert!(pair[0].0 < pair[1].0, "{} before {}", pair[0].0, pair[1].0);
        }
    }

    #[test]
    fn reads_compact_path_data() {
        let path = path_data("M10-5.5.5.5l1e1 0h-5zM0 0a1 1 0 00 2 0");
        assert_eq!(path.segments[0], Segment::Move(Point::new(10.0, -5.5)));
        // `.5.5` after `-5.5` is the next pair: an implicit line.
        assert_eq!(path.segments[1], Segment::Line(Point::new(0.5, 0.5)));
        assert_eq!(path.segments[2], Segment::Line(Point::new(10.5, 0.5)));
        assert!(path.segments.contains(&Segment::Close));
        // The arc's flags are packed: `00` is large-arc 0, sweep 0.
        assert!(
            matches!(path.segments.last(), Some(Segment::Cubic(_, _, end)) if (end.x - 2.0).abs() < 1e-9)
        );
    }

    #[test]
    fn a_bad_command_keeps_what_came_before() {
        let path = path_data("M0 0 L10 10 L20 x");
        assert_eq!(path.segments.len(), 2);
    }

    #[test]
    fn reads_transform_lists() {
        let transform = transform_list("translate(10,20) scale(2)").expect("parses");
        assert_eq!(
            transform.apply(Point::new(1.0, 1.0)),
            Point::new(12.0, 22.0)
        );
        let rotated = transform_list("rotate(90 10 10)").expect("parses");
        let point = rotated.apply(Point::new(20.0, 10.0));
        assert!((point.x - 10.0).abs() < 1e-9 && (point.y - 20.0).abs() < 1e-9);
        assert!(transform_list("scale(1,2,3)").is_none());
    }

    #[test]
    fn reads_colors() {
        assert_eq!(color("#f00"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(
            color("#00ff0080").map(|c| (c.green, (c.alpha * 255.0).round())),
            Some((1.0, 128.0))
        );
        assert_eq!(color("rgb(255, 0, 0)"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(color("rgb(100%,0%,0%)"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(color("RebeccaPurple"), Some(Color::rgb(102, 51, 153)));
        let green = color("hsl(120, 100%, 25%)").expect("hsl");
        assert!((green.green - 0.5).abs() < 1e-3 && green.red.abs() < 1e-6);
        assert_eq!(color("nonsense"), None);
    }

    #[test]
    fn reads_lengths() {
        assert_eq!(length("12.5mm"), Some(Length::new(12.5, Unit::Mm)));
        assert_eq!(length("50%"), Some(Length::new(50.0, Unit::Percent)));
        assert_eq!(length("1e2"), Some(Length::new(100.0, Unit::None)));
        assert_eq!(length("2em"), Some(Length::new(2.0, Unit::Em)));
        assert_eq!(length("12 px"), None);
    }
}
