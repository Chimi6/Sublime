//! PDF colour spaces, each to sRGB: the device spaces, the CIE ones
//! (CalGray, CalRGB, Lab), ICC profiles (`icc`), Indexed, and Separation
//! and DeviceN through their tint functions.
//!
//! DeviceCMYK mixes the sixteen colours its solid inks make on coated
//! paper (SWOP), as xpdf and Poppler do; there is no one right answer.

use std::rc::Rc;

use super::function::{Function, numbers};
use super::icc::Profile;
use crate::io::pdf::document::Document;
use crate::io::pdf::object::{Dictionary, Object};

pub type Rgb = [f32; 3];

/// The most colorants a space has.
pub const COLORANTS: usize = 32;

/// The deepest spaces are built on others.
const DEPTH: usize = 6;

pub enum Space {
    Gray,
    Rgb,
    Cmyk,
    CalGray {
        gamma: f64,
    },
    CalRgb {
        gamma: [f64; 3],
        /// Columns: the XYZ of each of red, green and blue.
        matrix: [f64; 9],
        white: [f64; 3],
    },
    /// Colours by lightness: the white they are under is the paper's.
    Lab {
        range: [f64; 4],
    },
    Icc(Rc<Profile>),
    Indexed {
        base: Rc<Space>,
        /// The colours, already sRGB.
        colors: Vec<Rgb>,
    },
    Tinted {
        components: usize,
        alternate: Rc<Space>,
        tint: Function,
        /// A colorant named `None`: nothing is painted with it.
        paints_nothing: bool,
    },
    /// A pattern, over the space its uncoloured tiles are painted in.
    Pattern(Option<Rc<Space>>),
}

/// XYZ under D50 to linear sRGB (the Bradford adaptation to D65 within).
pub fn xyz_to_rgb(xyz: [f64; 3]) -> Rgb {
    let [x, y, z] = xyz;
    [
        encode(3.1338561 * x - 1.6168667 * y - 0.4906146 * z),
        encode(-0.9787684 * x + 1.9161415 * y + 0.0334540 * z),
        encode(0.0719453 * x - 0.2289914 * y + 1.4052427 * z),
    ]
}

/// The sRGB curve.
fn encode(linear: f64) -> f32 {
    let linear = linear.clamp(0.0, 1.0);
    let value = if linear <= 0.0031308 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    };
    value as f32
}

pub const D50: [f64; 3] = [0.9642, 1.0, 0.8249];

/// L*a*b* under D50 to XYZ.
pub fn lab_to_xyz(lab: [f64; 3], white: [f64; 3]) -> [f64; 3] {
    let middle = (lab[0] + 16.0) / 116.0;
    let from = |value: f64| {
        if value >= 6.0 / 29.0 {
            value * value * value
        } else {
            108.0 / 841.0 * (value - 4.0 / 29.0)
        }
    };
    [
        white[0] * from(middle + lab[1] / 500.0),
        white[1] * from(middle),
        white[2] * from(middle - lab[2] / 200.0),
    ]
}

/// XYZ under one white as it is under D50 (the Bradford adaptation).
fn adapted(xyz: [f64; 3], white: [f64; 3]) -> [f64; 3] {
    const CONES: [[f64; 3]; 3] = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    const BACK: [[f64; 3]; 3] = [
        [0.9869929, -0.1470543, 0.1599627],
        [0.4323053, 0.5183603, 0.0492912],
        [-0.0085287, 0.0400428, 0.9684867],
    ];
    let turned = |matrix: &[[f64; 3]; 3], value: [f64; 3]| -> [f64; 3] {
        matrix.map(|row| row[0] * value[0] + row[1] * value[1] + row[2] * value[2])
    };
    let (from, to) = (turned(&CONES, white), turned(&CONES, D50));
    let mut cones = turned(&CONES, xyz);
    for at in 0..3 {
        if from[at] > 0.0 {
            cones[at] *= to[at] / from[at];
        }
    }
    turned(&BACK, cones)
}

