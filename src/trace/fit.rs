//! Lines and curves through the points of an edge: corners found where
//! two straight stretches meet, lines where it is straight, and between
//! them as few cubic curves as pass near enough to every point, joined
//! smoothly.

use crate::draw::geom::{Point, Segment};
use crate::order;

use super::math::{self, size_of};

/// How closely the fit keeps to the points, in pixels.
#[derive(Debug, Clone, Copy)]
pub struct Fitting {
    /// Whether the edges follow whole pixels.
    pub is_hard: bool,
    /// How far the points themselves are off: small where the edge was
    /// read from half-covered pixels, half a pixel where it follows whole
    /// ones.
    pub noise: f64,
    /// The farthest a curve passes from a point.
    pub tolerance: f64,
    /// The least turn that is a corner, in radians.
    pub corner_turn: f64,
    /// The farthest a corner may lie outside the points: how round a
    /// corner still counts as one.
    pub corner_reach: f64,
}

/// Sums over the points up to each, for a line through any stretch.
struct Sums {
    /// Of x, y, xx, xy, yy.
    totals: Vec<[f64; 5]>,
}

/// The line nearest to some points.
#[derive(Debug, Clone, Copy)]
struct Line {
    middle: Point,
    /// Of length one, from the first point towards the last.
    direction: Point,
    /// The points' mean distance from it (the root of the mean square).
    off: f64,
}

impl Sums {
    fn new(points: &[Point]) -> Sums {
        let mut totals = Vec::with_capacity(points.len() + 1);
        let mut total = [0.0; 5];
        totals.push(total);
        for point in points {
            let parts = [
                point.x,
                point.y,
                point.x * point.x,
                point.x * point.y,
                point.y * point.y,
            ];
            for (sum, part) in total.iter_mut().zip(parts) {
                *sum += part;
            }
            totals.push(total);
        }
        Sums { totals }
    }

    /// The line through points `first..last` of `points`; two at least.
    fn line(&self, points: &[Point], first: usize, last: usize) -> Line {
        let count = (last - first) as f64;
        let mut sums = self.totals[last];
        for (sum, before) in sums.iter_mut().zip(self.totals[first]) {
            *sum = (*sum - before) / count;
        }
        let [x, y, xx, xy, yy] = sums;
        let (across, both, down) = (xx - x * x, xy - x * y, yy - y * y);
        let half_trace = (across + down) / 2.0;
        let spread = size_of(Point::new((across - down) / 2.0, both));
        // The two forms of the direction, whichever is not near zero.
        let mut direction = if across > down {
            Point::new((across - down) / 2.0 + spread, both)
        } else {
            Point::new(both, (down - across) / 2.0 + spread)
        };
        let along = points[last - 1].minus(points[first]);
        if direction.dot(along) < 0.0 {
            direction = direction.scale(-1.0);
        }
        Line {
            middle: Point::new(x, y),
            direction: unit(direction, along),
            off: (half_trace - spread).max(0.0).sqrt(),
        }
    }
}

/// A vector made one long; `instead`, or east, when it has no length.
fn unit(vector: Point, instead: Point) -> Point {
    for candidate in [vector, instead] {
        let length = size_of(candidate);
        if length > 1e-9 {
            return candidate.scale(1.0 / length);
        }
    }
    Point::new(1.0, 0.0)
}

impl Line {
    /// Level or upright, when over `length` it is so but for the noise.
    fn leveled(mut self, length: f64, fitting: &Fitting) -> Line {
        let most = (1.5 * fitting.noise).min(0.3) / length.max(1.0);
        if self.direction.y.abs() < most {
            self.direction = Point::new(self.direction.x.signum(), 0.0);
        } else if self.direction.x.abs() < most {
            self.direction = Point::new(0.0, self.direction.y.signum());
        }
        self
    }

    fn distance(&self, point: Point) -> f64 {
        self.direction.cross(point.minus(self.middle)).abs()
    }

    fn along(&self, point: Point) -> f64 {
        self.direction.dot(point.minus(self.middle))
    }

    fn at(&self, along: f64) -> Point {
        self.middle.plus(self.direction.scale(along))
    }

    /// Where it meets another; nowhere when they run almost alike.
    fn meets(&self, other: &Line) -> Option<Point> {
        let turn = self.direction.cross(other.direction);
        if turn.abs() < 0.05 {
            return None;
        }
        let along = other.middle.minus(self.middle).cross(other.direction) / turn;
        Some(self.at(along))
    }
}

/// The turn from one direction to another, in radians.
fn turn(from: Point, to: Point) -> f64 {
    math::angle(from.cross(to), from.dot(to))
}

/// A corner: it lies after point `after`, at `place`.
#[derive(Debug, Clone, Copy)]
struct Corner {
    after: usize,
    place: Point,
    strength: f64,
    /// How near it the points are read from pixels both its sides cross,
    /// and say little.
    clear: f64,
    /// The points it was told from, which lie on straight stretches and
    /// so have no other corner among them.
    window: (usize, usize),
    /// One of the two at a thin line's end.
    is_cap: bool,
}

/// The windows a corner is looked for with: how many points each side,
/// how many next to it are passed over (the pixel a corner is in is
/// covered by both its sides), and how much sharper than asked the turn
/// must be, the fewer the points the more.
const WINDOWS: [(usize, usize, f64); 6] = [
    (8, 1, 1.0),
    (6, 2, 1.3),
    (5, 1, 1.15),
    (3, 1, 1.5),
    (3, 0, 1.6),
    (2, 0, 2.8),
];

/// How near a square corner the points are off.
const CLEAR: f64 = 0.9;

/// The widest line whose end is taken to be cut square: a round end of
/// one so thin cannot be told from it.
const THIN: f64 = 2.3;

