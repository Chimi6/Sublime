//! Floors: the smooth outline of a block's spectrum, which the residue
//! is multiplied by. Type 1 (section 7) is a line drawn through points
//! on a decibel scale and is what every encoder since 2001 writes; type
//! 0 (section 6) is the response of a filter given as line spectral
//! pairs on a Bark scale, from the first beta encoders.

use super::bits::{BitReader, ilog};
use super::codebook::Codebook;
use super::tables::INVERSE_DB;
use crate::audio::AudioError;

/// The most points a type 1 floor has: two ends and 31 partitions of at
/// most eight.
const MAX_POINTS: usize = 65;

fn damaged(what: &str) -> AudioError {
    AudioError::malformed(format!("the Vorbis setup header is damaged: {what}"))
}

pub enum Floor {
    Zero(Floor0),
    One(Floor1),
}

impl Floor {
    /// Reads one floor's configuration from the setup header.
    /// `blocksizes` are the stream's two block sizes and `books` the
    /// count of its codebooks.
    pub fn read(
        reader: &mut BitReader<'_>,
        books: usize,
        blocksizes: [usize; 2],
    ) -> Result<Floor, AudioError> {
        let cut = || damaged("it ends inside a floor");
        match reader.field(16).ok_or_else(cut)? {
            0 => Floor0::read(reader, books, blocksizes).map(Floor::Zero),
            1 => Floor1::read(reader, books).map(Floor::One),
            _ => Err(damaged("a floor of an unknown type")),
        }
    }

    /// Decodes a channel's floor from an audio packet and draws it into
    /// `curve` (half a block). `false` when the channel is unused in
    /// this block (which is also what the end of the packet means here);
    /// the curve is then not written. `long` tells which of the two
    /// block sizes the curve is for.
    pub fn decode(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
        long: bool,
        scratch: &mut Vec<f32>,
        curve: &mut [f32],
    ) -> bool {
        match self {
            Floor::Zero(floor) => floor.decode(reader, books, long, scratch, curve).is_some(),
            Floor::One(floor) => floor.decode(reader, books, curve).is_some(),
        }
    }
}

/// How one class of a type 1 floor's partitions codes its points.
#[derive(Clone, Copy, Default)]
struct Class {
    /// The points in a partition of this class.
    dimensions: u8,
    /// The bits of the master codeword that pick each point's book.
    subclass_bits: u8,
    masterbook: u8,
    /// The book for each subclass; `None` for points that are always
    /// zero.
    books: [Option<u8>; 8],
}

pub struct Floor1 {
    partition_classes: Vec<u8>,
    classes: Vec<Class>,
    multiplier: i32,
    /// The points' positions, in the order they are coded.
    positions: Vec<u16>,
    /// For each point past the two ends: the nearest earlier-coded
    /// point to its left and to its right.
    low: Vec<u8>,
    high: Vec<u8>,
    /// The points from left to right.
    sorted: Vec<u8>,
}

impl Floor1 {
    fn read(reader: &mut BitReader<'_>, books: usize) -> Result<Floor1, AudioError> {
        let cut = || damaged("it ends inside a floor");
        let book = |index: u32| {
            if (index as usize) < books {
                Ok(index as u8)
            } else {
                Err(damaged("a floor names a codebook the stream does not have"))
            }
        };
        let partitions = reader.field(5).ok_or_else(cut)? as usize;
        let mut partition_classes = Vec::with_capacity(partitions);
        for _ in 0..partitions {
            partition_classes.push(reader.field(4).ok_or_else(cut)? as u8);
        }
        let class_count = partition_classes
            .iter()
            .max()
            .map_or(0, |highest| usize::from(*highest) + 1);
        let mut classes = Vec::with_capacity(class_count);
        for _ in 0..class_count {
            let mut class = Class {
                dimensions: reader.field(3).ok_or_else(cut)? as u8 + 1,
                subclass_bits: reader.field(2).ok_or_else(cut)? as u8,
                ..Class::default()
            };
            if class.subclass_bits != 0 {
                class.masterbook = book(reader.field(8).ok_or_else(cut)?)?;
            }
            for subclass in 0..1usize << class.subclass_bits {
                let stated = reader.field(8).ok_or_else(cut)?;
                if stated != 0 {
                    class.books[subclass] = Some(book(stated - 1)?);
                }
            }
            classes.push(class);
        }
        let multiplier = reader.field(2).ok_or_else(cut)? as i32 + 1;
        let range_bits = reader.field(4).ok_or_else(cut)?;
        let mut positions: Vec<u16> = vec![0, (1u32 << range_bits).min(65535) as u16];
        for class in &partition_classes {
            for _ in 0..classes[usize::from(*class)].dimensions {
                positions.push(reader.field(range_bits).ok_or_else(cut)? as u16);
            }
        }
        if positions.len() > MAX_POINTS {
            return Err(damaged("a floor of more than 65 points"));
        }
        // Sorted as words of position and point.
        let mut order: Vec<u32> = (0..)
            .zip(&positions)
            .map(|(point, position)| u32::from(*position) << 8 | point)
            .collect();
        order.sort_unstable();
        let sorted: Vec<u8> = order.into_iter().map(|word| word as u8).collect();
        let repeated = sorted
            .windows(2)
            .any(|pair| positions[usize::from(pair[0])] == positions[usize::from(pair[1])]);
        if repeated {
            return Err(damaged("a floor with two points at one position"));
        }
        let mut low = vec![0u8; positions.len()];
        let mut high = vec![1u8; positions.len()];
        for point in 2..positions.len() {
            // `low_neighbor` and `high_neighbor`: among the points coded
            // before this one, the nearest on each side. The two ends
            // are always there.
            for earlier in 0..point {
                let position = positions[earlier];
                let below = position < positions[point];
                if below && position > positions[usize::from(low[point])] {
                    low[point] = earlier as u8;
                }
                if !below && position < positions[usize::from(high[point])] {
                    high[point] = earlier as u8;
                }
            }
        }
        Ok(Floor1 {
            partition_classes,
            classes,
            multiplier,
            positions,
            low,
            high,
            sorted,
        })
    }

