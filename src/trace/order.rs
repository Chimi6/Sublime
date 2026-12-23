//! What is painted over what. Two shapes whose edges only meet leave a
//! hairline of the background between them where both cover a pixel in
//! part, so every edge is drawn once, by the shape on top, and the one
//! below runs on under it.
//!
//! An area inside another is on top of it, and the outer one is filled
//! right through beneath. Of two that touch side by side the thicker goes
//! below. An area whose colour already lies below it (the counter of a
//! letter on its background) is not painted at all: the shape around it
//! has a hole there.

use super::labels::Labels;
use super::regions::{OUTSIDE, Outlines, Regions};

/// How a region's outline runs along a side it shares with a neighbour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    /// Its own to draw: the neighbour is below, or not painted.
    Drawn,
    /// Under the neighbour, which draws it.
    Under,
    /// The picture's border.
    Border,
}

/// The order, and what follows from it.
pub struct Order {
    /// Each region's place, the bottom first; `NOT_PAINTED` for none.
    pub places: Vec<u32>,
    /// Whether the region is painted without transparency.
    opaque: Vec<bool>,
    /// The outlines that need not be drawn: holes all of whose content
    /// is painted over.
    pub filled: Vec<bool>,
    /// For each region, the one whose colour lies all over beneath it,
    /// painted before it; `OUTSIDE` for none, or the background.
    pub floors: Vec<u32>,
    /// The colour of the whole picture's background, when it has one.
    pub background: Option<u8>,
}

/// The place of a region that is not painted: transparent, or the colour
/// of what already lies there.
pub const NOT_PAINTED: u32 = 0;

/// What is painted all over beneath a group of regions side by side.
#[derive(Clone, Copy)]
struct Group {
    /// The region around them, and the outline of its hole they are in.
    parent: u32,
    hole: usize,
    /// How many regions they are inside of.
    depth: u32,
    /// The colour that lies all over beneath the group, and the region
    /// painted in it.
    below: Option<u8>,
    floor: u32,
}