/// The two corners of a thin line's end after point `after`, when there
/// is one: two straight stretches side by side, back to back.
fn cap(points: &[Point], sums: &Sums, after: usize, straight: f64) -> Option<[Corner; 2]> {
    const COUNT: usize = 3;
    let start = (after + 1).checked_sub(COUNT)?;
    for between in 0..=2 {
        let next = after + 1 + between;
        if next + COUNT > points.len() {
            return None;
        }
        let before = sums.line(points, start, after + 1);
        let beyond = sums.line(points, next, next + COUNT);
        if before.off > straight || beyond.off > straight {
            continue;
        }
        let is_back = turn(before.direction, beyond.direction).abs() > 2.6;
        let width = before
            .direction
            .cross(beyond.middle.minus(before.middle))
            .abs();
        if !is_back || !(0.2..=THIN).contains(&width) {
            continue;
        }
        let way = unit(before.direction.minus(beyond.direction), before.direction);
        // The end is as far as the points between reach, else the last of
        // the two sides.
        let run = &points[after..=next];
        let far = |point: &Point| way.dot(*point);
        let mut reach = far(&points[after]).max(far(&points[next]));
        for point in run {
            reach = reach.max(far(point));
        }
        let sides_end = far(&points[after]).min(far(&points[next]));
        if reach - sides_end > 2.0 {
            continue;
        }
        let ended = |line: &Line| {
            let along = way.dot(line.direction);
            line.at((reach - way.dot(line.middle)) / along)
        };
        let corner = |after: usize, place: Point| Corner {
            after,
            place,
            strength: 10.0,
            clear: CLEAR,
            window: (after, after + 1),
            is_cap: true,
        };
        return Some([
            corner(after, ended(&before)),
            corner(after + between, ended(&beyond)),
        ]);
    }
    None
}

/// How much less straight an edge may be, and how much farther out its
/// corner, where the shape beyond it changes: the pixels there mix three
/// colours, and say less of any two.
const LAXER: f64 = 6.0;
const JOINT_CLEAR: f64 = 2.6;

/// Finds the corners among points; a closed run's points come round
/// again, `padding` of them at each end.
fn corners(
    points: &[Point],
    joints: &[bool],
    fitting: &Fitting,
    inner: std::ops::Range<usize>,
) -> Vec<Corner> {
    let sums = Sums::new(points);
    let mut found: Vec<Corner> = Vec::new();
    if fitting.corner_turn >= std::f64::consts::PI {
        return found;
    }
    let straight = 1.6 * fitting.noise + 0.02;
    let is_joint = |after: usize| {
        let near = after.saturating_sub(2)..(after + 3).min(joints.len());
        joints[near].iter().any(|is_joint| *is_joint)
    };
    let mut capped = 0;
    for after in inner {
        if after >= capped
            && let Some(pair) = cap(points, &sums, after, straight)
        {
            capped = after + 4;
            found.extend(pair);
            continue;
        }
        let laxer = if is_joint(after) { LAXER } else { 1.0 };
        for (count, skip, strictness) in WINDOWS {
            let first = (after + 1).checked_sub(skip + count);
            let last = after + 1 + skip + count;
            let (Some(first), true) = (first, last <= points.len()) else {
                continue;
            };
            let before = sums.line(points, first, first + count);
            let beyond = sums.line(points, last - count, last);
            if before.off.max(beyond.off) > straight * laxer {
                continue;
            }
            let whole = turn(before.direction, beyond.direction);
            // What a curve would turn anyway, from how the stretches turn
            // within themselves.
            let mut own = 0.0;
            if count >= 3 {
                let half = (count / 2).max(2);
                let bend = |start: usize| {
                    let near = sums.line(points, start, start + half);
                    let far = sums.line(points, start + count - half, start + count);
                    turn(near.direction, far.direction) / (count - half).max(1) as f64
                };
                let reach = (count + 2 * skip) as f64;
                // The more curved side: a round corner may lie wholly on it.
                let way = whole.signum();
                own = (bend(first) * way).max(bend(last - count) * way) * way * reach;
            }
            let sharp = whole.abs() - (own * whole.signum()).max(0.0);
            if sharp < fitting.corner_turn * strictness || sharp < 0.5 * whole.abs() {
                continue;
            }
            // Two points say nothing of a tip, nor where three colours mix.
            if count == 2 && (whole.abs() > 2.1 || laxer > 1.0) {
                continue;
            }
            let Some(place) = before.meets(&beyond) else {
                continue;
            };
            let past_first = before.along(place) - before.along(points[first + count - 1]);
            let past_last = beyond.along(points[last - count]) - beyond.along(place);
            // A sharp tip is cut off sooner: it is thinner than a pixel
            // for longer.
            let tip = 1.0 + 3.0 * (whole.abs() / std::f64::consts::FRAC_PI_2 - 1.0).max(0.0);
            let most = (skip as f64 * 1.5 + 1.2) * tip;
            let least = if laxer > 1.0 { -2.6 } else { -0.6 };
            let is_between =
                (least..=most).contains(&past_first) && (least..=most).contains(&past_last);
            if !is_between {
                continue;
            }
            let reach = distance_to_run(place, &points[first + count - 1..=last - count]);
            if reach > fitting.corner_reach * tip * laxer.sqrt() {
                continue;
            }
            // Longer windows are surer, straighter ones more so.
            // How far from the tip the shape is a pixel and a half wide,
            // from the tangent of half its angle.
            let (cross, dot) = (
                before.direction.cross(beyond.direction).abs(),
                before.direction.dot(beyond.direction),
            );
            let half_tangent = (1.0 + dot) / cross.max(1e-6);
            let least = if laxer > 1.0 { JOINT_CLEAR } else { CLEAR };
            let clear = (0.75 / half_tangent.max(0.05)).clamp(least, 5.0);
            let bent = before.off + beyond.off;
            let strength = sharp * (1.0 + 0.05 * count as f64) - 0.3 * reach - 2.0 * bent;
            found.push(Corner {
                after,
                place,
                strength,
                clear,
                window: (first, last),
                is_cap: false,
            });
        }
    }
    found
}

/// How far a point is from a run of lines.
fn distance_to_run(point: Point, run: &[Point]) -> f64 {
    let mut least = f64::MAX;
    for pair in run.windows(2) {
        let whole = pair[1].minus(pair[0]);
        let square = whole.dot(whole);
        let along = if square > 0.0 {
            (point.minus(pair[0]).dot(whole) / square).clamp(0.0, 1.0)
        } else {
            0.0
        };
        least = least.min(size_of(point.minus(pair[0].lerp(pair[1], along))));
    }
    if let [only] = run {
        least = size_of(point.minus(*only));
    }
    least
}

