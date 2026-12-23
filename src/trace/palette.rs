//! The few colours a drawing is made in, found from the picture: the
//! colours of its flat pixels gathered into clusters, the nearest merged
//! until what is left can be told apart (or is as few as was asked).

use super::color::{Mixed, Seen};
use super::raster::{Pixel, Raster};

/// The most two neighbouring pixels differ in any part and still belong
/// to one flat area: above a JPEG's noise, below any edge meant to be
/// seen.
const FLAT_STEP: u8 = 10;

/// The most clusters the merging starts from.
const MOST_CLUSTERS: usize = 400;

/// Colours nearer than this are one to begin with.
const FINE: f32 = 0.018;

/// Colours nearer than this become one when the picture decides how many
/// there are.
const TELLING: f32 = 0.05;

/// A speck of colour needs to stand out more.
const TELLING_SPECK: f32 = 0.09;
const SPECK: f64 = 24.0;

/// And one seen only in thin lines and beside edges, where compression
/// leaves shades of its own, more still.
pub const TELLING_THIN: f32 = 0.12;

/// The most colours the picture is given by itself.
const MOST_AUTO: usize = 24;

/// What a first look at the picture finds, whatever is asked of it: which
/// pixels lie in flat areas, and how many there are of each colour.
pub struct Survey {
    pub flat: Vec<bool>,
    /// How many pixels are flat.
    pub flat_count: usize,
    bins: Bins,
    /// The colours of bars too thin to have a flat pixel.
    bars: Bins,
    /// Whether flat areas are uneven beside the edges, as compression and
    /// enlarging leave them, and a drawing's own never are.
    pub is_uneven: bool,
    /// Whether less than half of what is not transparent is flat: a small
    /// picture shaded pixel by pixel.
    pub is_shaded: bool,
}

/// How many flat pixels unlike the next, for each on an edge, make the
/// flat areas uneven.
const UNEVEN: f64 = 0.06;

/// Colours counted in bins 8 wide (alpha 32), each with its mean.
#[derive(Default)]
pub struct Bins {
    index: Vec<u32>,
    bins: Vec<Bin>,
}

#[derive(Clone, Copy, Default)]
struct Bin {
    count: u32,
    sum: [u64; 4],
}

impl Bins {
    pub fn new() -> Bins {
        Bins {
            index: vec![u32::MAX; 1 << 18],
            bins: Vec::new(),
        }
    }

    pub fn add(&mut self, pixel: Pixel, count: u32) {
        let [red, green, blue, alpha] = pixel.map(usize::from);
        let key = (red >> 3) << 13 | (green >> 3) << 8 | (blue >> 3) << 3 | alpha >> 5;
        if self.index[key] == u32::MAX {
            self.index[key] = self.bins.len() as u32;
            self.bins.push(Bin::default());
        }
        let bin = &mut self.bins[self.index[key] as usize];
        bin.count += count;
        for (total, value) in bin.sum.iter_mut().zip(pixel) {
            *total += u64::from(value) * u64::from(count);
        }
    }

    /// The bins as clusters, those within `radius` of a larger one part
    /// of it, the largest first.
    pub fn clusters(&self, radius: f32) -> Vec<Cluster> {
        let mut bins = self.bins.clone();
        crate::order::sort_by(&mut bins, |left, right| {
            right.count.cmp(&left.count).then(left.sum.cmp(&right.sum))
        });
        let mut clusters: Vec<Cluster> = Vec::new();
        for bin in bins {
            let cluster = Cluster::of(&bin);
            let nearest = nearest(&clusters, cluster.seen);
            match nearest {
                Some((index, distance))
                    if distance <= radius || clusters.len() >= MOST_CLUSTERS =>
                {
                    clusters[index].take(&cluster);
                }
                _ => clusters.push(cluster),
            }
        }
        clusters
    }
}