/// What each corner of the CMYK cube is in sRGB, cyan the lowest bit.
const INKS: [Rgb; 16] = [
    [1.0, 1.0, 1.0],
    [0.0, 0.6784, 0.9373],
    [0.9255, 0.0, 0.5490],
    [0.1804, 0.1922, 0.5725],
    [1.0, 0.9490, 0.0],
    [0.0, 0.6510, 0.3137],
    [0.9294, 0.1098, 0.1412],
    [0.2118, 0.2119, 0.2235],
    [0.1373, 0.1216, 0.1255],
    [0.0, 0.0588, 0.1412],
    [0.1412, 0.0, 0.0],
    [0.0, 0.0, 0.0078],
    [0.1098, 0.1020, 0.0],
    [0.0, 0.0745, 0.0],
    [0.1333, 0.0, 0.0],
    [0.0, 0.0, 0.0],
];

pub fn cmyk(inks: [f32; 4]) -> Rgb {
    let inks = inks.map(|ink| ink.clamp(0.0, 1.0));
    let mut out = [0.0f32; 3];
    for (corner, color) in INKS.iter().enumerate() {
        let mut weight = 1.0;
        for (at, ink) in inks.iter().enumerate() {
            weight *= if corner >> at & 1 == 1 {
                *ink
            } else {
                1.0 - ink
            };
        }
        if weight > 0.0 {
            for (total, channel) in out.iter_mut().zip(color) {
                *total += weight * channel;
            }
        }
    }
    out.map(|channel| channel.min(1.0))
}

/// Colour spaces read so far, by the object that holds each.
#[derive(Default)]
pub struct Spaces {
    known: std::collections::HashMap<u32, Option<Rc<Space>>>,
}

impl Spaces {
    /// The space `object` names or holds; `None` when it is none we know.
    pub fn read(
        &mut self,
        document: &Document<'_>,
        resources: Option<&Dictionary>,
        object: &Object,
    ) -> Option<Rc<Space>> {
        self.at_depth(document, resources, object, 0)
    }

    fn at_depth(
        &mut self,
        document: &Document<'_>,
        resources: Option<&Dictionary>,
        object: &Object,
        depth: usize,
    ) -> Option<Rc<Space>> {
        if depth > DEPTH {
            return None;
        }
        if let Object::Reference(number, _) = object {
            if let Some(known) = self.known.get(number) {
                return known.clone();
            }
            let resolved = document.resolve(object).ok()?;
            let space = self.at_depth(document, resources, &resolved, depth + 1);
            self.known.insert(*number, space.clone());
            return space;
        }
        match object {
            Object::Name(name) => {
                let device = match name.as_slice() {
                    b"DeviceGray" | b"G" | b"CalGray" => Space::Gray,
                    b"DeviceRGB" | b"RGB" | b"CalRGB" => Space::Rgb,
                    b"DeviceCMYK" | b"CMYK" | b"CalCMYK" => Space::Cmyk,
                    b"Pattern" => Space::Pattern(None),
                    other => {
                        let spaces = resources?.get(b"ColorSpace")?;
                        let spaces = document.resolve(spaces).ok()?;
                        let named = spaces.as_dictionary()?.get(other)?.clone();
                        // One that names itself would go round for ever.
                        if named.as_name() == Some(other) {
                            return None;
                        }
                        return self.at_depth(document, resources, &named, depth + 1);
                    }
                };
                Some(Rc::new(device))
            }
            Object::Array(items) => self.family(document, resources, items, depth).map(Rc::new),
            _ => None,
        }
    }