/// Keeps the strongest corners, and of the rest those told from points
/// without a kept one among them. A closed run is `count` points round.
fn sharpest(mut found: Vec<Corner>, count: usize, closed: bool) -> Vec<Corner> {
    order::sort_by(&mut found, |left, right| {
        right.strength.total_cmp(&left.strength)
    });
    // A window is some twenty points: looked through, where the corners
    // kept would be as many as the edge is long.
    let mut taken = vec![false; count + 1];
    let place = |after: usize| {
        if closed {
            after % count
        } else {
            after.min(count)
        }
    };
    let mut kept: Vec<Corner> = Vec::new();
    for corner in found {
        let (first, last) = corner.window;
        let holds_one = (first..last.saturating_sub(1)).any(|after| taken[place(after)]);
        // The two at a line's end may lie between the same two points.
        if holds_one && !corner.is_cap {
            continue;
        }
        taken[place(corner.after)] = true;
        kept.push(corner);
    }
    kept
}

/// A place on the edge two pieces join at.
#[derive(Debug, Clone, Copy)]
struct Knot {
    place: Point,
    /// The way the edge runs through it; none at a corner.
    direction: Option<Point>,
}

/// One piece of an edge.
#[derive(Debug, Clone, Copy)]
pub enum Piece {
    Line(Point),
    Curve(Point, Point, Point),
}

impl Piece {
    pub fn end(&self) -> Point {
        match self {
            Piece::Line(end) | Piece::Curve(_, _, end) => *end,
        }
    }

    pub fn segment(&self) -> Segment {
        match *self {
            Piece::Line(end) => Segment::Line(end),
            Piece::Curve(first, second, end) => Segment::Cubic(first, second, end),
        }
    }
}

/// How an open run of points ends.
#[derive(Debug, Clone, Copy)]
pub enum End {
    /// On the picture's border: a column (true) or a row, and its place.
    Border {
        is_column: bool,
        at: f64,
        near: Point,
    },
    /// It passes under another shape at about this place.
    Hidden(Point),
}

/// Lines and curves through an edge's points: where it starts, and its
/// pieces. A closed one ends where it starts. `joints` says of each point
/// whether what lies beyond the edge is another shape at the next.
pub fn closed(points: &[Point], joints: &[bool], fitting: &Fitting) -> (Point, Vec<Piece>) {
    let count = points.len();
    if count < 4 {
        return polygon(points);
    }
    let padding = 12;
    let around = |index: usize| (index + count * padding - padding) % count;
    let round: Vec<Point> = (0..count + 2 * padding)
        .map(|index| points[around(index)])
        .collect();
    let round_joints: Vec<bool> = (0..count + 2 * padding)
        .map(|index| joints[around(index)])
        .collect();
    let found = corners(&round, &round_joints, fitting, padding..count + padding);
    let mut found = sharpest(found, count, true);
    for corner in &mut found {
        corner.after = (corner.after - padding) % count;
    }
    order::sort_by_key(&mut found, |corner| corner.after);
    let Some(first) = found.first().copied() else {
        return smooth_loop(points, fitting);
    };
    // Round once from the first corner.
    let start = (first.after + 1) % count;
    let turned: Vec<Point> = (0..count)
        .map(|index| points[(start + index) % count])
        .collect();
    let mut knots = vec![(0, first.place, first.clear)];
    for corner in &found[1..] {
        knots.push((corner.after - first.after, corner.place, corner.clear));
    }
    knots.push((count, first.place, first.clear));
    let mut pieces = between_corners(&turned, &knots, true, fitting);
    let start = pieces.last().map_or(first.place, Piece::end);
    if pieces.len() < 2 {
        return smooth_loop(points, fitting);
    }
    tidy(start, &mut pieces);
    (start, pieces)
}

/// `closed`, for an edge with two ends.
pub fn open(
    points: &[Point],
    joints: &[bool],
    ends: (End, End),
    fitting: &Fitting,
) -> (Point, Vec<Piece>) {
    let near = |end: End| match end {
        End::Border { near, .. } | End::Hidden(near) => near,
    };
    // The points beside an end are read from pixels of a third colour.
    let mut first = 0;
    let mut last = points.len();
    let is_near = |point: Point, end: End| matches!(end, End::Hidden(place) if size_of(point.minus(place)) < 1.3);
    while last - first > 3 && is_near(points[first], ends.0) {
        first += 1;
    }
    while last - first > 3 && is_near(points[last - 1], ends.1) {
        last -= 1;
    }
    let points = &points[first..last];
    let joints = &joints[first..last];
    if points.len() < 2 {
        return (near(ends.0), vec![Piece::Line(near(ends.1))]);
    }
    let sums = Sums::new(points);
    let count = points.len();
    let window = count.min(5);
    let start = reach_end(&sums.line(points, 0, window), ends.0, -1.0);
    let end = reach_end(&sums.line(points, count - window, count), ends.1, 1.0);
    let mut found = sharpest(corners(points, joints, fitting, 0..count - 1), count, false);
    order::sort_by_key(&mut found, |corner| corner.after);
    let mut knots = vec![(0, start, CLEAR)];
    for corner in found {
        knots.push((corner.after + 1, corner.place, corner.clear));
    }
    knots.push((count, end, CLEAR));
    let mut pieces = between_corners(points, &knots, false, fitting);
    tidy(start, &mut pieces);
    (start, pieces)
}

/// Where a line that ends an edge meets its end; `way` is 1 onward along
/// the line and -1 back.
fn reach_end(line: &Line, end: End, way: f64) -> Point {
    match end {
        End::Border {
            is_column,
            at,
            near,
        } => {
            let (place, step) = if is_column {
                (line.middle.x, line.direction.x)
            } else {
                (line.middle.y, line.direction.y)
            };
            let mut found = near;
            if step.abs() > 0.2 {
                found = line.at((at - place) / step);
            }
            if size_of(found.minus(near)) > 2.0 {
                found = near;
            }
            if is_column {
                Point::new(at, found.y)
            } else {
                Point::new(found.x, at)
            }
        }
        End::Hidden(near) => {
            // On past where the other shape's own corner may be cut short.
            let found = line.at(line.along(near) + 1.3 * way);
            if size_of(found.minus(near)) > 2.6 {
                near
            } else {
                found
            }
        }
    }
}