fn nearest(clusters: &[Cluster], seen: Seen) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (index, cluster) in clusters.iter().enumerate() {
        let distance = cluster.seen.distance_squared(seen);
        if best.is_none_or(|(_, least)| distance < least) {
            best = Some((index, distance));
        }
    }
    best.map(|(index, distance)| (index, distance.sqrt()))
}

/// Colours taken as one.
#[derive(Debug, Clone, Copy)]
pub struct Cluster {
    pub weight: f64,
    sum: [f64; 4],
    /// The largest single colour in it, and its weight.
    main: Mixed,
    main_weight: f64,
    pub seen: Seen,
}

impl Cluster {
    fn of(bin: &Bin) -> Cluster {
        let weight = f64::from(bin.count);
        let sum = bin.sum.map(|total| total as f64);
        let mean = Mixed(sum.map(|total| (total / weight) as f32));
        Cluster {
            weight,
            sum,
            main: mean,
            main_weight: weight,
            seen: mean.seen(),
        }
    }

    /// `weight` pixels of one colour.
    pub fn alone(color: Mixed, weight: f64) -> Cluster {
        Cluster {
            weight,
            sum: color.0.map(|value| f64::from(value) * weight),
            main: color,
            main_weight: weight,
            seen: color.seen(),
        }
    }

    fn take(&mut self, other: &Cluster) {
        self.weight += other.weight;
        for (total, more) in self.sum.iter_mut().zip(other.sum) {
            *total += more;
        }
        if other.main_weight > self.main_weight {
            self.main = other.main;
            self.main_weight = other.main_weight;
        }
        self.seen = self.mean().seen();
    }

    fn mean(&self) -> Mixed {
        Mixed(self.sum.map(|total| (total / self.weight) as f32))
    }

    /// The colour it is drawn in: its main one when that is most of it,
    /// else the mean.
    pub fn color(&self) -> Mixed {
        let color = if self.main_weight >= 0.6 * self.weight {
            self.main
        } else {
            self.mean()
        };
        snapped(color)
    }

    pub fn is_clear(&self) -> bool {
        self.mean().0[3] < 12.0
    }
}

/// Almost transparent is transparent, almost opaque opaque.
fn snapped(color: Mixed) -> Mixed {
    let alpha = color.0[3];
    if alpha < 12.0 {
        return Mixed::default();
    }
    if alpha > 247.0 {
        let scale = 255.0 / alpha;
        return Mixed(color.0.map(|value| (value * scale).min(255.0)));
    }
    color
}

/// Whether two pixels are too far apart for one flat area.
pub fn differs(left: Pixel, right: Pixel) -> bool {
    if left == right {
        return false;
    }
    left.iter()
        .zip(right)
        .any(|(one, other)| one.abs_diff(other) > FLAT_STEP)
}

/// The colours of what is two pixels thick and three long of one colour,
/// which has no pixel with four neighbours alike: a thin bar's colour is
/// its own. Not so where the bar is a step between what lies on its two
/// sides, the pixels an edge crosses at a slant.
fn bars(raster: &Raster, flat: &[bool]) -> Bins {
    let mut bins = Bins::new();
    let (width, height) = (raster.width, raster.height);
    if width < 3 || height < 3 {
        return bins;
    }
    let edges: Vec<usize> = (0..flat.len()).filter(|index| !flat[*index]).collect();
    for index in edges {
        let own = raster.pixels[index];
        let (column, row) = (index % width, index / width);
        // Three along from here, and the three beside them.
        for (along, beside, fits) in [
            (1, width, column + 2 < width && row + 1 < height),
            (width, 1, row + 2 < height && column + 1 < width),
        ] {
            let is_alike = |at: usize| !differs(own, raster.pixels[at]);
            let block = [
                index,
                index + along,
                index + 2 * along,
                index + beside,
                index + along + beside,
                index + 2 * along + beside,
            ];
            if !fits || !block.into_iter().all(is_alike) {
                continue;
            }
            let middle = index + along;
            let is_last = if beside == 1 {
                column == 0 || column + 2 >= width
            } else {
                row == 0 || row + 2 >= height
            };
            let is_step = is_last || {
                let before = Mixed::from(raster.pixels[middle - beside]);
                let after = Mixed::from(raster.pixels[middle + 2 * beside]);
                let (share, _) = Mixed::from(own).between(before, after);
                before.distance(after) > 40.0 && (0.08..=0.92).contains(&share)
            };
            if !is_step {
                bins.add(own, 1);
            }
        }
    }
    bins
}