    fn family(
        &mut self,
        document: &Document<'_>,
        resources: Option<&Dictionary>,
        items: &[Object],
        depth: usize,
    ) -> Option<Space> {
        let name = document.resolve(items.first()?).ok()?;
        let details = items.get(1);
        let dictionary = || {
            let details = document.resolve(details?).ok()?;
            details.as_dictionary().cloned()
        };
        let three = |dictionary: &Dictionary, key: &[u8], default: [f64; 3]| {
            let values = numbers(document, dictionary.get(key));
            <[f64; 3]>::try_from(values).unwrap_or(default)
        };
        let mut inner = |object: &Object| self.at_depth(document, resources, object, depth + 1);
        Some(match name.as_name()? {
            b"DeviceGray" | b"G" => Space::Gray,
            b"DeviceRGB" | b"RGB" => Space::Rgb,
            b"DeviceCMYK" | b"CMYK" | b"CalCMYK" => Space::Cmyk,
            b"CalGray" => Space::CalGray {
                gamma: dictionary()?
                    .get(b"Gamma")
                    .and_then(Object::as_number)
                    .unwrap_or(1.0),
            },
            b"CalRGB" => {
                let dictionary = dictionary()?;
                let matrix = numbers(document, dictionary.get(b"Matrix"));
                Space::CalRgb {
                    gamma: three(&dictionary, b"Gamma", [1.0; 3]),
                    matrix: <[f64; 9]>::try_from(matrix)
                        .unwrap_or([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]),
                    white: three(&dictionary, b"WhitePoint", D50),
                }
            }
            b"Lab" => {
                let dictionary = dictionary()?;
                let range = numbers(document, dictionary.get(b"Range"));
                Space::Lab {
                    range: <[f64; 4]>::try_from(range).unwrap_or([-100.0, 100.0, -100.0, 100.0]),
                }
            }
            b"ICCBased" => {
                let (stream, data) = match document.stream_data(details?) {
                    Ok((stream, data)) => (stream, data),
                    Err(_) => (dictionary()?, Vec::new()),
                };
                let components = stream.get(b"N").and_then(Object::as_integer).unwrap_or(3);
                if let Some(profile) = Profile::read(&data, components as usize) {
                    return Some(Space::Icc(Rc::new(profile)));
                }
                // A profile that cannot be read: the space it stands for.
                match components {
                    1 => Space::Gray,
                    4 => Space::Cmyk,
                    _ => Space::Rgb,
                }
            }
            b"Indexed" | b"I" => {
                let base = inner(items.get(1)?)?;
                if matches!(*base, Space::Indexed { .. } | Space::Pattern(_)) {
                    return None;
                }
                let last = document.resolve(items.get(2)?).ok()?.as_integer()?;
                let count = last.clamp(0, 255) as usize + 1;
                let table = match document.resolve(items.get(3)?).ok()? {
                    Object::String(bytes) => bytes,
                    Object::Stream(..) => document.stream_data(items.get(3)?).ok()?.1,
                    _ => return None,
                };
                let each = base.components();
                let ranges = base.decode(8);
                let colors = (0..count)
                    .map(|index| {
                        let mut parts = [0.0; COLORANTS];
                        for (at, part) in parts.iter_mut().enumerate().take(each) {
                            let byte = table.get(index * each + at).copied().unwrap_or(0);
                            let [low, high] = ranges[at];
                            *part = low + f64::from(byte) / 255.0 * (high - low);
                        }
                        base.rgb(&parts[..each])
                    })
                    .collect();
                Space::Indexed { base, colors }
            }
            b"Separation" | b"DeviceN" => {
                let named = document.resolve(items.get(1)?).ok()?;
                let (components, paints_nothing) = match &named {
                    Object::Array(names) => (
                        names.len(),
                        names.iter().all(|name| name.as_name() == Some(b"None")),
                    ),
                    name => (1, name.as_name() == Some(b"None")),
                };
                if components == 0 || components > COLORANTS {
                    return None;
                }
                let alternate = inner(items.get(2)?)?;
                if matches!(*alternate, Space::Indexed { .. } | Space::Pattern(_)) {
                    return None;
                }
                Space::Tinted {
                    components,
                    alternate,
                    tint: Function::read(document, items.get(3)?)?,
                    paints_nothing,
                }
            }
            b"Pattern" => Space::Pattern(items.get(1).and_then(inner)),
            _ => return None,
        })
    }
}

impl Space {
    pub fn components(&self) -> usize {
        match self {
            Space::Gray | Space::CalGray { .. } | Space::Indexed { .. } => 1,
            Space::Rgb | Space::CalRgb { .. } | Space::Lab { .. } => 3,
            Space::Cmyk => 4,
            Space::Icc(profile) => profile.components,
            Space::Tinted { components, .. } => *components,
            Space::Pattern(under) => under.as_ref().map_or(0, |space| space.components()),
        }
    }

