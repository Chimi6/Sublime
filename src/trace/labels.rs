//! Which colour of the drawing each pixel belongs to. A pixel in a flat
//! area takes the nearest. One on an edge mixes the colours on its two
//! sides, which is no colour of its own: it is told by what lies around
//! it, and goes to the side that covers more of it, more or less being
//! judged by the pixels around, so that a line too thin to cover half of
//! any pixel is still a line.

use crate::image::tracing::{Colors, TraceOptions};

use super::color::{Mixed, Seen};
use super::palette::{self, Bins, Cluster, Survey, differs};
use super::raster::{Pixel, Raster};

/// A pixel no colour is found for yet.
const UNSET: u8 = u8::MAX;

/// How near a colour of the drawing a pixel on an edge counts as it.
const NEAR: f32 = 14.0;

/// How far off the line between two colours their mixture may lie, and
/// how much further for each step they are apart.
const OFF_LINE: f32 = 18.0;
const OFF_LINE_SHARE: f32 = 0.07;

/// The most colours a pixel is looked at as a mixture of, the nearest.
const MOST_AROUND: usize = 6;

/// Radius in which edge colours are gathered.
const EDGE_RADIUS: f32 = 0.04;

/// The most colours found only in thin lines and small marks.
const MOST_EDGE_COLORS: usize = 24;

/// Black, white, and nothing.
const BLACK_AND_WHITE: [Mixed; 3] = [
    Mixed([0.0, 0.0, 0.0, 255.0]),
    Mixed([255.0; 4]),
    Mixed([0.0; 4]),
];

/// The picture in the drawing's colours.
#[derive(Clone)]
pub struct Labels {
    pub width: usize,
    pub height: usize,
    pub palette: Vec<Mixed>,
    pub seen: Vec<Seen>,
    /// An index into `palette` for each pixel.
    pub labels: Vec<u8>,
    /// How many pixels each colour has.
    pub counts: Vec<u32>,
}

impl Labels {
    pub fn new(raster: &Raster, survey: &Survey, options: &TraceOptions) -> Labels {
        let palette = match options.colors {
            Colors::BlackAndWhite => BLACK_AND_WHITE.to_vec(),
            Colors::Auto => {
                let mut clusters = survey.clusters();
                palette::merge_alike(&mut clusters);
                let mut found = drawn(&clusters);
                Sorter::new(raster, survey, &found).edge_colors(&mut clusters, &mut found);
                clusters.extend(survey.bar_colors(&found));
                drawn(&clusters)
            }
            Colors::Count(count) => {
                let mut clusters = survey.clusters();
                let mut alike = clusters.clone();
                palette::merge_alike(&mut alike);
                let mut found = drawn(&alike);
                Sorter::new(raster, survey, &found).edge_colors(&mut clusters, &mut found);
                clusters.extend(survey.bar_colors(&found));
                palette::merge_to(&mut clusters, usize::from(count));
                drawn(&clusters)
            }
        };
        let sorter = Sorter::new(raster, survey, &palette);
        let labels = sorter.sorted();
        let mut counts = vec![0; palette.len()];
        for label in &labels {
            counts[usize::from(*label)] += 1;
        }
        Labels {
            width: raster.width,
            height: raster.height,
            seen: palette.iter().map(|color| color.seen()).collect(),
            palette,
            labels,
            counts,
        }
    }
}

/// The clusters' colours; one of a few pixels is not the picture's own.
fn drawn(clusters: &[Cluster]) -> Vec<Mixed> {
    let mut colors: Vec<Mixed> = Vec::with_capacity(clusters.len());
    for cluster in clusters {
        let color = cluster.color();
        if !colors.contains(&color) {
            colors.push(color);
        }
    }
    if colors.is_empty() {
        colors.push(Mixed::default());
    }
    colors
}

/// What a pixel on an edge is made of: `share` of `second`, the rest
/// `first`, and how far from any such mixture it is.
#[derive(Clone, Copy)]
struct Mixture {
    first: (u8, Mixed),
    second: (u8, Mixed),
    share: f32,
    off: f32,
}

/// Finds the nearest colour of a palette, remembering what it found:
/// a drawing's pixels are few colours many times over.
struct Nearest {
    palette: Vec<Mixed>,
    seen: Vec<Seen>,
    known: Vec<(Pixel, u8)>,
}

const KNOWN: usize = 4096;

impl Nearest {
    fn new(palette: &[Mixed]) -> Nearest {
        Nearest {
            palette: palette.to_vec(),
            seen: palette.iter().map(|color| color.seen()).collect(),
            known: vec![([0; 4], UNSET); KNOWN],
        }
    }