impl Survey {
    pub fn new(raster: &Raster) -> Survey {
        let width = raster.width;
        let mut flat = vec![true; raster.pixels.len()];
        let mut bins = Bins::new();
        for row in 0..raster.height {
            let start = row * width;
            let line = &raster.pixels[start..start + width];
            for column in 1..width {
                if differs(line[column - 1], line[column]) {
                    flat[start + column - 1] = false;
                    flat[start + column] = false;
                }
            }
            if row + 1 < raster.height {
                let below = &raster.pixels[start + width..start + 2 * width];
                if line != below {
                    for column in 0..width {
                        if differs(line[column], below[column]) {
                            flat[start + column] = false;
                            flat[start + width + column] = false;
                        }
                    }
                }
            }
        }
        let mut flat_count = 0;
        let mut run: (Pixel, u32) = ([0; 4], 0);
        for (pixel, is_flat) in raster.pixels.iter().zip(&flat) {
            if !is_flat {
                continue;
            }
            flat_count += 1;
            if *pixel != run.0 {
                if run.1 > 0 {
                    bins.add(run.0, run.1);
                }
                run = (*pixel, 0);
            }
            run.1 += 1;
        }
        if run.1 > 0 {
            bins.add(run.0, run.1);
        }
        let bars = bars(raster, &flat);
        let mut uneven = 0usize;
        for (line, flat) in raster
            .pixels
            .chunks_exact(width.max(1))
            .zip(flat.chunks_exact(width.max(1)))
        {
            // Up and down again (or the reverse): a gradient only goes on.
            let threes = line.windows(3).zip(flat.windows(3));
            uneven += threes
                .filter(|(pixels, flat)| {
                    flat.iter().all(|is_flat| *is_flat)
                        && pixels[0] != pixels[1]
                        && (0..4).any(|part| {
                            let [before, own, after] = [0, 1, 2].map(|at| pixels[at][part]);
                            (own > before && own > after) || (own < before && own < after)
                        })
                })
                .count();
        }
        let edges = flat.len() - flat_count;
        let is_shaded = {
            let seen = raster.pixels.iter().zip(&flat);
            let seen = seen.filter(|(pixel, _)| pixel[3] >= 12);
            let (all, flat) = seen.fold((0usize, 0usize), |(all, flat), (_, is_flat)| {
                (all + 1, flat + usize::from(*is_flat))
            });
            2 * flat < all
        };
        Survey {
            flat,
            flat_count,
            bins,
            bars,
            is_shaded,
            is_uneven: uneven as f64 > UNEVEN * edges as f64,
        }
    }

    /// The flat areas' colours, not yet told apart.
    pub fn clusters(&self) -> Vec<Cluster> {
        self.bins.clusters(FINE)
    }
}

impl Survey {
    /// The thin bars' colours that none of `known` is near, nor two of
    /// them mixed about half and half: such a bar is a thinner line of
    /// one of them that lies across two pixels.
    pub fn bar_colors(&self, known: &[Mixed]) -> Vec<Cluster> {
        let edges = self.flat.len() - self.flat_count;
        let support = 4.0_f64.max(edges as f64 * 0.004);
        let mut found = self.bars.clusters(FINE);
        merge_alike(&mut found);
        found.retain(|cluster| {
            let color = cluster.color();
            let is_near = known
                .iter()
                .any(|other| other.seen().distance(cluster.seen) < TELLING_THIN);
            let is_halves = known.iter().enumerate().any(|(index, first)| {
                known[index + 1..].iter().any(|second| {
                    let (share, off) = color.between(*first, *second);
                    off < 12.0 && (0.3..=0.85).contains(&share)
                })
            });
            cluster.weight >= support && !is_near && !is_halves
        });
        found
    }
}