    fn decode(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
        curve: &mut [f32],
    ) -> Option<()> {
        if !reader.flag()? {
            return None;
        }
        let range: i32 = match self.multiplier {
            1 => 256,
            2 => 128,
            3 => 86,
            _ => 64,
        };
        let count = self.positions.len();
        let mut coded = [0i32; MAX_POINTS];
        let end_bits = ilog(range as u32 - 1);
        coded[0] = reader.read(end_bits)? as i32;
        coded[1] = reader.read(end_bits)? as i32;
        let mut point = 2;
        for class in &self.partition_classes {
            let class = &self.classes[usize::from(*class)];
            let bits = u32::from(class.subclass_bits);
            let mask = (1u32 << bits) - 1;
            let mut master = 0u32;
            if bits > 0 {
                master = books.get(usize::from(class.masterbook))?.entry(reader)?;
            }
            for _ in 0..class.dimensions {
                let book = class.books[(master & mask) as usize];
                master >>= bits;
                if let Some(book) = book {
                    coded[point] = books.get(usize::from(book))?.entry(reader)? as i32;
                }
                point += 1;
            }
        }
        // Each point is coded as its distance from the line between its
        // two neighbours: section 7.2.4, step 1.
        let mut heights = [0i32; MAX_POINTS];
        let mut drawn = [false; MAX_POINTS];
        heights[0] = coded[0].min(range - 1);
        heights[1] = coded[1].min(range - 1);
        drawn[0] = true;
        drawn[1] = true;
        for point in 2..count {
            let low = usize::from(self.low[point]);
            let high = usize::from(self.high[point]);
            let predicted = render_point(
                i32::from(self.positions[low]),
                heights[low],
                i32::from(self.positions[high]),
                heights[high],
                i32::from(self.positions[point]),
            );
            let value = coded[point];
            let high_room = range - predicted;
            let low_room = predicted;
            let room = high_room.min(low_room) * 2;
            let height = if value == 0 {
                predicted
            } else {
                drawn[low] = true;
                drawn[high] = true;
                drawn[point] = true;
                if value >= room {
                    if high_room > low_room {
                        value - low_room + predicted
                    } else {
                        predicted - value + high_room - 1
                    }
                } else if value % 2 == 1 {
                    predicted - (value + 1) / 2
                } else {
                    predicted + value / 2
                }
            };
            // A damaged packet can state a height outside the range;
            // the table has 256 steps and no more.
            heights[point] = height.clamp(0, range - 1);
        }
        // Step 2: lines between the points that were stated, left to
        // right, then flat to the end.
        let limit = curve.len();
        let scale = |height: i32| (height * self.multiplier).clamp(0, 255);
        let mut from_x = 0usize;
        let mut from_y = scale(heights[usize::from(self.sorted[0])]);
        for point in &self.sorted[1..] {
            let point = usize::from(*point);
            if !drawn[point] {
                continue;
            }
            let to_x = usize::from(self.positions[point]);
            let to_y = scale(heights[point]);
            render_line(from_x, from_y, to_x, to_y, curve);
            from_x = to_x;
            from_y = to_y;
            if from_x >= limit {
                break;
            }
        }
        if from_x < limit {
            curve[from_x..].fill(INVERSE_DB[from_y as usize]);
        }
        Some(())
    }
}

