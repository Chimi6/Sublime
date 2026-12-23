//! ICC profiles, as far as a PDF's colours need them: gray and RGB ones
//! made of curves and a matrix, and ones made of tables (every CMYK
//! profile), from the device to sRGB with the relative colorimetric
//! intent.

use super::color::{D50, Rgb, lab_to_xyz, xyz_to_rgb};

pub struct Profile {
    pub components: usize,
    kind: Kind,
}

enum Kind {
    /// The profile is sRGB, or stands for it: the values are the channels.
    Plain,
    Gray(Curve),
    Matrix {
        curves: [Curve; 3],
        /// The XYZ of red, green and blue, one after another.
        columns: [[f64; 3]; 3],
    },
    Table(Box<Lut>),
}

/// A tone curve: from 0 to 1 to 0 to 1.
enum Curve {
    Gamma(f64),
    Points(Vec<f32>),
    /// `(a x + b) ^ g + e` from `d` on, `c x + f` before it.
    Parametric([f64; 7]),
}

impl Curve {
    fn at(&self, value: f64) -> f64 {
        let value = value.clamp(0.0, 1.0);
        match self {
            Curve::Gamma(gamma) => value.powf(*gamma),
            Curve::Points(points) => {
                let place = value * (points.len() - 1) as f64;
                let low = (place as usize).min(points.len() - 1);
                let high = (low + 1).min(points.len() - 1);
                let along = place - low as f64;
                f64::from(points[low]) * (1.0 - along) + f64::from(points[high]) * along
            }
            Curve::Parametric([g, a, b, c, d, e, f]) => {
                if value >= *d {
                    (a * value + b).max(0.0).powf(*g) + e
                } else {
                    c * value + f
                }
            }
        }
    }
}

/// Curves, a grid, and curves: from the device to the profile's own space.
struct Lut {
    before: Vec<Curve>,
    /// Points along each side of the grid, the first component's first.
    sides: Vec<usize>,
    grid: Vec<f32>,
    outputs: usize,
    /// Curves and a matrix after the grid (`mAB` profiles).
    middle: Option<(Vec<Curve>, [f64; 12])>,
    after: Vec<Curve>,
    /// Whether the outputs are L*a*b* (or XYZ), and how they are written.
    is_lab: bool,
    is_old_lab: bool,
}

fn u16_at(data: &[u8], at: usize) -> Option<usize> {
    let pair = data.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_be_bytes([pair[0], pair[1]])))
}

fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    let word = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([word[0], word[1], word[2], word[3]]) as usize)
}

/// A signed number with sixteen bits of fraction.
fn fixed(data: &[u8], at: usize) -> Option<f64> {
    Some(f64::from(u32_at(data, at)? as u32 as i32) / 65536.0)
}

/// The most points a grid has.
const GRID: usize = 1 << 21;

/// A curve at `at` (`curv` or `para`), and how many bytes it takes.
fn curve(data: &[u8], at: usize) -> Option<(Curve, usize)> {
    match data.get(at..at.checked_add(4)?)? {
        b"curv" => {
            let count = u32_at(data, at + 8)?;
            let curve = match count {
                0 => Curve::Gamma(1.0),
                1 => Curve::Gamma(u16_at(data, at + 12)? as f64 / 256.0),
                _ => {
                    let bytes = data.get(at + 12..(at + 12).checked_add(count.checked_mul(2)?)?)?;
                    Curve::Points(words(bytes))
                }
            };
            Some((curve, 12 + 2 * count))
        }
        b"para" => {
            let kind = u16_at(data, at + 8)?;
            let count = *[1, 3, 4, 5, 7].get(kind)?;
            let mut read = [0.0; 7];
            for (index, value) in read.iter_mut().enumerate().take(count) {
                *value = fixed(data, at + 12 + 4 * index)?;
            }
            let [g, a, b, c, d, e, f] = read;
            let curve = match kind {
                0 => Curve::Gamma(g),
                1 if a != 0.0 => Curve::Parametric([g, a, b, 0.0, -b / a, 0.0, 0.0]),
                2 if a != 0.0 => Curve::Parametric([g, a, b, 0.0, -b / a, c, c]),
                3 => Curve::Parametric([g, a, b, c, d, 0.0, 0.0]),
                4 => Curve::Parametric([g, a, b, c, d, e, f]),
                _ => return None,
            };
            Some((curve, 12 + 4 * count))
        }
        _ => None,
    }
}

fn words(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|pair| f32::from(u16::from_be_bytes([pair[0], pair[1]])) / 65535.0)
        .collect()
}