fn polygon(points: &[Point]) -> (Point, Vec<Piece>) {
    let Some(start) = points.first() else {
        return (Point::default(), Vec::new());
    };
    let mut pieces: Vec<Piece> = points[1..]
        .iter()
        .map(|point| Piece::Line(*point))
        .collect();
    pieces.push(Piece::Line(*start));
    (*start, pieces)
}

/// The pieces between corners: each a corner before the point of its
/// index, its place, and how near it the points say little; the first and
/// the last are the ends of the run.
fn between_corners(
    points: &[Point],
    knots: &[(usize, Point, f64)],
    closed: bool,
    fitting: &Fitting,
) -> Vec<Piece> {
    let sums = Sums::new(points);
    // Which stretches are plain lines, and the lines.
    let lines: Vec<Option<Line>> = knots
        .windows(2)
        .map(|pair| {
            let inside = clear_of(points, pair[0], pair[1]);
            straight(points, &sums, inside, (pair[0].1, pair[1].1), fitting)
        })
        .collect();
    // A corner between two lines is where they meet.
    let mut places: Vec<Point> = knots.iter().map(|(_, place, _)| *place).collect();
    let last = places.len() - 1;
    let mut meet = |before: usize, after: usize, at: &[usize]| {
        let (Some(before), Some(after)) = (&lines[before], &lines[after]) else {
            return;
        };
        if let Some(place) = before.meets(after)
            && size_of(place.minus(places[at[0]])) < 1.0
        {
            for index in at {
                places[*index] = place;
            }
        }
    };
    for index in 1..last {
        meet(index - 1, index, &[index]);
    }
    if closed && last > 1 {
        meet(last - 1, 0, &[0, last]);
    }
    let mut pieces = Vec::new();
    for (index, pair) in knots.windows(2).enumerate() {
        let (start, end) = (places[index], places[index + 1]);
        if lines[index].is_some() {
            pieces.push(Piece::Line(end));
            continue;
        }
        let inside = clear_of(points, pair[0], pair[1]);
        let ends = (
            Knot {
                place: start,
                direction: None,
            },
            Knot {
                place: end,
                direction: None,
            },
        );
        let points = &points[inside];
        smooth(
            points,
            ends,
            &straight_runs(points, fitting),
            fitting,
            &mut pieces,
        );
    }
    pieces
}

/// The points between two corners but those right beside either, which
/// lie inside it.
fn clear_of(
    points: &[Point],
    start: (usize, Point, f64),
    end: (usize, Point, f64),
) -> std::ops::Range<usize> {
    let (mut first, mut last) = (start.0, end.0);
    while last - first > 2 && size_of(points[first].minus(start.1)) < start.2 {
        first += 1;
    }
    while last - first > 2 && size_of(points[last - 1].minus(end.1)) < end.2 {
        last -= 1;
    }
    first..last
}

/// The line a stretch between two corners is, if it is one.
fn straight(
    points: &[Point],
    sums: &Sums,
    inside: std::ops::Range<usize>,
    ends: (Point, Point),
    fitting: &Fitting,
) -> Option<Line> {
    // Inside a corner the two sides share more pixels the sharper it is:
    // a few points at each end may be off.
    (0..=3).find_map(|passed| {
        let (first, last) = (inside.start + passed, inside.end.saturating_sub(passed));
        let is_enough = passed == 0 || last >= first + 5;
        let stretch = if is_enough { first..last } else { return None };
        let line = line_of(points, sums, stretch, ends, fitting)?;
        let most = 5.0 * limit_of(fitting);
        let mut beside = points[inside.start..first]
            .iter()
            .chain(&points[last..inside.end]);
        beside
            .all(|point| line.distance(*point) <= most)
            .then_some(line)
    })
}

/// How far a line passes from its points at most.
fn limit_of(fitting: &Fitting) -> f64 {
    fitting.tolerance.max(2.2 * fitting.noise)
}

/// The line through a stretch of points between two corners, if they lie
/// on one.
fn line_of(
    points: &[Point],
    sums: &Sums,
    inside: std::ops::Range<usize>,
    ends: (Point, Point),
    fitting: &Fitting,
) -> Option<Line> {
    let (start, end) = ends;
    let (first, last) = (inside.start, inside.end);
    let chord = Line {
        middle: start,
        direction: unit(end.minus(start), Point::new(1.0, 0.0)),
        off: 0.0,
    };
    let line = if last - first < 3 {
        chord
    } else {
        sums.line(points, first, last)
    };
    let limit = limit_of(fitting);
    let inside = &points[first..last];
    let is_near = inside.iter().all(|point| line.distance(*point) <= limit);
    if !is_near
        || line.distance(start) > 2.0 * limit + 0.3
        || line.distance(end) > 2.0 * limit + 0.3
    {
        return None;
    }
    if last - first >= 6 {
        // A shallow bow lies to one side in the middle and to the other
        // at the ends.
        let third = (last - first) / 3;
        let middle = sums.line(points, first + third, last - third);
        let bow = line.direction.cross(middle.middle.minus(line.middle));
        if bow.abs() > 0.4 * limit.min(3.0 * fitting.noise) {
            return None;
        }
    }
    Some(line.leveled(size_of(end.minus(start)), fitting))
}

