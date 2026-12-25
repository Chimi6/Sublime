//! The paths of a drawing: each area's outline cut where its neighbour
//! changes from one below it to one above, the edges it draws fitted, and
//! those that run under a neighbour led roughly beneath it.

use crate::draw::geom::{Path, Point, Segment, Transform};

use crate::image::tracing::{DEFAULT_CORNERS, DEFAULT_SMOOTHING, TraceOptions};

use super::Layer;
use super::edge::{Crossing, Reader};
use super::fit::{self, End, Fitting};
use super::labels::Labels;
use super::math::{LN_2, LN_6, exponential, size_of};
use super::order::{Edge, NOT_PAINTED, Order};
use super::raster::Raster;
use super::regions::{OUTSIDE, Outline, Outlines, Regions, Side};

pub struct Shapes<'a> {
    pub raster: &'a Raster,
    pub labels: &'a Labels,
    pub regions: &'a Regions,
    pub outlines: &'a Outlines,
    pub order: &'a Order,
    /// For each side, where its edge crosses.
    pub crossings: &'a [Crossing],
}

/// A drawing half made.
pub struct Draft {
    pub layers: Vec<Layer>,
    /// The layers to come: a colour and its regions each.
    schedule: Vec<(u8, Vec<u32>)>,
    /// The next region: its layer in `schedule`, and its place there.
    next: (usize, usize),
    /// The path of the layer under way.
    path: Path,
    /// Every outline to draw, by its region.
    by_region: Vec<(u32, usize)>,
    fitting: Fitting,
    grow: Option<Transform>,
}