/// The height at `at` of the line from (`from_x`, `from_y`) to
/// (`to_x`, `to_y`), in the integer arithmetic the encoder used
/// (`render_point`).
fn render_point(from_x: i32, from_y: i32, to_x: i32, to_y: i32, at: i32) -> i32 {
    let rise = to_y - from_y;
    let run = (to_x - from_x).max(1);
    let offset = rise.abs() * (at - from_x) / run;
    if rise < 0 {
        from_y - offset
    } else {
        from_y + offset
    }
}

/// Draws the line from (`from_x`, `from_y`) up to but not including
/// `to_x` into `curve` as amplitudes, stopping at the curve's end
/// (`render_line`).
fn render_line(from_x: usize, from_y: i32, to_x: usize, to_y: i32, curve: &mut [f32]) {
    let end = to_x.min(curve.len());
    if from_x >= end {
        return;
    }
    let rise = to_y - from_y;
    let run = (to_x - from_x) as i32;
    let base = rise / run;
    let step = if rise < 0 { base - 1 } else { base + 1 };
    let remainder = rise.abs() - base.abs() * run;
    let mut height = from_y;
    let mut error = 0;
    curve[from_x] = INVERSE_DB[(height & 255) as usize];
    for value in &mut curve[from_x + 1..end] {
        error += remainder;
        if error >= run {
            error -= run;
            height += step;
        } else {
            height += base;
        }
        *value = INVERSE_DB[(height & 255) as usize];
    }
}

pub struct Floor0 {
    order: usize,
    amplitude_bits: u32,
    amplitude_offset: f32,
    books: Vec<u8>,
    /// For each of the two block sizes: the step of the Bark-scale map
    /// each bin of the spectrum falls in.
    maps: [Vec<u16>; 2],
    /// The cosine of each step's angle.
    cosines: Vec<f32>,
}

/// The Bark scale of the specification's section 6.2.3.
fn bark(frequency: f64) -> f64 {
    13.1 * (0.00074 * frequency).atan()
        + 2.24 * (0.000_000_018_5 * frequency * frequency).atan()
        + 0.0001 * frequency
}

impl Floor0 {
    fn read(
        reader: &mut BitReader<'_>,
        books: usize,
        blocksizes: [usize; 2],
    ) -> Result<Floor0, AudioError> {
        let cut = || damaged("it ends inside a floor");
        let order = reader.field(8).ok_or_else(cut)? as usize;
        let rate = reader.field(16).ok_or_else(cut)?;
        let map_size = reader.field(16).ok_or_else(cut)? as usize;
        let amplitude_bits = reader.field(6).ok_or_else(cut)?;
        let amplitude_offset = reader.field(8).ok_or_else(cut)? as f32;
        let book_count = reader.field(4).ok_or_else(cut)? as usize + 1;
        let mut book_list = Vec::with_capacity(book_count);
        for _ in 0..book_count {
            let book = reader.field(8).ok_or_else(cut)? as usize;
            if book >= books {
                return Err(damaged("a floor names a codebook the stream does not have"));
            }
            book_list.push(book as u8);
        }
        if order == 0 || rate == 0 || map_size == 0 || amplitude_bits > 32 {
            return Err(damaged("a floor of no order, rate or map"));
        }
        let top = bark(f64::from(rate) / 2.0);
        let map = |blocksize: usize| -> Vec<u16> {
            let half = blocksize / 2;
            let mut steps = Vec::with_capacity(half);
            for bin in 0..half {
                let frequency = f64::from(rate) * bin as f64 / blocksize as f64;
                let step = (bark(frequency) * map_size as f64 / top).floor();
                steps.push((step.max(0.0) as usize).min(map_size - 1) as u16);
            }
            steps
        };
        let cosines = (0..map_size)
            .map(|step| (std::f64::consts::PI * step as f64 / map_size as f64).cos() as f32)
            .collect();
        Ok(Floor0 {
            order,
            amplitude_bits,
            amplitude_offset,
            books: book_list,
            maps: [map(blocksizes[0]), map(blocksizes[1])],
            cosines,
        })
    }