    fn of(&mut self, pixel: Pixel) -> u8 {
        let hash = u32::from_le_bytes(pixel).wrapping_mul(0x9E37_79B1) >> 20;
        let slot = hash as usize % KNOWN;
        let (known, label) = self.known[slot];
        if known == pixel && label != UNSET {
            return label;
        }
        // The grays of black and white are laid out so that halfway is
        // the threshold: halfway as pixels count, not as the eye does.
        let is_toned = self.palette == BLACK_AND_WHITE;
        let color = Mixed::from(pixel);
        let seen = color.seen();
        let mut best = (0, f32::MAX);
        for index in 0..self.palette.len() {
            let distance = if is_toned {
                self.palette[index].distance(color)
            } else {
                self.seen[index].distance_squared(seen)
            };
            if distance < best.1 {
                best = (index as u8, distance);
            }
        }
        self.known[slot] = (pixel, best.0);
        best.0
    }
}

struct Sorter<'a> {
    raster: &'a Raster,
    palette: Vec<Mixed>,
    /// The label of each pixel that is plainly one colour.
    labels: Vec<u8>,
    /// The other pixels.
    edges: Vec<u32>,
}

impl<'a> Sorter<'a> {
    fn new(raster: &'a Raster, survey: &Survey, palette: &[Mixed]) -> Sorter<'a> {
        let mut nearest = Nearest::new(palette);
        let mut labels = vec![UNSET; raster.pixels.len()];
        let mut edges = Vec::new();
        let mut last = (raster.pixels.first().copied().unwrap_or_default(), UNSET);
        for (index, pixel) in raster.pixels.iter().enumerate() {
            if survey.flat[index] {
                if *pixel != last.0 || last.1 == UNSET {
                    last = (*pixel, nearest.of(*pixel));
                }
                labels[index] = last.1;
                continue;
            }
            let label = nearest.of(*pixel);
            let is_near = palette[usize::from(label)].distance(Mixed::from(*pixel)) <= NEAR;
            // The last pixel of a flat area, whose shade the drawing has no
            // colour near, is its area's all the same.
            let ends_flat = || beside_flat(raster, survey, index);
            if (is_near && !is_ramp(raster, index)) || ends_flat() {
                labels[index] = label;
            } else {
                edges.push(index as u32);
            }
        }
        Sorter {
            raster,
            palette: palette.to_vec(),
            labels,
            edges,
        }
    }

    /// The colours plainly there within `reach` pixels of one, each as
    /// the nearest pixel that has it is: a shade of the drawing's, often.
    fn around(&self, index: usize, reach: usize, found: &mut Vec<(u8, Mixed)>) {
        let (column, row) = (index % self.raster.width, index / self.raster.width);
        let columns = column.saturating_sub(reach)..=(column + reach).min(self.raster.width - 1);
        for at_row in row.saturating_sub(reach)..=(row + reach).min(self.raster.height - 1) {
            for at_column in columns.clone() {
                // Only the ring: what is nearer was seen before.
                if at_row.abs_diff(row).max(at_column.abs_diff(column)) != reach {
                    continue;
                }
                let at = at_row * self.raster.width + at_column;
                let label = self.labels[at];
                if label != UNSET
                    && found.len() < MOST_AROUND
                    && !found.iter().any(|(known, _)| *known == label)
                {
                    found.push((label, self.raster.pixels[at].into()));
                }
            }
        }
    }

    /// What the pixel at `index` mixes.
    fn mixture(&self, index: usize, around: &mut Vec<(u8, Mixed)>) -> Mixture {
        let color = Mixed::from(self.raster.pixels[index]);
        let mut best = Mixture {
            first: (0, self.palette[0]),
            second: (0, self.palette[0]),
            share: 0.0,
            off: f32::MAX,
        };
        around.clear();
        for reach in [1, 2, 3] {
            self.around(index, reach, around);
            best_pair(color, around, around, 0.0, &mut best);
            if around.len() < 2 {
                continue;
            }
            // Where two shapes meet over a third colour, that shines
            // through a little: right beside two colours their mixture
            // may be further off.
            let apart = best.first.1.distance(best.second.1);
            let more = if reach == 1 { 0.3 * apart } else { 0.0 };
            if best.off <= OFF_LINE + more {
                return best;
            }
        }
        // A thin line's own colour may be nowhere near in full: any
        // colour of the palette may be the other side.
        let all: Vec<(u8, Mixed)> = (0..).zip(self.palette.iter().copied()).collect();
        if around.is_empty() {
            around.extend_from_slice(&all);
        }
        best_pair(color, around, &all, 6.0, &mut best);
        best
    }

    /// Adds the colours seen only on edges that are no mixture of those
    /// found: thin lines and small marks, which have no flat pixel.
    fn edge_colors(mut self, clusters: &mut Vec<Cluster>, found: &mut Vec<Mixed>) {
        let mut bins = Bins::new();
        let mut around = Vec::new();
        for index in &self.edges {
            let index = *index as usize;
            if self.explains(self.mixture(index, &mut around)) {
                continue;
            }
            bins.add(self.raster.pixels[index], 1);
        }
        // Compression leaves a few pixels of any colour beside an edge.
        let support = 4.0_f64.max(self.edges.len() as f64 * 0.004);
        let mut unexplained = bins.clusters(EDGE_RADIUS);
        for _ in 0..MOST_EDGE_COLORS {
            // The one farthest from every colour there is: the others are
            // likely its mixtures.
            let mut best: Option<(f32, usize)> = None;
            for (index, cluster) in unexplained.iter().enumerate() {
                if cluster.weight < support || cluster.is_clear() {
                    continue;
                }
                let color = cluster.color();
                let least = self
                    .palette
                    .iter()
                    .map(|known| known.distance(color))
                    .fold(f32::MAX, f32::min);
                let is_alike = self
                    .palette
                    .iter()
                    .any(|known| known.seen().distance(cluster.seen) < palette::TELLING_THIN);
                if is_alike {
                    continue;
                }
                if best.is_none_or(|(most, _)| least > most) {
                    best = Some((least, index));
                }
            }
            let Some((_, chosen)) = best else {
                return;
            };
            let mut added = unexplained.swap_remove(chosen);
            let color = added.color();
            let known = self.palette.clone();
            unexplained.retain(|cluster| {
                let mixes = known.iter().any(|other| {
                    let (_, off) = cluster.color().between(color, *other);
                    off <= OFF_LINE + OFF_LINE_SHARE * color.distance(*other)
                });
                if mixes {
                    added.weight += cluster.weight;
                }
                !mixes
            });
            self.palette.push(color);
            found.push(color);
            clusters.push(Cluster::alone(color, added.weight));
        }
    }

    fn explains(&self, mixture: Mixture) -> bool {
        let apart = mixture.first.1.distance(mixture.second.1);
        mixture.off <= OFF_LINE + 0.3 * apart
    }

    /// Every pixel's label.
    fn sorted(mut self) -> Vec<u8> {
        let mut around = Vec::new();
        let mut decided = Vec::with_capacity(self.edges.len());
        for index in &self.edges {
            let index = *index as usize;
            let mixture = self.mixture(index, &mut around);
            let is_second = mixture.share >= self.halfway(index, mixture);
            decided.push(if is_second {
                mixture.second.0
            } else {
                mixture.first.0
            });
        }
        for (index, label) in self.edges.iter().zip(decided) {
            self.labels[*index as usize] = label;
        }
        self.labels
    }

    /// How much of `second` a pixel needs to be taken for it: half, but
    /// where no pixel around is wholly covered by it less, and where none
    /// is wholly free of it more, so that a line (or a gap) too thin to
    /// fill any pixel is whole where it is darkest.
    fn halfway(&self, index: usize, mixture: Mixture) -> f32 {
        if !(0.2..=0.8).contains(&mixture.share) {
            return 0.5;
        }
        let (width, height) = (self.raster.width, self.raster.height);
        let (column, row) = (index % width, index / width);
        let (start, end) = (mixture.first.1, mixture.second.1);
        let apart = start.distance(end);
        let (mut least, mut most) = (mixture.share, mixture.share);
        for row in row.saturating_sub(1)..(row + 2).min(height) {
            for column in column.saturating_sub(1)..(column + 2).min(width) {
                let (share, off) = Mixed::from(self.raster.at(column, row)).between(start, end);
                // A third colour's pixels say nothing of these two.
                if off > OFF_LINE + OFF_LINE_SHARE * apart {
                    continue;
                }
                least = least.min(share);
                most = most.max(share);
            }
        }
        most / (most + 1.0 - least)
    }
}

fn best_pair(
    color: Mixed,
    firsts: &[(u8, Mixed)],
    seconds: &[(u8, Mixed)],
    penalty: f32,
    best: &mut Mixture,
) {
    for first in firsts {
        let alone = color.distance(first.1);
        if alone < best.off {
            *best = Mixture {
                first: *first,
                second: *first,
                share: 0.0,
                off: alone,
            };
        }
        for second in seconds {
            if second.0 == first.0 {
                continue;
            }
            let (share, off) = color.between(first.1, second.1);
            let off = off + 3.0 + penalty;
            // Of two that explain it as well, the nearer in colour.
            let is_better =
                off < best.off - 2.0 || (off < best.off + 2.0 && share > best.share + 0.1);
            if is_better {
                *best = Mixture {
                    first: *first,
                    second: *second,
                    share,
                    off,
                };
            }
        }
    }
}

/// Whether a flat pixel beside this one is no different from it.
fn beside_flat(raster: &Raster, survey: &Survey, index: usize) -> bool {
    let (column, row) = (index % raster.width, index / raster.width);
    let is_alike =
        |other: usize| survey.flat[other] && !differs(raster.pixels[index], raster.pixels[other]);
    (column > 0 && is_alike(index - 1))
        || (column + 1 < raster.width && is_alike(index + 1))
        || (row > 0 && is_alike(index - raster.width))
        || (row + 1 < raster.height && is_alike(index + raster.width))
}

/// Whether the pixel is a step between two neighbours on opposite sides
/// of it, its colour a mixture of theirs.
fn is_ramp(raster: &Raster, index: usize) -> bool {
    let (column, row) = (index % raster.width, index / raster.width);
    let own = Mixed::from(raster.pixels[index]);
    let inside = |step_x: isize, step_y: isize| {
        let column = column.checked_add_signed(step_x)?;
        let row = row.checked_add_signed(step_y)?;
        (column < raster.width && row < raster.height).then(|| Mixed::from(raster.at(column, row)))
    };
    [(1, 0), (0, 1), (1, 1), (1, -1)]
        .into_iter()
        .any(|(step_x, step_y)| {
            let (Some(before), Some(after)) = (inside(-step_x, -step_y), inside(step_x, step_y))
            else {
                return false;
            };
            let apart = before.distance(after);
            if apart < 40.0 {
                return false;
            }
            let (share, off) = own.between(before, after);
            (0.12..=0.88).contains(&share) && off <= 8.0 + 0.06 * apart
        })
}

/// The picture's lightness, moved so that `threshold` (found when absent)
/// lies halfway between black and white: what is darker is nearer black.
pub fn toned(raster: &Raster, threshold: Option<u8>) -> Raster {
    let light = |pixel: &Pixel| {
        let [red, green, blue, alpha] = *pixel;
        if alpha == 0 {
            return 0;
        }
        let plain = |value: u8| (u32::from(value) * 255 / u32::from(alpha)).min(255) as u8;
        crate::image::luma_of(plain(red), plain(green), plain(blue))
    };
    let middle = threshold.unwrap_or_else(|| {
        let mut counts = [0u64; 256];
        for pixel in &raster.pixels {
            counts[usize::from(light(pixel))] += u64::from(pixel[3]);
        }
        parting(&counts)
    });
    let middle = f32::from(middle).clamp(1.0, 254.0);
    let mut table = [0u8; 256];
    for (value, entry) in table.iter_mut().enumerate() {
        let value = value as f32;
        let toned = if value < middle {
            value / middle * 127.5
        } else {
            255.0 - (255.0 - value) / (255.0 - middle) * 127.5
        };
        *entry = toned.round() as u8;
    }
    let pixels = raster
        .pixels
        .iter()
        .map(|pixel| {
            let alpha = pixel[3];
            let gray = u32::from(table[usize::from(light(pixel))]) * u32::from(alpha) / 255;
            [gray as u8, gray as u8, gray as u8, alpha]
        })
        .collect();
    Raster {
        width: raster.width,
        height: raster.height,
        pixels,
    }
}

/// The value that best parts two groups (Otsu's method): halfway between
/// their means.
fn parting(counts: &[u64; 256]) -> u8 {
    let total: u64 = counts.iter().sum();
    let sum: u64 = (0..).zip(counts).map(|(value, count)| value * count).sum();
    let (mut below, mut below_sum) = (0u64, 0u64);
    let (mut best, mut middle) = (0.0f64, 128.0f64);
    for (value, count) in (0u64..).zip(counts) {
        below += count;
        below_sum += value * count;
        let above = total - below;
        if below == 0 || above == 0 {
            continue;
        }
        let low = below_sum as f64 / below as f64;
        let high = (sum - below_sum) as f64 / above as f64;
        let spread = below as f64 * above as f64 * (high - low) * (high - low);
        if spread > best {
            best = spread;
            middle = (low + high) / 2.0;
        }
    }
    middle.round() as u8
}