/// Curves (and lines, where it runs straight for long) through points
/// without a corner, between two knots.
fn smooth(
    points: &[Point],
    ends: (Knot, Knot),
    runs: &[Run],
    fitting: &Fitting,
    pieces: &mut Vec<Piece>,
) {
    let mut from = ends.0;
    let mut before: Option<&Run> = None;
    for run in runs.iter().map(Some).chain([None]) {
        let first = before.map_or(0, |run| run.last);
        let last = run.map_or(points.len(), |run| run.first);
        // At a corner a straight stretch runs right up to it.
        let is_at_start = run.is_some_and(|run| run.first == 0) && from.direction.is_none();
        if !is_at_start {
            let is_done = run.is_none() && last == first && ends.1.direction.is_none();
            if is_done {
                if let Some(Piece::Line(end)) = pieces.last_mut() {
                    *end = ends.1.place;
                }
                return;
            }
            let found = eased(points, first..last, (before, run), fitting);
            if let Some((leave, piece)) = found {
                if let Some(Piece::Line(end)) = pieces.last_mut() {
                    *end = leave;
                }
                from.place = piece.end();
                pieces.push(piece);
            } else {
                let to = run.map_or(ends.1, |run| run.knot(points, run.first));
                curves(&points[first..last], (from, to), fitting, pieces);
                from = to;
            }
        }
        if let Some(run) = run {
            from = run.knot(points, run.last - 1);
            pieces.push(Piece::Line(from.place));
        }
        before = run;
    }
}

/// One curve from one straight stretch into the next, each let go of a
/// little sooner or later than where it stops being straight: where the
/// curve fits best. The place it leaves the first at, and the curve.
fn eased(
    points: &[Point],
    between: std::ops::Range<usize>,
    runs: (Option<&Run>, Option<&Run>),
    fitting: &Fitting,
) -> Option<(Point, Piece)> {
    let (Some(before), Some(after)) = runs else {
        return None;
    };
    let count = between.len();
    if count < 3 || turn(before.line.direction, after.line.direction).abs() < 0.05 {
        return None;
    }
    let fit = |earlier: isize, later: isize| -> Option<(f64, Point, Piece)> {
        let first = between.start.checked_add_signed(-earlier)?;
        let last = between.end.checked_add_signed(later)?;
        let is_in_runs = first > before.first + 1 && last + 1 < after.last && first + 2 < last;
        if !is_in_runs {
            return None;
        }
        let ends = (before.knot(points, first - 1), after.knot(points, last));
        let fit = cubic(&points[first..last], ends, fitting);
        Some((fit.off, ends.0.place, fit.piece))
    };
    let mut best = (f64::MAX, (0, 0), None);
    let consider =
        |earlier: isize, later: isize, best: &mut (f64, (isize, isize), Option<(Point, Piece)>)| {
            if let Some((off, leave, piece)) = fit(earlier, later)
                && off < best.0
            {
                *best = (off, (earlier, later), Some((leave, piece)));
            }
        };
    let least = -(count as isize / 6).min(2);
    for shift in least..=4 {
        consider(shift, shift, &mut best);
    }
    let (earlier, later) = best.1;
    for (one, other) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        consider(earlier + one, later + other, &mut best);
    }
    if best.0 > fitting.tolerance {
        return None;
    }
    best.2
}

struct Run {
    first: usize,
    last: usize,
    line: Line,
}

impl Run {
    /// The place on its line beside the point at `index`.
    fn knot(&self, points: &[Point], index: usize) -> Knot {
        Knot {
            place: self.line.at(self.line.along(points[index])),
            direction: Some(self.line.direction),
        }
    }
}

/// The shortest straight stretch worth telling from a curve, in points.
const SHORTEST_RUN: usize = 9;

/// Long straight stretches in an edge without corners (a rounded
/// rectangle's sides): straighter than the edge beyond them bends.
fn straight_runs(points: &[Point], fitting: &Fitting) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let count = points.len();
    if count < SHORTEST_RUN {
        return runs;
    }
    let sums = Sums::new(points);
    let limit = 1.1 * fitting.noise + 0.01;
    let is_straight = |first: usize, last: usize| {
        let line = sums.line(points, first, last);
        line.off <= limit
            && line.distance(points[first]) <= 2.5 * limit
            && line.distance(points[last - 1]) <= 2.5 * limit
    };
    let mut first = 0;
    while first + SHORTEST_RUN <= count {
        if !is_straight(first, first + SHORTEST_RUN) {
            first += 2;
            continue;
        }
        // As far as it stays straight, both ways.
        let mut last = first + SHORTEST_RUN;
        let mut step = SHORTEST_RUN;
        while step > 0 {
            if last + step <= count && is_straight(first, last + step) {
                last += step;
                step *= 2;
            } else {
                step /= 2;
            }
        }
        let least = runs.last().map_or(0, |run| run.last);
        let mut start = first;
        while start > least && is_straight(start - 1, last) {
            start -= 1;
        }
        let line = sums.line(points, start, last);
        let length = (last - start) as f64;
        // How much the edge would bow over the stretch if it bent as it
        // does beyond its ends.
        let window = 7;
        let beyond_end = (last + window <= count).then(|| {
            turn(
                line.direction,
                sums.line(points, last, last + window).direction,
            )
        });
        let beyond_start = (start >= window).then(|| {
            turn(
                sums.line(points, start - window, start).direction,
                line.direction,
            )
        });
        let bow = |turned: Option<f64>| {
            turned
                .map(|turned| turned / (window as f64 / 2.0 + length / 2.0) * length * length / 8.0)
        };
        let (before, after) = (bow(beyond_start), bow(beyond_end));
        let stands_out = |bow: Option<f64>| bow.is_none_or(|bow| bow.abs() >= 12.0 * limit);
        let is_inflection =
            matches!((before, after), (Some(before), Some(after)) if before * after < 0.0);
        let is_long = !is_inflection || length > 24.0;
        if stands_out(before) && stands_out(after) && is_long && length < count as f64 {
            // The last points at each end already bend.
            let trim_start = usize::from(start > 0);
            let trim_end = usize::from(last < count);
            let (start, last) = (start + trim_start, last - trim_end);
            runs.push(Run {
                first: start,
                last,
                line: sums.line(points, start, last).leveled(length, fitting),
            });
        }
        first = last;
    }
    runs
}

/// The way an edge runs at a point, and its place there, from as many
/// points around as lie on one bend with it: the way is what the length
/// of a curve's handles multiplies any error of.
fn knot_at(points: &[Point], index: usize, closed: bool, fitting: &Fitting) -> Knot {
    let count = points.len();
    let most = if closed {
        (count - 1) / 3
    } else {
        index.min(count - 1 - index)
    };
    let mut best = bend_at(
        points,
        index,
        most.min(if fitting.noise > 0.2 { 5 } else { 3 }),
    )
    .0;
    for reach in [6, 10, 16, 24] {
        if reach > most {
            break;
        }
        let (knot, off) = bend_at(points, index, reach);
        if off > 1.2 * fitting.noise {
            break;
        }
        best = knot;
    }
    best
}