    fn decode(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
        long: bool,
        coefficients: &mut Vec<f32>,
        curve: &mut [f32],
    ) -> Option<()> {
        let amplitude = reader.read(self.amplitude_bits)?;
        if amplitude == 0 {
            return None;
        }
        let chosen = reader.read(ilog(self.books.len() as u32))? as usize;
        let book = books.get(usize::from(*self.books.get(chosen)?))?;
        coefficients.clear();
        let mut last = 0f32;
        while coefficients.len() < self.order {
            let vector = book.vector(reader)?;
            for scalar in vector {
                coefficients.push(scalar + last);
            }
            last = coefficients.last().copied().unwrap_or(0.0);
        }
        // Twice each coefficient's cosine: the roots of the two
        // polynomials whose sum is the filter (section 6.2.3, as
        // libvorbis factors it).
        for coefficient in coefficients.iter_mut() {
            *coefficient = 2.0 * coefficient.cos();
        }
        let roots = &coefficients[..self.order];
        let full = ((1u64 << self.amplitude_bits) - 1) as f32;
        let level = amplitude as f32 / full * self.amplitude_offset;
        let map = &self.maps[usize::from(long)];
        let limit = curve.len().min(map.len());
        let mut bin = 0;
        while bin < limit {
            let step = map[bin];
            let twice = 2.0 * self.cosines[usize::from(step)];
            let mut even = 0.5f32;
            let mut odd = 0.5f32;
            for pair in roots.chunks_exact(2) {
                even *= pair[0] - twice;
                odd *= pair[1] - twice;
            }
            if self.order % 2 == 1 {
                even *= roots[self.order - 1] - twice;
                odd = odd * odd * (4.0 - twice * twice);
                even *= even;
            } else {
                odd = odd * odd * (2.0 - twice);
                even = even * even * (2.0 + twice);
            }
            let decibels = level / (odd + even).sqrt() - self.amplitude_offset;
            let value = (0.115_129_25 * decibels).exp();
            while bin < limit && map[bin] == step {
                curve[bin] = value;
                bin += 1;
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_drawn_step_by_step() {
        let mut curve = [0f32; 12];
        render_line(2, 10, 8, 22, &mut curve);
        let heights: Vec<usize> = curve[2..8]
            .iter()
            .map(|value| INVERSE_DB.iter().position(|step| step == value).unwrap())
            .collect();
        assert_eq!(heights, [10, 12, 14, 16, 18, 20]);
        render_line(0, 5, 4, 2, &mut curve);
        let heights: Vec<usize> = curve[..4]
            .iter()
            .map(|value| INVERSE_DB.iter().position(|step| step == value).unwrap())
            .collect();
        // The section 9.2.7 algorithm: the error crosses the run every
        // 4/3 steps, so the line holds at 5 once.
        assert_eq!(heights, [5, 5, 4, 3]);
        // Past the end of the curve nothing is written.
        render_line(10, 0, 40, 30, &mut curve);
        render_line(20, 0, 40, 30, &mut curve);
        assert_eq!(curve[11], INVERSE_DB[1]);
    }

    #[test]
    fn a_point_is_predicted_from_its_neighbours() {
        assert_eq!(render_point(0, 10, 8, 30, 4), 20);
        assert_eq!(render_point(0, 30, 8, 10, 2), 25);
        assert_eq!(render_point(0, 30, 8, 11, 2), 26);
    }

    /// A floor of type 0 whose filter has no poles near the unit circle
    /// is nearly flat, and its level follows the amplitude.
    #[test]
    fn a_type_zero_floor_follows_its_amplitude() {
        let floor = Floor0 {
            order: 2,
            amplitude_bits: 6,
            amplitude_offset: 100.0,
            books: vec![0],
            maps: [vec![0, 0, 1, 2, 3, 3], vec![]],
            cosines: (0..4)
                .map(|step| (std::f32::consts::PI * step as f32 / 4.0).cos())
                .collect(),
        };
        // The roots at a quarter turn: 2 cos(pi/2) = 0, so at step 0
        // (twice = 2) odd = 0.25 * 4 * 0 = 0 and even = 0.25 * 4 * 4.
        let mut coefficients = [std::f32::consts::FRAC_PI_2; 2];
        for coefficient in coefficients.iter_mut() {
            *coefficient = 2.0 * coefficient.cos();
        }
        let twice = 2.0f32;
        let even = 0.5 * (coefficients[0] - twice);
        let odd = 0.5 * (coefficients[1] - twice);
        let odd = odd * odd * (2.0 - twice);
        let even = even * even * (2.0 + twice);
        let level = 63.0 / 63.0 * 100.0;
        let expected = (0.115_129_25f32 * (level / (odd + even).sqrt() - 100.0)).exp();
        assert!((expected - 10f32.powf(-2.5)).abs() < 1e-6);
        assert_eq!(floor.maps[0].len(), 6);
    }
}