impl Order {
    pub fn new(labels: &Labels, regions: &Regions, outlines: &Outlines) -> Order {
        let count = regions.regions.len();
        let alpha = |region: u32| {
            let label = regions.regions[region as usize].label;
            labels.palette[usize::from(label)].0[3]
        };
        let opaque: Vec<bool> = (0..count as u32)
            .map(|region| alpha(region) >= 255.0)
            .collect();
        // Each region's outer outline, its holes, and its thickness.
        let mut outer = vec![usize::MAX; count];
        let mut holes: Vec<(u32, usize)> = Vec::new();
        let mut length = vec![0usize; count];
        for (index, outline) in outlines.outlines.iter().enumerate() {
            length[outline.region as usize] += outline.sides.len();
            if outline.is_hole {
                holes.push((outline.region, index));
            } else {
                outer[outline.region as usize] = index;
            }
        }
        crate::order::sort(&mut holes);
        let holes_of = |region: u32| {
            let start = holes.partition_point(|(owner, _)| *owner < region);
            holes[start..]
                .iter()
                .take_while(move |(owner, _)| *owner == region)
        };
        let neighbours = |outline: usize, found: &mut Vec<u32>| {
            found.clear();
            for side in &outlines.sides[outlines.outlines[outline].sides.clone()] {
                if side.other != OUTSIDE && found.last() != Some(&side.other) {
                    found.push(side.other);
                }
            }
            found.sort_unstable();
            found.dedup();
        };
        let all_opaque = opaque.iter().all(|is_opaque| *is_opaque);
        let background = all_opaque.then(|| border_label(labels, regions));

        let mut depths = vec![u32::MAX; count];
        let mut group_of = vec![0usize; count];
        let mut unpainted: Vec<bool> = opaque
            .iter()
            .enumerate()
            .map(|(region, _)| alpha(region as u32) <= 0.0)
            .collect();
        let mut groups = vec![Group {
            parent: OUTSIDE,
            hole: usize::MAX,
            depth: 0,
            below: background,
            floor: OUTSIDE,
        }];
        let mut group_starts: Vec<Vec<u32>> = vec![border_regions(regions)];
        // Whether something transparent is anywhere inside the hole.
        let mut hole_is_open: Vec<bool> = vec![false; outlines.outlines.len()];
        let mut found = Vec::new();
        let mut members: Vec<std::ops::Range<usize>> = Vec::new();
        let mut order: Vec<u32> = Vec::with_capacity(count);
        let mut next = 0;
        while next < groups.len() {
            let group = groups[next];
            let first = order.len();
            for start in std::mem::take(&mut group_starts[next]) {
                if depths[start as usize] == u32::MAX {
                    depths[start as usize] = group.depth;
                    group_of[start as usize] = next;
                    order.push(start);
                }
            }
            let mut at = first;
            while at < order.len() {
                let region = order[at];
                at += 1;
                neighbours(outer[region as usize], &mut found);
                for other in &found {
                    if *other != group.parent && depths[*other as usize] == u32::MAX {
                        depths[*other as usize] = group.depth;
                        group_of[*other as usize] = next;
                        order.push(*other);
                    }
                }
            }
            members.push(first..order.len());
            for region in order[first..].iter().copied() {
                for (_, hole) in holes_of(region) {
                    neighbours(*hole, &mut found);
                    groups.push(Group {
                        parent: region,
                        hole: *hole,
                        depth: group.depth + 1,
                        below: None,
                        floor: OUTSIDE,
                    });
                    group_starts.push(found.clone());
                }
            }
            next += 1;
        }
        // From the inside out: which holes hold something transparent.
        for (index, group) in groups.iter().enumerate().rev() {
            let mut is_open = false;
            for region in &order[members[index].clone()] {
                is_open |= !opaque[*region as usize]
                    || holes_of(*region).any(|(_, hole)| hole_is_open[*hole]);
            }
            if group.hole != usize::MAX {
                hole_is_open[group.hole] = is_open;
            }
        }
        // From the outside in: what lies below each group, and which
        // regions that already shows.
        let mut floors = vec![OUTSIDE; count];
        let mut filled = vec![false; outlines.outlines.len()];
        for index in 0..groups.len() {
            let group = groups[index];
            let mut below = group.below;
            let mut floor = group.floor;
            if group.parent != OUTSIDE {
                let parent = group.parent as usize;
                let around = groups[group_of[parent]];
                let under_parent = around.below;
                let is_open = hole_is_open[group.hole];
                let shows =
                    |region: &u32| under_parent == Some(regions.regions[*region as usize].label);
                let is_shown = order[members[index].clone()].iter().any(shows);
                if is_open {
                    below = None;
                } else if unpainted[parent] || is_shown {
                    below = under_parent;
                    floor = around.floor;
                } else {
                    filled[group.hole] = true;
                    below = Some(regions.regions[parent].label);
                    floor = group.parent;
                }
            }
            groups[index].below = below;
            groups[index].floor = floor;
            for region in &order[members[index].clone()] {
                floors[*region as usize] = floor;
            }
            if let Some(below) = below {
                for region in &order[members[index].clone()] {
                    if regions.regions[*region as usize].label == below {
                        unpainted[*region as usize] = true;
                    }
                }
            }
        }
        // Thicker below thinner, see-through below opaque.
        let mut painted: Vec<u32> = (0..count as u32)
            .filter(|region| !unpainted[*region as usize])
            .collect();
        crate::order::sort_by_key(&mut painted, |region| {
            let index = *region as usize;
            let area = u64::from(regions.regions[index].area);
            let thickness = (area << 16) / length[index].max(1) as u64;
            (
                depths[index],
                opaque[index],
                std::cmp::Reverse(thickness),
                *region,
            )
        });
        let mut places = vec![NOT_PAINTED; count];
        for (place, region) in painted.iter().enumerate() {
            places[*region as usize] = place as u32 + 1;
        }
        Order {
            places,
            opaque,
            filled,
            floors,
            background,
        }
    }

    /// How `region`'s outline runs along its side with `other`.
    pub fn edge(&self, region: u32, other: u32) -> Edge {
        if other == OUTSIDE {
            return Edge::Border;
        }
        if self.covers(region, other) {
            Edge::Under
        } else {
            Edge::Drawn
        }
    }

    /// Whether `other` is painted over `region` and hides it.
    pub fn covers(&self, region: u32, other: u32) -> bool {
        self.opaque[other as usize] && self.places[other as usize] > self.places[region as usize]
    }
}

/// The colour most of the picture's border has.
fn border_label(labels: &Labels, regions: &Regions) -> u8 {
    let mut counts = [0u32; 256];
    for index in border_pixels(regions) {
        counts[usize::from(labels.labels[index])] += 1;
    }
    let mut best = 0;
    for (label, count) in counts.iter().enumerate() {
        if *count > counts[best] {
            best = label;
        }
    }
    best as u8
}

fn border_pixels(regions: &Regions) -> impl Iterator<Item = usize> {
    let (width, height) = (regions.width, regions.height);
    let last = (height - 1) * width;
    let ends = (0..width).chain(last..last + width);
    let sides = (0..height).flat_map(move |row| [row * width, row * width + width - 1]);
    ends.chain(sides)
}

fn border_regions(regions: &Regions) -> Vec<u32> {
    let mut found: Vec<u32> = Vec::new();
    for index in border_pixels(regions) {
        if found.last() != Some(&regions.of[index]) {
            found.push(regions.of[index]);
        }
    }
    found.sort_unstable();
    found.dedup();
    found
}