/// The way and the place of the parabola nearest `reach` points either
/// side of one (a closed edge's coming round), and how far off they are.
fn bend_at(points: &[Point], index: usize, reach: usize) -> (Knot, f64) {
    let count = points.len();
    let at = |offset: isize| {
        let index = index as isize + offset;
        points[index.rem_euclid(count as isize) as usize]
    };
    if reach == 0 {
        let before = points[index.saturating_sub(1)];
        let after = points[(index + 1).min(count - 1)];
        let knot = Knot {
            place: points[index],
            direction: Some(unit(after.minus(before), Point::new(1.0, 0.0))),
        };
        return (knot, 0.0);
    }
    // A parabola through the points either side, by least squares.
    let mut sum = Point::default();
    let mut slope = Point::default();
    let mut bend = Point::default();
    let (mut squares, mut fourths, mut total) = (0.0, 0.0, 0.0);
    for offset in -(reach as isize)..=reach as isize {
        let point = at(offset);
        let step = offset as f64;
        sum = sum.plus(point);
        slope = slope.plus(point.scale(step));
        bend = bend.plus(point.scale(step * step));
        squares += step * step;
        fourths += step * step * step * step;
        total += 1.0;
    }
    let divisor = total * fourths - squares * squares;
    // Three points at least, so nothing here divides by nothing.
    let place = sum
        .scale(fourths)
        .minus(bend.scale(squares))
        .scale(1.0 / divisor);
    let curve = bend
        .scale(total)
        .minus(sum.scale(squares))
        .scale(1.0 / divisor);
    let slope = slope.scale(1.0 / squares);
    let mut off = 0.0;
    for offset in -(reach as isize)..=reach as isize {
        let step = offset as f64;
        let found = place.plus(slope.scale(step)).plus(curve.scale(step * step));
        // Only across the edge: the points are not evenly spaced along it.
        let aside = unit(slope, Point::new(1.0, 0.0)).cross(at(offset).minus(found));
        off += aside * aside;
    }
    let knot = Knot {
        place,
        direction: Some(unit(slope, at(1).minus(at(-1)))),
    };
    (knot, (off / total).sqrt())
}

/// A closed edge without a corner.
fn smooth_loop(points: &[Point], fitting: &Fitting) -> (Point, Vec<Piece>) {
    let count = points.len();
    if count < 6 {
        return polygon(points);
    }
    // What would not show on a large shape does on a small one.
    let mut bounds = (points[0], points[0]);
    for point in points {
        bounds.0 = Point::new(bounds.0.x.min(point.x), bounds.0.y.min(point.y));
        bounds.1 = Point::new(bounds.1.x.max(point.x), bounds.1.y.max(point.y));
    }
    let size = size_of(bounds.1.minus(bounds.0));
    let fitting = &Fitting {
        tolerance: fitting.tolerance * (size / 24.0).clamp(0.5, 1.0),
        ..*fitting
    };
    // Round from the end of a straight stretch, if it has one, else from
    // the top.
    let twice: Vec<Point> = points.iter().chain(points).copied().collect();
    let run = straight_runs(&twice, fitting)
        .into_iter()
        .find(|run| run.first > 0 && run.last < 2 * count && run.last - run.first < count);
    if let Some(run) = run {
        // The stretch comes first and again last, whole, so that the edge
        // eases out of it and into it alike.
        let length = run.last - run.first;
        let turned: Vec<Point> = (0..count + length)
            .map(|index| points[(run.first + index) % count])
            .collect();
        let mut runs: Vec<Run> = straight_runs(&turned, fitting)
            .into_iter()
            .filter(|other| other.first >= length && other.last <= count)
            .collect();
        let whole = |first: usize| Run {
            first,
            last: first + length,
            line: run.line,
        };
        runs.insert(0, whole(0));
        runs.push(whole(count));
        let end = Knot {
            place: turned[0],
            direction: None,
        };
        let mut pieces = Vec::new();
        smooth(&turned, (end, end), &runs, fitting, &mut pieces);
        pieces.pop();
        let start = pieces.last().map_or(turned[0], Piece::end);
        tidy(start, &mut pieces);
        return (start, pieces);
    }
    let mut start = 0;
    for (index, point) in points.iter().enumerate() {
        let best = points[start];
        if (point.y, point.x) < (best.y, best.x) {
            start = index;
        }
    }
    let knot = knot_at(points, start, true, fitting);
    let turned: Vec<Point> = (1..count)
        .map(|index| points[(start + index) % count])
        .collect();
    let mut pieces = Vec::new();
    curves(&turned, (knot, knot), fitting, &mut pieces);
    tidy(knot.place, &mut pieces);
    (knot.place, pieces)
}

/// Curves through points between two knots: one when it fits, else split
/// where the edge turns level or upright, and joined again where one
/// does for two.
fn curves(points: &[Point], ends: (Knot, Knot), fitting: &Fitting, pieces: &mut Vec<Piece>) {
    let gap = size_of(ends.1.place.minus(ends.0.place));
    if points.len() < 2 {
        if gap > 1e-6 {
            pieces.push(bridge(ends));
        }
        return;
    }
    let mut parts: Vec<Part> = Vec::new();
    split(points, 0, points.len(), ends, fitting, 0, &mut parts);
    // Joining again: a split is made before it is known what lies
    // beyond it.
    let mut joined: Vec<Part> = Vec::with_capacity(parts.len());
    for mut part in parts {
        while let Some(before) = joined.last() {
            let ends = (before.ends.0, part.ends.1);
            let first = before.first;
            let fit = cubic(&points[first..part.last], ends, fitting);
            if fit.off > fitting.tolerance {
                break;
            }
            part = Part {
                first,
                last: part.last,
                ends,
                fit,
            };
            joined.pop();
        }
        joined.push(part);
    }
    pieces.extend(joined.iter().map(|part| part.fit.piece));
}

