//! Which colour of the drawing each pixel belongs to. A pixel in a flat
//! area takes the nearest. One on an edge mixes the colours on its two
//! sides, which is no colour of its own: it is told by what lies around
//! it, and goes to the side that covers more of it, more or less being
//! judged by the pixels around, so that a line too thin to cover half of
//! any pixel is still a line.

use crate::image::tracing::{Colors, Threshold, TraceOptions};

use super::color::{Mixed, Seen};
use super::light;
use super::math::exponential;
use super::palette::{self, Bins, Cluster, Survey, differs};
use super::raster::{Pixel, Raster};
use super::regions::Regions;

/// A pixel no colour is found for yet.
const UNSET: u8 = u8::MAX;

/// How near a colour of the drawing a pixel on an edge counts as it.
const NEAR: f32 = 14.0;

/// How far off the line between two colours their mixture may lie, and
/// how much further for each step they are apart.
const OFF_LINE: f32 = 18.0;
const OFF_LINE_SHARE: f32 = 0.07;

/// How much of a pixel a thin line covers at its darkest, at least, where
/// compression or enlarging has been at the picture.
const FAINTEST_LINE: f32 = 0.45;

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
    /// How much wider the edges are than one drawn at this size has
    /// them, in a picture that compression or enlarging has been at; 1 in
    /// any other.
    pub blur: f64,
}

impl Labels {
    pub fn new(raster: &Raster, survey: &Survey, options: &TraceOptions) -> Labels {
        let sorted = |palette: Vec<Mixed>| {
            let labels = Sorter::new(raster, survey, &palette).sorted();
            Labels::of(raster, palette, labels)
        };
        match options.colors {
            Colors::BlackAndWhite => sorted(BLACK_AND_WHITE.to_vec()),
            Colors::Auto => {
                let mut clusters = survey.clusters();
                if survey.is_shaded {
                    clusters.extend(shades(raster, survey));
                }
                palette::merge_alike(&mut clusters);
                let mut found = drawn(&clusters);
                Sorter::new(raster, survey, &found).edge_colors(&mut clusters, &mut found);
                clusters.extend(survey.bar_colors(&found));
                without_fringes(raster, survey, drawn(&clusters), &sorted)
            }
            Colors::Count(count) => {
                let count = usize::from(count);
                let mut clusters = survey.clusters();
                let mut alike = clusters.clone();
                palette::merge_alike(&mut alike);
                let mut found = drawn(&alike);
                Sorter::new(raster, survey, &found).edge_colors(&mut clusters, &mut found);
                clusters.extend(survey.bar_colors(&found));
                clusters.extend(shades(raster, survey));
                // Some may turn out to be fringes: then as many more are
                // looked at, while that gives any.
                let mut wanted = count;
                let mut best: Option<Labels> = None;
                for _ in 0..2 {
                    let mut chosen = clusters.clone();
                    palette::merge_to(&mut chosen, wanted);
                    let labels = without_fringes(raster, survey, drawn(&chosen), &sorted);
                    let found = labels.colored();
                    let is_better = best.as_ref().is_none_or(|best| found > best.colored());
                    if is_better && found <= count {
                        best = Some(labels);
                    }
                    if found >= count || !is_better {
                        break;
                    }
                    wanted += count - found;
                }
                best.unwrap_or_else(|| sorted(drawn(&clusters)))
            }
        }
    }