impl Profile {
    /// Reads a profile whose data colours have `components`; `None` for
    /// one that is damaged, or of a kind not known here.
    pub fn read(data: &[u8], components: usize) -> Option<Profile> {
        if data.get(36..40)? != b"acsp" {
            return None;
        }
        let device = data.get(16..20)?;
        let expected: usize = match device {
            b"GRAY" => 1,
            b"RGB " | b"Lab " => 3,
            b"CMYK" => 4,
            _ => return None,
        };
        if expected != components {
            return None;
        }
        let is_lab = data.get(20..24)? == b"Lab ";
        let count = u32_at(data, 128)?.min(200);
        let tag = |name: &[u8; 4]| {
            (0..count).find_map(|index| {
                let entry = 132 + 12 * index;
                if data.get(entry..entry + 4)? != name {
                    return None;
                }
                u32_at(data, entry + 4)
            })
        };
        let xyz = |name: &[u8; 4]| {
            let at = tag(name)?;
            Some([
                fixed(data, at + 8)?,
                fixed(data, at + 12)?,
                fixed(data, at + 16)?,
            ])
        };
        let matrix = || {
            let columns = [xyz(b"rXYZ")?, xyz(b"gXYZ")?, xyz(b"bXYZ")?];
            let curves = [
                curve(data, tag(b"rTRC")?)?.0,
                curve(data, tag(b"gTRC")?)?.0,
                curve(data, tag(b"bTRC")?)?.0,
            ];
            Some(Kind::Matrix { curves, columns })
        };
        let table = || {
            let at = tag(b"A2B1").or_else(|| tag(b"A2B0"))?;
            Lut::read(data, at, components, is_lab).map(|lut| Kind::Table(Box::new(lut)))
        };
        let kind = match device {
            b"GRAY" => Kind::Gray(curve(data, tag(b"kTRC")?)?.0),
            b"RGB " => matrix().or_else(table)?,
            _ => table()?,
        };
        let mut profile = Profile { components, kind };
        if components == 3 && profile.is_nearly_plain() {
            profile.kind = Kind::Plain;
        }
        Some(profile)
    }

    /// Whether an RGB profile gives back what goes in, within a step or two.
    fn is_nearly_plain(&self) -> bool {
        const PROBES: [f64; 4] = [0.0, 0.25, 0.6, 1.0];
        PROBES.iter().all(|red| {
            PROBES.iter().all(|green| {
                PROBES.iter().all(|blue| {
                    let made = self.rgb(&[*red, *green, *blue]);
                    let asked = [*red, *green, *blue];
                    made.iter()
                        .zip(asked)
                        .all(|(made, asked)| (f64::from(*made) - asked).abs() < 0.012)
                })
            })
        })
    }

    pub fn rgb(&self, parts: &[f64]) -> Rgb {
        let part = |at: usize| parts.get(at).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        match &self.kind {
            Kind::Plain => [part(0) as f32, part(1) as f32, part(2) as f32],
            Kind::Gray(curve) => {
                let light = curve.at(part(0));
                xyz_to_rgb(D50.map(|white| white * light))
            }
            Kind::Matrix { curves, columns } => {
                let light: [f64; 3] = std::array::from_fn(|at| curves[at].at(part(at)));
                xyz_to_rgb(std::array::from_fn(|row| {
                    (0..3).map(|at| columns[at][row] * light[at]).sum()
                }))
            }
            Kind::Table(lut) => {
                let parts: [f64; 4] = std::array::from_fn(part);
                lut.rgb(&parts[..self.components])
            }
        }
    }
}

impl Lut {
    fn read(data: &[u8], at: usize, components: usize, is_lab: bool) -> Option<Lut> {
        let kind = data.get(at..at.checked_add(4)?)?;
        let inputs = usize::from(*data.get(at + 8)?);
        let outputs = usize::from(*data.get(at + 9)?);
        if inputs != components || outputs != 3 {
            return None;
        }
        if kind == b"mAB " {
            return Lut::read_modern(data, at, inputs, is_lab);
        }
        let is_wide = match kind {
            b"mft1" => false,
            b"mft2" => true,
            _ => return None,
        };
        let side = usize::from(*data.get(at + 10)?);
        if side < 2 {
            return None;
        }
        let points = side
            .checked_pow(inputs as u32)
            .filter(|count| *count <= GRID)?;
        let (entries, exits, mut from) = if is_wide {
            (u16_at(data, at + 48)?, u16_at(data, at + 50)?, at + 52)
        } else {
            (256, 256, at + 48)
        };
        if entries < 2 || exits < 2 {
            return None;
        }
        let mut take = |count: usize| {
            let size = if is_wide { 2 * count } else { count };
            let bytes = data.get(from..from.checked_add(size)?)?;
            from += size;
            Some(if is_wide {
                words(bytes)
            } else {
                bytes.iter().map(|byte| f32::from(*byte) / 255.0).collect()
            })
        };
        let mut before = Vec::new();
        for _ in 0..inputs {
            before.push(Curve::Points(take(entries)?));
        }
        let grid = take(points * outputs)?;
        let mut after = Vec::new();
        for _ in 0..outputs {
            after.push(Curve::Points(take(exits)?));
        }
        Some(Lut {
            before,
            sides: vec![side; inputs],
            grid,
            outputs,
            middle: None,
            after,
            is_lab,
            is_old_lab: is_wide,
        })
    }