/// A short join between two knots with no points between.
fn bridge(ends: (Knot, Knot)) -> Piece {
    let whole = ends.1.place.minus(ends.0.place);
    let third = size_of(whole) / 3.0;
    match (ends.0.direction, ends.1.direction) {
        (Some(leave), Some(arrive)) if turn(leave, arrive).abs() > 0.05 => Piece::Curve(
            ends.0.place.plus(leave.scale(third)),
            ends.1.place.minus(arrive.scale(third)),
            ends.1.place,
        ),
        _ => Piece::Line(ends.1.place),
    }
}

struct Part {
    first: usize,
    last: usize,
    ends: (Knot, Knot),
    fit: Fit,
}

/// The deepest one stretch is split.
const DEEPEST_SPLIT: u32 = 24;

fn split(
    points: &[Point],
    first: usize,
    last: usize,
    ends: (Knot, Knot),
    fitting: &Fitting,
    depth: u32,
    parts: &mut Vec<Part>,
) {
    let inside = &points[first..last];
    let fit = cubic(inside, ends, fitting);
    let count = last - first;
    if fit.off <= fitting.tolerance || count < 6 || depth >= DEEPEST_SPLIT {
        parts.push(Part {
            first,
            last,
            ends,
            fit,
        });
        return;
    }
    let at = first + split_place(inside);
    let knot = knot_at(points, at, false, fitting);
    split(points, first, at, (ends.0, knot), fitting, depth + 1, parts);
    split(
        points,
        at + 1,
        last,
        (knot, ends.1),
        fitting,
        depth + 1,
        parts,
    );
}

/// Where to split a stretch: where it runs level or upright, nearest its
/// middle, as a hand would place its points; else the middle.
fn split_place(points: &[Point]) -> usize {
    let count = points.len();
    let middle = count / 2;
    let margin = (count / 6).max(2);
    let mut best: Option<(usize, usize)> = None;
    let mut consider = |index: usize| {
        let away = index.abs_diff(middle);
        if best.is_none_or(|(least, _)| away < least) {
            best = Some((away, index));
        }
    };
    let reach = 2;
    for index in margin.max(reach)..count.saturating_sub(margin.max(reach)) {
        let before = points[index].minus(points[index - reach]);
        let after = points[index + reach].minus(points[index]);
        let is_level = before.y * after.y <= 0.0 && before.x * after.x > 0.0;
        let is_upright = before.x * after.x <= 0.0 && before.y * after.y > 0.0;
        if is_level || is_upright {
            consider(index);
        }
    }
    best.map_or(middle, |(_, index)| index)
}

/// A curve through some points, and how far off them it passes.
#[derive(Debug, Clone, Copy)]
struct Fit {
    piece: Piece,
    off: f64,
}

/// The most points a curve is fitted to: of a longer stretch some are
/// passed over.
const MOST_FITTED: usize = 40;

/// The cubic curve nearest to `points` between two knots, leaving and
/// arriving the way they say: least squares over the lengths of its
/// handles (over the handles whole, at a corner), its points' places
/// along it found again after each round (Schneider, Graphics Gems I).
fn cubic(points: &[Point], ends: (Knot, Knot), fitting: &Fitting) -> Fit {
    let (start, end) = (ends.0.place, ends.1.place);
    let chord = size_of(end.minus(start));
    let stride = points.len().div_ceil(MOST_FITTED).max(1);
    let offset = (points.len().saturating_sub(1) % stride) / 2;
    let chosen: Vec<Point> = (offset..points.len())
        .step_by(stride)
        .map(|index| {
            // Of points passed over, the neighbours still have a say.
            if stride == 1 || index == 0 || index + 1 == points.len() {
                return points[index];
            }
            points[index - 1]
                .plus(points[index])
                .plus(points[index + 1])
                .scale(1.0 / 3.0)
        })
        .collect();
    // Places along the curve from the lengths between the points.
    let mut places = Vec::with_capacity(chosen.len());
    let mut length = 0.0;
    let mut before = start;
    for point in &chosen {
        length += size_of(point.minus(before));
        places.push(length);
        before = *point;
    }
    length += size_of(end.minus(before));
    if length <= 1e-9 {
        return Fit {
            piece: Piece::Line(end),
            off: 0.0,
        };
    }
    for place in &mut places {
        *place /= length;
    }
    let mut best = Fit {
        piece: Piece::Line(end),
        off: f64::MAX,
    };
    let mut before = f64::MAX;
    for round in 0..8 {
        let (first, second) = handles(&chosen, &places, ends, length.max(chord));
        // One point astray is a pixel's fault; a curve that is off is so
        // for several in a row.
        let mut off: f64 = 0.0;
        let mut last = [0.0; 2];
        for (point, place) in chosen.iter().zip(&mut places) {
            let (nearer, aside) = nearest_place([start, first, second, end], *point, *place);
            *place = nearer;
            let run = (aside + last[0] + last[1]).abs() / 3.0;
            // Each point of a stair stands for a whole step.
            let alone = if fitting.is_hard { 0.8 } else { 1.0 / 3.0 };
            off = off.max(run).max(aside.abs() * alone);
            last = [aside, last[0]];
        }
        if off < best.off {
            best = Fit {
                piece: Piece::Curve(first, second, end),
                off,
            };
        }
        let is_good = best.off <= 0.4 * fitting.tolerance;
        let is_hopeless = round >= 2 && best.off > 4.0 * fitting.tolerance;
        if is_good || is_hopeless || (round >= 3 && off > 0.97 * before) {
            break;
        }
        before = off;
    }
    best
}