    /// The same picture `scale` times as large, its areas' edges rounded:
    /// each pixel goes to the colour that has most of what lies around it.
    /// For pixel art, whose edges between shades say nothing of where they
    /// run, and whose steps are not meant to be seen as such.
    pub fn enlarged(&self, scale: usize) -> (Raster, Labels) {
        let (width, height) = (self.width * scale, self.height * scale);
        // How much the pixels around weigh at each place across one: a
        // bell, wide enough that steps of a pixel run together and narrow
        // enough that a line one pixel wide stays.
        let weights: Vec<[f32; AROUND]> = (0..scale)
            .map(|place| {
                let across = (place as f64 + 0.5) / scale as f64 - 0.5;
                std::array::from_fn(|step| {
                    let away = step as f64 - (AROUND / 2) as f64 - across;
                    exponential(-away * away / (2.0 * BELL * BELL)) as f32
                })
            })
            .collect();
        let near = |at: usize, step: usize, count: usize| {
            (at + step).saturating_sub(AROUND / 2).min(count - 1)
        };
        let mut labels = Vec::with_capacity(width * height);
        let mut votes = vec![0.0f32; self.palette.len()];
        for row in 0..height {
            let (own_row, down) = (row / scale, weights[row % scale]);
            for column in 0..width {
                let (own_column, across) = (column / scale, weights[column % scale]);
                let own = self.labels[own_row * self.width + own_column];
                let mut around = [own; AROUND * AROUND];
                for step in 0..around.len() {
                    let at_row = near(own_row, step / AROUND, self.height);
                    let at_column = near(own_column, step % AROUND, self.width);
                    let label = self.labels[at_row * self.width + at_column];
                    around[step] = label;
                    votes[usize::from(label)] += down[step / AROUND] * across[step % AROUND];
                }
                let mut best = own;
                for label in around {
                    if votes[usize::from(label)] > votes[usize::from(best)] {
                        best = label;
                    }
                }
                for label in around {
                    votes[usize::from(label)] = 0.0;
                }
                labels.push(best);
            }
        }
        let raster = Raster {
            width,
            height,
            pixels: labels
                .iter()
                .map(|label| {
                    self.palette[usize::from(*label)]
                        .0
                        .map(|part| part.round() as u8)
                })
                .collect(),
        };
        let mut labels = Labels::of(&raster, self.palette.clone(), labels);
        labels.blur = ROUNDED;
        (raster, labels)
    }

    /// How many colours it has, transparency aside.
    pub fn colored(&self) -> usize {
        let colors = self.palette.iter().zip(&self.counts);
        colors
            .filter(|(color, count)| color.0[3] > 0.0 && **count > 0)
            .count()
    }

    fn of(raster: &Raster, palette: Vec<Mixed>, labels: Vec<u8>) -> Labels {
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
            blur: 1.0,
        }
    }

    /// The colours that are only what compression or enlarging leaves
    /// along the edge of two others: in slivers no wider than a few times
    /// what an edge takes, with one colour on one side and another on the
    /// other, and near the line between those two or a little past its
    /// ends; or in specks of a shade little different from what is all
    /// round them. A thin line has the same colour on both its sides and
    /// is longer than a speck, and an outline is far from both of its own.
    /// `blurred` pixels in all are on edges.
    fn fringes(&self, raster: &Raster, blurred: usize) -> Vec<bool> {
        let count = self.palette.len();
        let blur = self.edge_width(blurred);
        let widest = (WIDEST_FRINGE * blur + 1.0) as u32;
        let regions = Regions::new(raster, self);
        let is_speck = regions.within(LONGEST_SPECK * widest);
        // For each colour, whether two others are such as its fringe
        // would lie between.
        let lies_between = |own: usize, start: usize, end: usize| {
            let whole = self.palette[end].minus(self.palette[start]);
            let from_start = self.palette[own].minus(self.palette[start]);
            let square = whole.dot(whole);
            if square <= 0.0 {
                return false;
            }
            let along = from_start.dot(whole) / square;
            let mut off = from_start.0;
            for (value, step) in off.iter_mut().zip(whole.0) {
                *value -= along * step;
            }
            let off = Mixed(off).length() / square.sqrt();
            (-PAST_ENDS..=1.0 + PAST_ENDS).contains(&along) && off <= PAST_ENDS
        };
        let mut between = vec![false; count * count * count];
        for own in 0..count {
            for pair in 0..count * count {
                let (start, end) = (pair / count, pair % count);
                let is_other = start != own && end != own && start != end;
                between[own * count * count + pair] = is_other && lies_between(own, start, end);
            }
        }
        // How many pixels of each colour are in such slivers, across the
        // picture and down it.
        let mut slivers = vec![0u64; count];
        self.runs(|run| {
            let (Some(before), Some(after)) = (run.before, run.after) else {
                return;
            };
            if run.length > widest {
                return;
            }
            let own = usize::from(run.own);
            let is_fringe = if before == after {
                let around = self.palette[usize::from(before)];
                is_speck[regions.of[run.last] as usize]
                    && around.distance(self.palette[own]) <= SPECK_SHADE
            } else {
                between[(own * count + usize::from(before)) * count + usize::from(after)]
            };
            if is_fringe {
                slivers[own] += u64::from(run.length);
            }
        });
        slivers
            .iter()
            .zip(&self.counts)
            .map(|(sliver, all)| *all > 0 && 2 * sliver >= u64::from(*all))
            .collect()
    }

    /// How many of the `blurred` pixels the edges take there are across an
    /// edge.
    fn edge_width(&self, blurred: usize) -> f64 {
        let mut length = 0usize;
        self.runs(|_| length += 1);
        2.0 * blurred as f64 / length.max(1) as f64
    }

    /// Every run of pixels of one label, across the picture and down it.
    fn runs(&self, mut each: impl FnMut(LabelRun)) {
        for row in 0..self.height {
            let first = row * self.width;
            let line = &self.labels[first..first + self.width];
            let mut before = None;
            let mut end = 0;
            for piece in line.chunk_by(|left, right| left == right) {
                end += piece.len();
                each(LabelRun {
                    before,
                    own: piece[0],
                    after: line.get(end).copied(),
                    length: piece.len() as u32,
                    last: first + end - 1,
                });
                before = Some(piece[0]);
            }
        }
        // Down, a row at a time: the run each column is in.
        let mut before: Vec<Option<u8>> = vec![None; self.width];
        let mut lengths = vec![1u32; self.width];
        for last in 0..self.labels.len() {
            let column = last % self.width;
            let own = self.labels[last];
            let after = self.labels.get(last + self.width).copied();
            if after == Some(own) {
                lengths[column] += 1;
                continue;
            }
            each(LabelRun {
                before: before[column],
                own,
                after,
                length: lengths[column],
                last,
            });
            before[column] = Some(own);
            lengths[column] = 1;
        }
    }
}