impl Shapes<'_> {
    /// Starts a drawing: the picture was `scale` times as large, its
    /// first pixel at `origin`, and is `full` in all.
    pub fn draft(
        &self,
        options: &TraceOptions,
        scale: f64,
        origin: f64,
        full: (u32, u32),
    ) -> Draft {
        let mut layers = Vec::new();
        if let Some(background) = self.order.background {
            let (width, height) = (f64::from(full.0), f64::from(full.1));
            let mut path = Path::default();
            add_polygon(
                &mut path,
                &[
                    Point::new(0.0, 0.0),
                    Point::new(width, 0.0),
                    Point::new(width, height),
                    Point::new(0.0, height),
                ],
            );
            layers.push(Layer {
                color: self.labels.palette[usize::from(background)].plain(),
                path,
            });
        }
        let mut by_region: Vec<(u32, usize)> = self
            .outlines
            .outlines
            .iter()
            .enumerate()
            .filter(|(index, outline)| {
                !self.order.filled[*index]
                    && self.order.places[outline.region as usize] != NOT_PAINTED
            })
            .map(|(index, outline)| (outline.region, index))
            .collect();
        crate::order::sort(&mut by_region);
        let is_moved = scale != 1.0 || origin != 0.0;
        Draft {
            layers,
            schedule: self.schedule(),
            next: (0, 0),
            path: Path::default(),
            by_region,
            fitting: self.fitting(options),
            grow: is_moved.then(|| {
                Transform::scale(scale, scale).then(&Transform::translate(origin, origin))
            }),
        }
    }

    /// Draws some more, about `most` sides of pixels of it. Whether it is
    /// done.
    pub fn advance(&self, draft: &mut Draft, most: usize) -> bool {
        let mut drawn = 0;
        while let Some((label, regions)) = draft.schedule.get(draft.next.0) {
            let Some(region) = regions.get(draft.next.1).copied() else {
                let mut path = std::mem::take(&mut draft.path);
                if let Some(grow) = &draft.grow {
                    let mut grown = Path::default();
                    grown.append(&path, grow);
                    path = grown;
                }
                if !path.is_empty() {
                    draft.layers.push(Layer {
                        color: self.labels.palette[usize::from(*label)].plain(),
                        path,
                    });
                }
                draft.next = (draft.next.0 + 1, 0);
                continue;
            };
            if drawn >= most {
                return false;
            }
            draft.next.1 += 1;
            let first = draft
                .by_region
                .partition_point(|(owner, _)| *owner < region);
            let own = draft.by_region[first..].iter();
            for (_, index) in own.take_while(|(owner, _)| *owner == region) {
                let outline = &self.outlines.outlines[*index];
                drawn += outline.sides.len();
                self.outline(outline, &draft.fitting, &mut draft.path);
            }
        }
        true
    }

    /// The regions of one colour gathered into as few layers as what lies
    /// over what allows.
    fn schedule(&self) -> Vec<(u8, Vec<u32>)> {
        let places = &self.order.places;
        let count = places.len();
        // Each pair a word, the one below above the other: it sorts as the
        // two would.
        let word = |below: u32, above: u32| u64::from(below) << 32 | u64::from(above);
        let mut pairs: Vec<u64> = Vec::new();
        for outline in &self.outlines.outlines {
            let own = outline.region;
            if places[own as usize] == NOT_PAINTED {
                continue;
            }
            for side in &self.outlines.sides[outline.sides.clone()] {
                let other = side.other;
                if other != OUTSIDE
                    && places[other as usize] > places[own as usize]
                    && pairs.last() != Some(&word(own, other))
                {
                    pairs.push(word(own, other));
                }
            }
        }
        for (region, floor) in self.order.floors.iter().enumerate() {
            if *floor != OUTSIDE && places[region] != NOT_PAINTED {
                pairs.push(word(*floor, region as u32));
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        let mut waits = vec![0u32; count];
        for pair in &pairs {
            waits[*pair as u32 as usize] += 1;
        }
        let colors = self.labels.palette.len();
        let mut ready: Vec<Vec<u32>> = vec![Vec::new(); colors];
        let mut left = vec![0usize; colors];
        for region in 0..count as u32 {
            if places[region as usize] == NOT_PAINTED {
                continue;
            }
            let label = usize::from(self.regions.regions[region as usize].label);
            left[label] += 1;
            if waits[region as usize] == 0 {
                ready[label].push(region);
            }
        }
        let mut layers = Vec::new();
        loop {
            // A colour all of whose regions are free to go, else the one
            // with the most that are.
            let chosen = (0..colors)
                .filter(|label| !ready[*label].is_empty())
                .max_by_key(|label| {
                    let is_whole = ready[*label].len() == left[*label];
                    (is_whole, ready[*label].len(), std::cmp::Reverse(*label))
                });
            let Some(label) = chosen else {
                return layers;
            };
            let mut taken = Vec::new();
            while let Some(region) = ready[label].pop() {
                taken.push(region);
                let first = pairs.partition_point(|pair| *pair < word(region, 0));
                for pair in pairs[first..]
                    .iter()
                    .take_while(|pair| **pair >> 32 == u64::from(region))
                {
                    let above = *pair as u32 as usize;
                    waits[above] -= 1;
                    if waits[above] == 0 {
                        let label = usize::from(self.regions.regions[above].label);
                        ready[label].push(above as u32);
                    }
                }
            }
            left[label] -= taken.len();
            taken.sort_unstable();
            layers.push((label as u8, taken));
        }
    }

    /// How closely to fit. Pictures with soft edges say where those run
    /// to a twentieth of a pixel, less finely the more their compression
    /// has left on them; hard edges only to half a pixel.
    fn fitting(&self, options: &TraceOptions) -> Fitting {
        let smoothing = options.smoothing.unwrap_or(DEFAULT_SMOOTHING);
        let corners = options.corners.unwrap_or(DEFAULT_CORNERS);
        // Steps in the edges with and without a half-covered pixel, and
        // how unevenly the points between steps lie.
        let (mut soft, mut hard) = (0u32, 0u32);
        let mut uneven: Vec<f32> = Vec::new();
        for outline in &self.outlines.outlines {
            let sides = &self.outlines.sides[outline.sides.clone()];
            let found = &self.crossings[outline.sides.clone()];
            for (pair, at) in sides.windows(2).zip(0..) {
                if pair[0].heading == pair[1].heading {
                    continue;
                }
                if found[at].is_plain && found[at + 1].is_plain {
                    hard += 1;
                } else {
                    soft += 1;
                }
            }
            for (three, at) in sides.windows(3).zip(0..) {
                let is_level =
                    three[0].heading == three[1].heading && three[1].heading == three[2].heading;
                let [before, own, after] = [at, at + 1, at + 2].map(|at| found[at].shift);
                if is_level && !found[at + 1].is_plain {
                    uneven.push((before + after - 2.0 * own).abs());
                }
            }
        }
        let is_hard = f64::from(soft) < 0.25 * f64::from(hard) && hard > 40;
        let (noise, tolerance): (f64, f64) = if is_hard {
            (0.2, 0.3)
        } else {
            // Of the unevenness of three points the most common part: a
            // corner's is its own.
            let middle = uneven.len() / 2;
            let mut noise = 0.045;
            if uneven.len() > 200 {
                let (_, median, _) = uneven.select_nth_unstable_by(middle, f32::total_cmp);
                noise = (0.6 * f64::from(*median)).clamp(0.045, 0.2);
            }
            (noise, 0.1 + 3.5 * (noise - 0.045))
        };
        // An enlarged picture's edges are as uneven as before, but larger.
        let blur = self.labels.blur.min(4.0);
        let (noise, tolerance) = (noise * blur, tolerance * blur);
        let amount = (f64::from(smoothing) - 50.0) / 50.0;
        let sharpness = (f64::from(corners) - 50.0) / 50.0;
        // What shows at all is relative to the whole picture.
        let size = self.regions.width.max(self.regions.height) as f64;
        Fitting {
            is_hard,
            noise: noise * exponential(LN_2 * amount.max(0.0)),
            tolerance: tolerance * (size / 300.0).clamp(1.0, 2.0) * exponential(LN_6 * amount),
            corner_turn: if corners == 0 {
                std::f64::consts::PI
            } else {
                (28f64 * exponential(-2.0 * LN_2 * sharpness)).to_radians()
            },
            corner_reach: (0.75 + 1.2 * noise) * exponential(LN_2 * sharpness),
        }
    }

    /// Adds one outline to `path`.
    fn outline(&self, outline: &Outline, fitting: &Fitting, path: &mut Path) {
        let loose = (fitting.tolerance - 0.1).clamp(0.0, 1.5) as f32;
        let sides = &self.outlines.sides[outline.sides.clone()];
        let shifts = &self.crossings[outline.sides.clone()];
        let edges: Vec<Edge> = sides
            .iter()
            .map(|side| self.order.edge(outline.region, side.other))
            .collect();
        let count = sides.len();
        let Some(first) =
            (0..count).find(|index| edges[*index] != edges[(index + count - 1) % count])
        else {
            // All of one kind.
            match edges[0] {
                Edge::Drawn => {
                    let (points, joints) = points_along(sides, shifts, fitting.is_hard, true);
                    let (start, pieces) = fit::closed(&points, &joints, fitting);
                    add(path, start, pieces.iter().map(|piece| piece.segment()));
                }
                Edge::Under => {
                    let points = self.beneath(outline.region, sides, shifts, true, loose);
                    add_polygon(path, &points);
                }
                Edge::Border => add_polygon(path, &turns(sides)),
            }
            return;
        };
        // Cut into stretches of one kind, from a cut.
        let around = |index: usize| (first + index) % count;
        let sides: Vec<Side> = (0..count).map(|index| sides[around(index)]).collect();
        let shifts: Vec<Crossing> = (0..count).map(|index| shifts[around(index)]).collect();
        let edges: Vec<Edge> = (0..count).map(|index| edges[around(index)]).collect();
        let mut starts = vec![0];
        starts.extend((1..count).filter(|index| edges[*index] != edges[index - 1]));
        starts.push(count);
        let kinds: Vec<Edge> = starts[..starts.len() - 1]
            .iter()
            .map(|at| edges[*at])
            .collect();
        let mut whole: Vec<Segment> = Vec::new();
        for (index, pair) in starts.windows(2).enumerate() {
            let own = &sides[pair[0]..pair[1]];
            let before = kinds[(index + kinds.len() - 1) % kinds.len()];
            let after = kinds[(index + 1) % kinds.len()];
            match kinds[index] {
                Edge::Drawn => {
                    let own_shifts = &shifts[pair[0]..pair[1]];
                    let (points, joints) = points_along(own, own_shifts, fitting.is_hard, false);
                    let start = self.end(own[0].column, own[0].row, before);
                    let (column, row) = own[own.len() - 1].end();
                    let end = self.end(column, row, after);
                    let (start, pieces) = fit::open(&points, &joints, (start, end), fitting);
                    whole.push(Segment::Line(start));
                    whole.extend(pieces.iter().map(|piece| piece.segment()));
                }
                Edge::Under => {
                    let own_shifts = &shifts[pair[0]..pair[1]];
                    let mut points = self.beneath(outline.region, own, own_shifts, false, loose);
                    // Where the edge drawn goes under: past the corner the
                    // neighbour has there, whose tip may be cut short.
                    let next_start = pair[1] % count;
                    let next_end = starts[(index + 1) % kinds.len() + 1];
                    let earlier = &sides[..pair[0]];
                    let earlier = if earlier.is_empty() {
                        &sides[..]
                    } else {
                        earlier
                    };
                    if before == Edge::Drawn {
                        let corner = (own[0].column, own[0].row);
                        let on = heading_of(last_few(earlier));
                        let point = self.past_corner(outline.region, corner, on, first_few(own));
                        if let Some(point) = point {
                            points.insert(0, point);
                        }
                    }
                    if after == Edge::Drawn {
                        let corner = own[own.len() - 1].end();
                        let on = heading_of(first_few(&sides[next_start..next_end])).scale(-1.0);
                        let point = self.past_corner(outline.region, corner, on, last_few(own));
                        points.extend(point);
                    }
                    if before == Edge::Border {
                        let start = self.on_border(own[0].column, own[0].row, points[0]);
                        points.insert(0, start);
                    }
                    if after == Edge::Border {
                        let (column, row) = own[own.len() - 1].end();
                        let end = self.on_border(column, row, points[points.len() - 1]);
                        points.push(end);
                    }
                    whole.extend(points.into_iter().map(Segment::Line));
                }
                Edge::Border => {
                    // Its ends belong to its neighbours.
                    let corners = turns_inside(own);
                    whole.extend(corners.into_iter().map(Segment::Line));
                }
            }
        }
        let Some(Segment::Line(start)) = whole.first().copied() else {
            return;
        };
        add(path, start, whole.into_iter().skip(1));
    }

    fn end(&self, column: u32, row: u32, beyond: Edge) -> End {
        let near = Point::new(f64::from(column), f64::from(row));
        if beyond != Edge::Border {
            return End::Hidden(near);
        }
        let is_column = column == 0 || column as usize == self.regions.width;
        End::Border {
            is_column,
            at: if is_column { near.x } else { near.y },
            near,
        }
    }

    /// The place on the border nearest a point by the corner at
    /// (`column`, `row`).
    fn on_border(&self, column: u32, row: u32, point: Point) -> Point {
        if column == 0 || column as usize == self.regions.width {
            Point::new(f64::from(column), point.y)
        } else {
            Point::new(point.x, f64::from(row))
        }
    }

    /// A way under the neighbours that cover `region` along `sides`: past
    /// the edge they draw, and not out from under them.
    fn beneath(
        &self,
        region: u32,
        sides: &[Side],
        shifts: &[Crossing],
        closed: bool,
        loose: f32,
    ) -> Vec<Point> {
        let mut points: Vec<Point> = Vec::with_capacity(sides.len());
        let mut least = 3;
        // Deeper where the neighbour's edge ends in a corner: that may be
        // cut a little short.
        let count = sides.len();
        let place = |index: usize| {
            let side = &sides[index];
            let depth = self.depth(region, side);
            let is_near_end = !closed && (index < 4 || index + 4 >= count);
            let past = match depth {
                0 | 1 => 0.4,
                2 => 0.7,
                _ if is_near_end => 2.0,
                _ => 1.1,
            };
            let most = f32::from(depth.max(1)) - 0.3;
            // And past what the neighbour's own fit may leave of it.
            let past = past + loose;
            let shift = (shifts[index].shift + past).clamp(0.3, most);
            (Reader::point(side, shift), depth)
        };
        let mut chosen = squarely(sides, closed);
        if !closed {
            chosen.insert(0, 0);
            chosen.push(count - 1);
            chosen.dedup();
        }
        for index in chosen {
            let (point, depth) = place(index);
            least = least.min(depth);
            points.push(point);
        }
        let off = if least >= 3 {
            0.5 + 0.6 * f64::from(loose)
        } else {
            0.25
        };
        simplified(&points, off)
    }

    /// A point under the neighbour that covers `region` along `hidden`,
    /// inside the corner it has at `corner`, where the edge `region` draws
    /// goes `on` under it; none where the neighbour is too thin.
    fn past_corner(
        &self,
        region: u32,
        corner: (u32, u32),
        on: Point,
        hidden: &[Side],
    ) -> Option<Point> {
        let along = heading_of(hidden);
        let out = Point::new(along.y, -along.x);
        let way = on.plus(out);
        let length = size_of(way);
        if length < 0.3 {
            return None;
        }
        let corner = Point::new(f64::from(corner.0), f64::from(corner.1));
        let at = |distance: f64| corner.plus(way.scale(distance / length));
        let is_covered = |point: Point| {
            let other = self
                .regions
                .at(point.x.floor() as i32, point.y.floor() as i32);
            other != OUTSIDE && other != region && self.order.covers(region, other)
        };
        let deep = [0.8, 1.6, 2.4, 3.2].map(at);
        deep.into_iter().all(is_covered).then(|| at(2.6))
    }

    /// How many pixels in a row outward from `side` are painted over
    /// `region`, as far as matters.
    fn depth(&self, region: u32, side: &Side) -> u8 {
        let out = side.heading.left().step();
        let (inner_column, inner_row) = side.heading.inner();
        let column = side.column as i32 + inner_column;
        let row = side.row as i32 + inner_row;
        for step in 1..=3 {
            let other = self.regions.at(column + out.0 * step, row + out.1 * step);
            if other == OUTSIDE || !self.order.covers(region, other) {
                return (step - 1) as u8;
            }
        }
        3
    }
}

fn add(path: &mut Path, start: Point, segments: impl Iterator<Item = Segment>) {
    path.move_to(start);
    path.segments.extend(segments);
    path.close();
}

fn add_polygon(path: &mut Path, points: &[Point]) {
    if let Some((start, rest)) = points.split_first() {
        add(path, *start, rest.iter().map(|point| Segment::Line(*point)));
    }
}

/// The sides that say which way an edge goes at its end.
const FEW: usize = 4;

fn first_few(sides: &[Side]) -> &[Side] {
    &sides[..sides.len().min(FEW)]
}

fn last_few(sides: &[Side]) -> &[Side] {
    &sides[sides.len().saturating_sub(FEW)..]
}

/// The way some sides lead, from the first to the last, of length one.
fn heading_of(sides: &[Side]) -> Point {
    let mut whole = Point::default();
    for side in sides {
        let (across, down) = side.heading.step();
        whole = whole.plus(Point::new(f64::from(across), f64::from(down)));
    }
    let length = size_of(whole);
    if length > 0.0 {
        whole.scale(1.0 / length)
    } else {
        whole
    }
}

/// The corners a run of sides turns at, the first among them.
fn turns(sides: &[Side]) -> Vec<Point> {
    let mut points = Vec::new();
    let mut before = sides[sides.len() - 1].heading;
    for side in sides {
        if side.heading != before {
            points.push(Point::new(f64::from(side.column), f64::from(side.row)));
        }
        before = side.heading;
    }
    points
}

fn turns_inside(sides: &[Side]) -> Vec<Point> {
    let mut points = Vec::new();
    for pair in sides.windows(2) {
        if pair[0].heading != pair[1].heading {
            points.push(Point::new(
                f64::from(pair[1].column),
                f64::from(pair[1].row),
            ));
        }
    }
    points
}

/// The points an edge is known by: one for each side it crosses squarely
/// enough; and of each whether the shape beyond is another at the next.
fn points_along(
    sides: &[Side],
    shifts: &[Crossing],
    is_hard: bool,
    closed: bool,
) -> (Vec<Point>, Vec<bool>) {
    if is_hard {
        let points = stair_points(sides, closed);
        if points.len() >= 4 {
            let joints = vec![false; points.len()];
            return (points, joints);
        }
    }
    let mut chosen = squarely(sides, closed);
    if chosen.len() < 3 {
        chosen = (0..sides.len()).collect();
    }
    let mut points: Vec<Point> = Vec::with_capacity(chosen.len());
    let mut beyond: Vec<u32> = Vec::with_capacity(chosen.len());
    let mut last: Option<&Side> = None;
    let mut is_dropped = false;
    for index in chosen {
        let side = &sides[index];
        let point = Reader::point(side, shifts[index].shift);
        // Where an edge turns, the points of the sides it steps by come
        // out of turn.
        if let (Some(before), Some(last)) = (points.last(), last)
            && last.heading != side.heading
        {
            let (across, down) = side.heading.step();
            let (last_across, last_down) = last.heading.step();
            let way = Point::new(f64::from(across + last_across), f64::from(down + last_down));
            if point.minus(*before).dot(way) < 0.3 && !is_dropped {
                is_dropped = true;
                continue;
            }
        }
        points.push(point);
        beyond.push(side.other);
        last = Some(side);
        is_dropped = false;
    }
    let after = |index: usize| beyond[(index + 1) % beyond.len()];
    let is_joint = |index: usize| beyond[index] != after(index);
    let joints = (0..beyond.len()).map(is_joint).collect();
    (points, joints)
}

/// The points of an edge that follows whole pixels, a stair: the middle
/// of each long step, which the edge the stair stands for passes nearest,
/// and the whole of a side that ends at a corner.
fn stair_points(sides: &[Side], closed: bool) -> Vec<Point> {
    let steps: Vec<&[Side]> = sides
        .chunk_by(|left, right| left.heading == right.heading)
        .collect();
    let count = steps.len();
    let at = |index: usize, away: isize| {
        let place = index as isize + away;
        if closed {
            return Some(steps[place.rem_euclid(count as isize) as usize]);
        }
        usize::try_from(place)
            .ok()
            .and_then(|place| steps.get(place).copied())
    };
    let mut points = Vec::with_capacity(sides.len());
    for (index, step) in steps.iter().enumerate() {
        let length = step.len();
        // Whether the stair goes on past an end: one pixel up, and on.
        let goes_on = |way: isize| {
            let (Some(next), Some(beyond)) = (at(index, way), at(index, 2 * way)) else {
                return false;
            };
            beyond[0].heading == step[0].heading && (next.len() == 1 || length == 1)
        };
        let (before, after) = (goes_on(-1), goes_on(1));
        let is_riser = |way: isize| at(index, way).is_some_and(|next| next.len() > 1);
        if length == 1 && before && after && (is_riser(-1) || is_riser(1)) {
            continue;
        }
        let half = length / 2;
        let chosen = match (before, after) {
            (true, true) => half..half,
            (true, false) => half..length,
            (false, true) => 0..length - half,
            (false, false) => 0..length,
        };
        if chosen.is_empty() {
            let (first, last) = (&step[0], &step[length - 1]);
            let start = Reader::point(first, 0.0);
            points.push(start.lerp(Reader::point(last, 0.0), 0.5));
        }
        points.extend(step[chosen].iter().map(|side| Reader::point(side, 0.0)));
    }
    points
}

/// The sides an edge runs along rather than steps by: one that it only
/// steps by says little of where it is.
fn squarely(sides: &[Side], closed: bool) -> Vec<usize> {
    const AHEAD: usize = 3;
    let count = sides.len();
    let corner = |index: isize| {
        let place = if closed {
            index.rem_euclid(count as isize) as usize
        } else {
            index.clamp(0, count as isize) as usize
        };
        let (column, row) = if place == count {
            sides[count - 1].end()
        } else {
            (sides[place].column, sides[place].row)
        };
        (column as i32, row as i32)
    };
    let is_square = |index: &usize| {
        let at = *index as isize;
        let before = corner(at + 1 - AHEAD as isize);
        let after = corner(at + AHEAD as isize);
        let across = (after.0 - before.0).abs();
        let down = (after.1 - before.1).abs();
        if sides[*index].is_horizontal() {
            across >= down
        } else {
            down > across
        }
    };
    (0..count).filter(is_square).collect()
}

/// A run of points with those left out that lie within `off` of the lines
/// between the rest (Douglas and Peucker).
fn simplified(points: &[Point], off: f64) -> Vec<Point> {
    let count = points.len();
    if count < 3 {
        return points.to_vec();
    }
    // In pieces, so that no shape of edge takes the square of its length.
    const PIECE: usize = 512;
    let mut kept = vec![false; count];
    let mut stretches = Vec::new();
    for first in (0..count - 1).step_by(PIECE) {
        kept[first] = true;
        stretches.push((first, (first + PIECE).min(count - 1)));
    }
    kept[count - 1] = true;
    while let Some((first, last)) = stretches.pop() {
        if last - first < 2 {
            continue;
        }
        let whole = points[last].minus(points[first]);
        let length = size_of(whole);
        let mut farthest = (first, off);
        for index in first + 1..last {
            let step = points[index].minus(points[first]);
            let distance = if length > 1e-9 {
                (whole.cross(step) / length).abs()
            } else {
                size_of(step)
            };
            if distance > farthest.1 {
                farthest = (index, distance);
            }
        }
        if farthest.0 != first {
            kept[farthest.0] = true;
            stretches.push((first, farthest.0));
            stretches.push((farthest.0, last));
        }
    }
    let mut left = Vec::new();
    for (point, is_kept) in points.iter().zip(kept) {
        if is_kept {
            left.push(*point);
        }
    }
    left
}

/// Where the edge crosses along every side of what is painted.
pub fn crossings(
    raster: &Raster,
    labels: &Labels,
    outlines: &Outlines,
    order: &Order,
) -> Vec<Crossing> {
    let reader = Reader { raster, labels };
    let plain = Crossing {
        shift: 0.0,
        is_plain: true,
    };
    let mut crossings = vec![plain; outlines.sides.len()];
    for (index, outline) in outlines.outlines.iter().enumerate() {
        let is_drawn = !order.filled[index] && order.places[outline.region as usize] != NOT_PAINTED;
        if !is_drawn {
            continue;
        }
        for at in outline.sides.clone() {
            crossings[at] = reader.crossing(&outlines.sides[at]);
        }
    }
    crossings
}