/// The two inner points of the curve, given each point's place along it.
fn handles(points: &[Point], places: &[f64], ends: (Knot, Knot), length: f64) -> (Point, Point) {
    let (start, end) = (ends.0.place, ends.1.place);
    // The unknowns: a handle's length along a known direction, or its
    // two parts. Each moves the curve by its basis times its share.
    let mut unknowns: Vec<(bool, Point)> = Vec::with_capacity(4);
    match ends.0.direction {
        Some(direction) => unknowns.push((true, direction)),
        None => {
            unknowns.push((true, Point::new(1.0, 0.0)));
            unknowns.push((true, Point::new(0.0, 1.0)));
        }
    }
    let firsts = unknowns.len();
    match ends.1.direction {
        Some(direction) => unknowns.push((false, direction.scale(-1.0))),
        None => {
            unknowns.push((false, Point::new(1.0, 0.0)));
            unknowns.push((false, Point::new(0.0, 1.0)));
        }
    }
    let size = unknowns.len();
    let mut matrix = [[0.0f64; 5]; 4];
    // A weak pull to a third of the length keeps handles that hardly
    // matter in place.
    let third = length / 3.0;
    let chord = unit(end.minus(start), Point::new(1.0, 0.0));
    let pull = 0.01 + 1e-4 * points.len() as f64;
    for (index, (is_first, basis)) in unknowns.iter().enumerate() {
        let has_direction = if *is_first {
            ends.0.direction.is_some()
        } else {
            ends.1.direction.is_some()
        };
        let wanted = if has_direction {
            third
        } else if *is_first {
            basis.dot(chord) * third
        } else {
            -basis.dot(chord) * third
        };
        matrix[index][index] += pull;
        matrix[index][size] += pull * wanted;
    }
    for (point, place) in points.iter().zip(places) {
        let (along, back) = (*place, 1.0 - *place);
        let first = 3.0 * along * back * back;
        let second = 3.0 * along * along * back;
        let at_start = back * back * back + first;
        let at_end = along * along * along + second;
        let rest = point.minus(start.scale(at_start)).minus(end.scale(at_end));
        for (row, (is_first, basis)) in unknowns.iter().enumerate() {
            let weight = if *is_first { first } else { second };
            for (column, (other_is_first, other)) in unknowns.iter().enumerate() {
                let other_weight = if *other_is_first { first } else { second };
                matrix[row][column] += weight * other_weight * basis.dot(*other);
            }
            matrix[row][size] += weight * basis.dot(rest);
        }
    }
    let solved = solve(&mut matrix, size);
    let mut first = Point::default();
    let mut second = Point::default();
    for (index, (_, basis)) in unknowns.iter().enumerate() {
        let value = solved[index];
        if index < firsts {
            first = first.plus(basis.scale(value));
        } else {
            second = second.plus(basis.scale(value));
        }
    }
    // A handle never points back along a known direction, nor runs far
    // past the other end.
    let bounded = |handle: Point, direction: Option<Point>, sign: f64| {
        let mut handle = handle;
        if let Some(direction) = direction {
            let least = 0.02 * length;
            if handle.dot(direction.scale(sign)) < least {
                handle = direction.scale(sign * least);
            }
        }
        let reach = size_of(handle);
        if reach > 1.2 * length {
            handle = handle.scale(1.2 * length / reach);
        }
        handle
    };
    first = bounded(first, ends.0.direction, 1.0);
    second = bounded(second, ends.1.direction, -1.0);
    (start.plus(first), end.plus(second))
}

/// Gauss's elimination on `size` equations; an unknown they do not settle
/// is zero.
fn solve(matrix: &mut [[f64; 5]; 4], size: usize) -> [f64; 4] {
    for column in 0..size {
        let mut pivot = column;
        for row in column + 1..size {
            if matrix[row][column].abs() > matrix[pivot][column].abs() {
                pivot = row;
            }
        }
        matrix.swap(column, pivot);
        let divisor = matrix[column][column];
        if divisor.abs() < 1e-12 {
            continue;
        }
        let pivot_row = matrix[column];
        for (row, values) in matrix.iter_mut().enumerate().take(size) {
            if row == column {
                continue;
            }
            let factor = values[column] / divisor;
            for (value, taken) in values.iter_mut().zip(pivot_row) {
                *value -= factor * taken;
            }
        }
    }
    let mut solved = [0.0; 4];
    for index in 0..size {
        let divisor = matrix[index][index];
        if divisor.abs() >= 1e-12 {
            solved[index] = matrix[index][size] / divisor;
        }
    }
    solved
}

fn at(curve: [Point; 4], place: f64) -> Point {
    let [start, first, second, end] = curve;
    let back = 1.0 - place;
    let weights = [
        back * back * back,
        3.0 * place * back * back,
        3.0 * place * place * back,
        place * place * place,
    ];
    Point::new(
        start.x * weights[0] + first.x * weights[1] + second.x * weights[2] + end.x * weights[3],
        start.y * weights[0] + first.y * weights[1] + second.y * weights[2] + end.y * weights[3],
    )
}

/// The place on a curve nearest a point, sought from `place` by one step
/// of Newton's method, and how far to its left or right the curve passes.
fn nearest_place(curve: [Point; 4], point: Point, place: f64) -> (f64, f64) {
    let [start, first, second, end] = curve;
    let back = 1.0 - place;
    let off = at(curve, place).minus(point);
    let steps = [first.minus(start), second.minus(first), end.minus(second)];
    let speed = steps[0]
        .scale(back * back)
        .plus(steps[1].scale(2.0 * place * back))
        .plus(steps[2].scale(place * place))
        .scale(3.0);
    let gain = steps[1]
        .minus(steps[0])
        .scale(back)
        .plus(steps[2].minus(steps[1]).scale(place))
        .scale(6.0);
    let divisor = speed.dot(speed) + off.dot(gain);
    let mut nearer = place;
    if divisor > 1e-12 {
        nearer = (place - off.dot(speed) / divisor).clamp(0.0, 1.0);
    }
    let side = if speed.cross(off) < 0.0 { -1.0 } else { 1.0 };
    let distance = size_of(at(curve, nearer).minus(point));
    if distance <= size_of(off) {
        (nearer, side * distance)
    } else {
        (place, side * size_of(off))
    }
}

/// Lines that are level or upright but for the noise made so, and points
/// of no length dropped.
fn tidy(start: Point, pieces: &mut Vec<Piece>) {
    let mut before = start;
    pieces.retain(|piece| {
        let is_kept = size_of(piece.end().minus(before)) > 1e-3;
        if is_kept {
            before = piece.end();
        }
        is_kept
    });
}