/// Pixels of one label in a row, and the labels at its two ends.
struct LabelRun {
    before: Option<u8>,
    own: u8,
    after: Option<u8>,
    length: u32,
    /// The index of its last pixel.
    last: usize,
}

/// How many times as long as a fringe is wide a speck may be.
const LONGEST_SPECK: u32 = 4;

/// How far a speck's shade may be from what is round it.
const SPECK_SHADE: f32 = 70.0;

/// The pixels each way that have a say in `Labels::enlarged`, and how wide
/// the bell is that weighs them, in pixels.
const AROUND: usize = 5;
const BELL: f64 = 0.75;

/// How much looser than hard edges the rounded ones are fitted.
const ROUNDED: f64 = 1.5;

/// How many pixels an edge drawn at the picture's size takes.
const DRAWN_WIDTH: f64 = 3.5;

/// How many times as wide as an edge is blurred a fringe may be.
const WIDEST_FRINGE: f64 = 2.0;

/// How far past the colours of its two sides, and off the line between
/// them, a fringe's own may be, as a share of how far they are apart.
const PAST_ENDS: f32 = 0.3;

/// The picture sorted into `palette`, without the colours of it that turn
/// out to be fringes; again without them, others may be.
fn without_fringes(
    raster: &Raster,
    survey: &Survey,
    mut palette: Vec<Mixed>,
    sorted: &dyn Fn(Vec<Mixed>) -> Labels,
) -> Labels {
    let blurred = survey.flat.len() - survey.flat_count;
    loop {
        let mut labels = sorted(palette.clone());
        if !survey.is_uneven {
            return labels;
        }
        labels.blur = (labels.edge_width(blurred) / DRAWN_WIDTH).max(1.0);
        if palette.len() <= 2 {
            return labels;
        }
        let fringes = labels.fringes(raster, blurred);
        // The rarest first; the colour a fringe's pixels go to stays, or
        // two shades that lie in one another would both be gone.
        let mut order: Vec<usize> = (0..palette.len()).filter(|own| fringes[*own]).collect();
        crate::order::sort_by_key(&mut order, |own| labels.counts[*own]);
        let mut is_gone = vec![false; palette.len()];
        let mut is_kept = vec![false; palette.len()];
        for own in order {
            let nearest = (0..palette.len())
                .filter(|other| *other != own && !is_gone[*other])
                .min_by(|left, right| {
                    let distance = |other: usize| labels.seen[own].distance(labels.seen[other]);
                    distance(*left).total_cmp(&distance(*right))
                });
            if let Some(nearest) = nearest
                && !is_kept[own]
            {
                is_gone[own] = true;
                is_kept[nearest] = true;
            }
        }
        if !is_gone.contains(&true) {
            return labels;
        }
        let mut gone = is_gone.into_iter();
        palette.retain(|_| !gone.next().unwrap_or(false));
    }
}