    /// The colour a space starts with.
    pub fn initial(&self) -> Vec<f64> {
        match self {
            Space::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            Space::Icc(profile) if profile.components == 4 => vec![0.0, 0.0, 0.0, 1.0],
            Space::Tinted { components, .. } => vec![1.0; *components],
            Space::Lab { range, .. } => {
                vec![
                    0.0,
                    0.0f64.min(range[1]).max(range[0]),
                    0.0f64.min(range[3]).max(range[2]),
                ]
            }
            other => vec![0.0; other.components()],
        }
    }

    /// What an image's samples of `bits` run between when it has no
    /// `/Decode` of its own.
    pub fn decode(&self, bits: u32) -> Vec<[f64; 2]> {
        match self {
            Space::Lab { range, .. } => {
                vec![[0.0, 100.0], [range[0], range[1]], [range[2], range[3]]]
            }
            Space::Indexed { .. } => vec![[0.0, f64::from((1u32 << bits.min(16)) - 1)]],
            other => vec![[0.0, 1.0]; other.components()],
        }
    }

    /// Whether nothing is painted in this space (`/Separation /None`).
    pub fn paints_nothing(&self) -> bool {
        matches!(
            self,
            Space::Tinted {
                paints_nothing: true,
                ..
            }
        )
    }

    /// A colour in sRGB, each channel 0 to 1.
    pub fn rgb(&self, parts: &[f64]) -> Rgb {
        let part = |at: usize| parts.get(at).copied().unwrap_or(0.0);
        let unit = |at: usize| part(at).clamp(0.0, 1.0);
        match self {
            Space::Gray => [unit(0) as f32; 3],
            Space::Rgb => [unit(0) as f32, unit(1) as f32, unit(2) as f32],
            Space::Cmyk => cmyk([0, 1, 2, 3].map(|at| unit(at) as f32)),
            Space::CalGray { gamma } => [encode(unit(0).powf(*gamma)); 3],
            Space::CalRgb {
                gamma,
                matrix,
                white,
            } => {
                let light: [f64; 3] = std::array::from_fn(|at| unit(at).powf(gamma[at]));
                let xyz = std::array::from_fn(|row| {
                    (0..3)
                        .map(|column| matrix[3 * column + row] * light[column])
                        .sum()
                });
                xyz_to_rgb(adapted(xyz, *white))
            }
            Space::Lab { range } => {
                let lab = [
                    part(0).clamp(0.0, 100.0),
                    part(1).min(range[1]).max(range[0]),
                    part(2).min(range[3]).max(range[2]),
                ];
                xyz_to_rgb(lab_to_xyz(lab, D50))
            }
            Space::Icc(profile) => profile.rgb(parts),
            Space::Indexed { colors, .. } => {
                let index = (part(0) + 0.5).max(0.0) as usize;
                colors[index.min(colors.len() - 1)]
            }
            Space::Tinted {
                alternate, tint, ..
            } => {
                let mut out = Vec::with_capacity(4);
                tint.run(parts, &mut out);
                alternate.rgb(&out)
            }
            Space::Pattern(_) => [0.0; 3],
        }
    }
}

/// A space's colours read off a grid worked out beforehand, for images:
/// each sample mixed from the corners around it.
pub enum Table {
    /// Bytes that are the channels themselves.
    Rgb,
    /// One component: every value of it, in 8 bits.
    One(Box<[[u8; 3]; 256]>),
    Grid {
        components: usize,
        side: usize,
        colors: Vec<Rgb>,
    },
    /// More components than a grid holds: worked out one at a time.
    Direct(Rc<Space>),
}

fn bytes(color: Rgb) -> [u8; 3] {
    color.map(|channel| (channel * 255.0 + 0.5) as u8)
}