/// Merges the clusters the eye does not tell apart.
pub fn merge_alike(clusters: &mut Vec<Cluster>) {
    merge(clusters, MOST_AUTO, |left, right, distance, over| {
        let least = left.weight.min(right.weight);
        let telling = if least < SPECK {
            TELLING_SPECK
        } else {
            TELLING
        };
        if distance < telling {
            Some(distance)
        } else if over {
            Some(1.0 + cost(left, right, distance))
        } else {
            None
        }
    });
}

/// Merges until `most` clusters are left, those that are missed least
/// first.
pub fn merge_to(clusters: &mut Vec<Cluster>, most: usize) {
    merge(clusters, most, |left, right, distance, over| {
        over.then(|| cost(left, right, distance))
    });
}

/// What taking two clusters as one costs: the area that changes colour,
/// at a power below one so that a small mark of its own colour is not
/// spent on a shade of a large area.
fn cost(left: &Cluster, right: &Cluster, distance: f32) -> f32 {
    let (left, right) = (left.weight.sqrt(), right.weight.sqrt());
    let area = left * right / (left + right);
    distance * distance * area as f32
}

/// Merges the pair of least cost (`cost` of the two, their distance and
/// whether there are more than `most` clusters) until none has one.
/// Transparency keeps to itself and is not counted.
fn merge(
    clusters: &mut Vec<Cluster>,
    most: usize,
    cost: impl Fn(&Cluster, &Cluster, f32, bool) -> Option<f32>,
) {
    let is_over = |clusters: &[Cluster]| {
        let colored = clusters.iter().filter(|cluster| !cluster.is_clear());
        colored.count() > most
    };
    let pair = |left: &Cluster, right: &Cluster, over: bool| {
        if left.is_clear() != right.is_clear() {
            return None;
        }
        cost(left, right, left.seen.distance(right.seen), over)
    };
    // The cheapest partner of the cluster at `index`.
    let partner = |clusters: &[Cluster], index: usize, over: bool| {
        let mut best: Option<(f32, usize)> = None;
        for (other_index, other) in clusters.iter().enumerate() {
            if other_index == index {
                continue;
            }
            if let Some(cost) = pair(&clusters[index], other, over)
                && best.is_none_or(|(least, _)| cost < least)
            {
                best = Some((cost, other_index));
            }
        }
        best
    };
    let mut over = is_over(clusters);
    let mut partners: Vec<Option<(f32, usize)>> = (0..clusters.len())
        .map(|index| partner(clusters, index, over))
        .collect();
    loop {
        let mut best: Option<(f32, usize, usize)> = None;
        for (index, found) in partners.iter().enumerate() {
            if let Some((cost, other)) = found
                && best.is_none_or(|(least, _, _)| *cost < least)
            {
                best = Some((*cost, index, *other));
            }
        }
        let Some((_, first, second)) = best else {
            return;
        };
        let (kept, gone) = (first.min(second), first.max(second));
        let taken = clusters[gone];
        clusters[kept].take(&taken);
        clusters.swap_remove(gone);
        partners.swap_remove(gone);
        let moved = clusters.len();
        let still_over = is_over(clusters);
        for index in 0..clusters.len() {
            let is_stale = still_over != over
                || index == kept
                || partners[index]
                    .is_some_and(|(_, other)| other == kept || other == gone || other == moved);
            if is_stale {
                partners[index] = partner(clusters, index, still_over);
            } else if let Some(cost) = pair(&clusters[index], &clusters[kept], still_over)
                && partners[index].is_none_or(|(least, _)| cost < least)
            {
                partners[index] = Some((cost, kept));
            }
        }
        over = still_over;
    }
}