/// The colours of pixels that are neither flat nor a step between their
/// neighbours: areas shaded by hand, or too small to be flat.
fn shades(raster: &Raster, survey: &Survey) -> Vec<Cluster> {
    let mut bins = Bins::new();
    for (index, pixel) in raster.pixels.iter().enumerate() {
        if !survey.flat[index] && !is_ramp(raster, index) {
            bins.add(*pixel, 1);
        }
    }
    let mut found = bins.clusters(EDGE_RADIUS);
    found.retain(|cluster| cluster.weight >= LEAST_SHADE && !cluster.is_clear());
    found
}

/// The fewest pixels that make such a colour.
const LEAST_SHADE: f64 = 4.0;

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
    is_uneven: bool,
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
            is_uneven: survey.is_uneven,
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
        // Beside an edge compression goes past both its colours, towards
        // a third as it happens: no thin line of that.
        if self.is_uneven && (most < FAINTEST_LINE || least > 1.0 - FAINTEST_LINE) {
            return 0.5;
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
/// Where the light on a page is uneven (`light`), that is for each place
/// its own.
pub fn toned(raster: &Raster, threshold: Threshold) -> Raster {
    let light = |pixel: &Pixel| {
        let [red, green, blue, alpha] = *pixel;
        if alpha == 0 {
            return 0;
        }
        let plain = |value: u8| (u32::from(value) * 255 / u32::from(alpha)).min(255) as u8;
        crate::image::luma_of(plain(red), plain(green), plain(blue))
    };
    let lights: Vec<u8> = raster.pixels.iter().map(light).collect();
    let is_asked = threshold == Threshold::Local;
    let is_opaque = || raster.pixels.iter().all(|pixel| pixel[3] == 255);
    // A picture with nothing behind it is no photo of a page.
    let evened = match threshold {
        Threshold::At(_) => None,
        _ if is_opaque() => light::evened(raster, &lights, is_asked),
        Threshold::Auto => None,
        // What shows through is as white as paper.
        Threshold::Local => {
            let laid = raster.pixels.iter().zip(&lights).map(|(pixel, light)| {
                let alpha = u32::from(pixel[3]);
                ((u32::from(*light) * alpha + 127) / 255 + 255 - alpha) as u8
            });
            light::evened(raster, &laid.collect::<Vec<u8>>(), is_asked)
        }
    };
    if let Some(evened) = evened {
        return in_grays(raster, evened.into_iter());
    }
    let middle = match threshold {
        Threshold::At(middle) => middle,
        _ => {
            let mut counts = [0u64; 256];
            for (pixel, light) in raster.pixels.iter().zip(&lights) {
                counts[usize::from(*light)] += u64::from(pixel[3]);
            }
            parting(&counts)
        }
    };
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
    in_grays(
        raster,
        lights.iter().map(|light| table[usize::from(*light)]),
    )
}

/// The picture with these for its colours.
fn in_grays(raster: &Raster, grays: impl Iterator<Item = u8>) -> Raster {
    let pixels = raster
        .pixels
        .iter()
        .zip(grays)
        .map(|(pixel, gray)| {
            let alpha = pixel[3];
            let gray = u32::from(gray) * u32::from(alpha) / 255;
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