impl Table {
    /// A table for components that are 0 to 255 over `decode`.
    pub fn new(space: &Rc<Space>, decode: &[[f64; 2]]) -> Table {
        let is_plain = decode.iter().all(|range| *range == [0.0, 1.0]);
        let components = space.components();
        if is_plain && matches!(**space, Space::Rgb) {
            return Table::Rgb;
        }
        let value = |at: usize, along: f64| {
            let [low, high] = decode.get(at).copied().unwrap_or([0.0, 1.0]);
            low + along * (high - low)
        };
        if components == 1 {
            let table =
                std::array::from_fn(|byte| bytes(space.rgb(&[value(0, byte as f64 / 255.0)])));
            return Table::One(Box::new(table));
        }
        let side: usize = match (&**space, components) {
            (Space::Cmyk | Space::Rgb, _) => 2,
            (_, 2) => 33,
            (_, 3) => 25,
            (_, 4) => 11,
            _ => return Table::Direct(Rc::clone(space)),
        };
        let count = side.pow(components as u32);
        let mut colors = Vec::with_capacity(count);
        for index in 0..count {
            let mut rest = index;
            let mut parts = [0.0; 4];
            for (at, part) in parts.iter_mut().enumerate().take(components) {
                *part = value(at, (rest % side) as f64 / (side - 1) as f64);
                rest /= side;
            }
            colors.push(space.rgb(&parts[..components]));
        }
        Table::Grid {
            components,
            side,
            colors,
        }
    }

    /// The colour of one pixel's components, a byte each.
    pub fn color(&self, sample: &[u8], decode: &[[f64; 2]]) -> [u8; 3] {
        match self {
            Table::Rgb => [sample[0], sample[1], sample[2]],
            Table::One(table) => table[usize::from(sample[0])],
            Table::Grid {
                components,
                side,
                colors,
            } => {
                let mut low = [0usize; 4];
                let mut along = [0.0f32; 4];
                let scale = (*side - 1) as f32 / 255.0;
                for at in 0..*components {
                    let place = f32::from(sample[at]) * scale;
                    low[at] = (place as usize).min(side - 2);
                    along[at] = place - low[at] as f32;
                }
                let mut out = [0.0f32; 3];
                for corner in 0..1usize << components {
                    let (mut weight, mut index, mut step) = (1.0f32, 0, 1);
                    for at in 0..*components {
                        let is_high = corner >> at & 1;
                        weight *= if is_high == 1 {
                            along[at]
                        } else {
                            1.0 - along[at]
                        };
                        index += step * (low[at] + is_high);
                        step *= side;
                    }
                    if weight > 0.0 {
                        let color = colors[index];
                        for channel in 0..3 {
                            out[channel] += weight * color[channel];
                        }
                    }
                }
                bytes(out.map(|channel| channel.min(1.0)))
            }
            Table::Direct(space) => {
                let mut parts = [0.0; COLORANTS];
                for (at, (part, byte)) in parts.iter_mut().zip(sample).enumerate() {
                    let [low, high] = decode.get(at).copied().unwrap_or([0.0, 1.0]);
                    *part = low + f64::from(*byte) / 255.0 * (high - low);
                }
                bytes(space.rgb(&parts[..sample.len().min(COLORANTS)]))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_spaces_meet_their_corners() {
        assert_eq!(cmyk([0.0; 4]), [1.0; 3]);
        assert_eq!(cmyk([0.0, 0.0, 0.0, 1.0]), [0.1373, 0.1216, 0.1255]);
        let white = Space::Lab {
            range: [-100.0, 100.0, -100.0, 100.0],
        };
        let white = white.rgb(&[100.0, 0.0, 0.0]);
        assert!(white.iter().all(|channel| *channel > 0.995), "{white:?}");
    }

    #[test]
    fn a_grid_mixes_as_the_space_does() {
        let space = Rc::new(Space::Cmyk);
        let table = Table::new(&space, &[[0.0, 1.0]; 4]);
        let read = table.color(&[51, 102, 0, 26], &[]);
        let exact = bytes(space.rgb(&[0.2, 0.4, 0.0, 26.0 / 255.0]));
        assert_eq!(read, exact);
    }
}