    fn read_modern(data: &[u8], at: usize, inputs: usize, is_lab: bool) -> Option<Lut> {
        let offset = |field: usize| {
            let offset = u32_at(data, at + field)?;
            Some((offset > 0).then_some(at.checked_add(offset)?))
        };
        let curves = |from: usize, count: usize| {
            let mut from = from;
            let mut out = Vec::new();
            for _ in 0..count {
                let (read, size) = curve(data, from)?;
                out.push(read);
                from += size.div_ceil(4) * 4;
            }
            Some(out)
        };
        let after = curves(offset(12)??, 3)?;
        let (Some(grid_at), Some(before)) = (offset(24)?, offset(28)?) else {
            return None;
        };
        let middle = match (offset(16)?, offset(20)?) {
            (Some(matrix), Some(from)) => {
                let mut values = [0.0; 12];
                for (index, value) in values.iter_mut().enumerate() {
                    *value = fixed(data, matrix + 4 * index)?;
                }
                Some((curves(from, 3)?, values))
            }
            _ => None,
        };
        let sides: Vec<usize> = data
            .get(grid_at..grid_at + inputs)?
            .iter()
            .map(|side| usize::from(*side))
            .collect();
        let points = sides
            .iter()
            .try_fold(1usize, |total, side| total.checked_mul(*side))
            .filter(|count| *count <= GRID)?;
        if sides.iter().any(|side| *side < 2) {
            return None;
        }
        let from = grid_at + 20;
        let grid = match data.get(grid_at + 16)? {
            1 => data
                .get(from..from + points * 3)?
                .iter()
                .map(|byte| f32::from(*byte) / 255.0)
                .collect(),
            2 => words(data.get(from..from + points * 6)?),
            _ => return None,
        };
        Some(Lut {
            before: curves(before, inputs)?,
            sides,
            grid,
            outputs: 3,
            middle,
            after,
            is_lab,
            is_old_lab: false,
        })
    }

    fn rgb(&self, parts: &[f64]) -> Rgb {
        let sides = self.sides.len();
        let mut low = [0usize; 4];
        let mut along = [0.0; 4];
        for at in 0..sides {
            let place = self.before[at].at(parts[at]).clamp(0.0, 1.0) * (self.sides[at] - 1) as f64;
            low[at] = (place as usize).min(self.sides[at] - 2);
            along[at] = place - low[at] as f64;
        }
        let mut mixed = [0.0f64; 3];
        for corner in 0..1usize << sides {
            let (mut weight, mut index) = (1.0, 0);
            for at in 0..sides {
                let is_high = corner >> at & 1;
                weight *= if is_high == 1 {
                    along[at]
                } else {
                    1.0 - along[at]
                };
                index = index * self.sides[at] + low[at] + is_high;
            }
            if weight > 0.0 {
                for (channel, total) in mixed.iter_mut().enumerate() {
                    *total += weight * f64::from(self.grid[index * self.outputs + channel]);
                }
            }
        }
        if let Some((curves, matrix)) = &self.middle {
            let turned: [f64; 3] = std::array::from_fn(|at| curves[at].at(mixed[at]));
            mixed = std::array::from_fn(|row| {
                let sum: f64 = (0..3).map(|at| matrix[3 * row + at] * turned[at]).sum();
                (sum + matrix[9 + row]).clamp(0.0, 1.0)
            });
        }
        let out: [f64; 3] = std::array::from_fn(|at| self.after[at].at(mixed[at]));
        if !self.is_lab {
            // XYZ is written with 1 at just over half.
            return xyz_to_rgb(out.map(|value| value * (1.0 + 32767.0 / 32768.0)));
        }
        // Sixteen-bit L*a*b* tables of the older kind end at 0xFF00.
        let scale = if self.is_old_lab {
            65535.0 / 65280.0
        } else {
            1.0
        };
        let lab = [
            out[0] * 100.0 * scale,
            out[1] * 255.0 * scale - 128.0,
            out[2] * 255.0 * scale - 128.0,
        ];
        xyz_to_rgb(lab_to_xyz(lab, D50))
    }
}
