//! Strokes as outlines. Each run of a path becomes one polygon: its left
//! offset forward with the joins on the outside of each turn, the end
//! cap, its right offset backward, and the start cap (a closed run is two
//! loops, one each side). On the inside of a turn the outline passes
//! through the vertex itself (Skia's inner join), which keeps every part
//! of the stroke at a positive winding, so the nonzero rule fills the
//! stroke whole, overlaps included, without computing a union.

use std::f64::consts::{PI, TAU};

use super::geom::{Point, Polyline};
use crate::limits::DRAW_POINTS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineJoin {
    Miter,
    /// A miter past the limit is cut off at the limit, not bevelled.
    MiterClip,
    Round,
    Bevel,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StrokeStyle {
    pub width: f64,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f64,
    /// Dash and gap lengths, alternating; empty for a solid line.
    pub dashes: Vec<f64>,
    pub dash_offset: f64,
}

/// The stroke of `lines` as polygons to fill with the nonzero rule;
/// `tolerance` is how far a round join or cap may stray from the true
/// arc, in the lines' units.
pub fn stroke(lines: &[Polyline], style: &StrokeStyle, tolerance: f64) -> Option<Vec<Vec<Point>>> {
    let mut polygons = Vec::new();
    if style.width.is_nan() || style.width <= 0.0 || !style.width.is_finite() {
        return Some(polygons);
    }
    let half = style.width / 2.0;
    let mut pieces = Vec::new();
    let mut points = 0;
    for line in lines {
        pieces.clear();
        if style.dashes.is_empty() {
            pieces.push(line.clone());
        } else {
            dash(line, &style.dashes, style.dash_offset, &mut pieces);
        }
        for piece in &pieces {
            let made = polygons.len();
            stroke_polyline(piece, style, half, tolerance, &mut polygons);
            points += polygons[made..].iter().map(Vec::len).sum::<usize>();
            if points > DRAW_POINTS {
                return None;
            }
        }
    }
    Some(polygons)
}

/// The outline of one run, its repeated points dropped.
fn stroke_polyline(
    line: &Polyline,
    style: &StrokeStyle,
    half: f64,
    tolerance: f64,
    polygons: &mut Vec<Vec<Point>>,
) {
    let mut points: Vec<Point> = Vec::with_capacity(line.points.len());
    let mut smooth: Vec<bool> = Vec::with_capacity(line.points.len());
    let mut flags = line.smooth.iter().peekable();
    for (index, point) in line.points.iter().enumerate() {
        let is_smooth = flags.next_if_eq(&&index).is_some();
        if points
            .last()
            .is_none_or(|last: &Point| last.minus(*point).length() > 1e-9)
        {
            points.push(*point);
            smooth.push(is_smooth);
        }
    }
    if line.closed && points.len() > 1 && points[0].minus(points[points.len() - 1]).length() <= 1e-9
    {
        points.pop();
        smooth.pop();
    }
    if points.is_empty() {
        return;
    }
    if points.len() == 1 {
        // A zero-length subpath shows only its caps, facing along x.
        let point = points[0];
        match style.cap {
            LineCap::Butt => {}
            LineCap::Round => polygons.push(circle(point, half, tolerance)),
            LineCap::Square => polygons.push(vec![
                Point::new(point.x - half, point.y - half),
                Point::new(point.x + half, point.y - half),
                Point::new(point.x + half, point.y + half),
                Point::new(point.x - half, point.y + half),
            ]),
        }
        return;
    }
    let outline = Outline {
        style,
        half,
        tolerance,
    };
    if line.closed && points.len() > 2 {
        // Two loops: the left side forward, the right side backward (the
        // left side of the run reversed).
        let mut left = Vec::with_capacity(points.len() * 2);
        outline.side(&points, &smooth, true, &mut left);
        polygons.push(left);
        points.reverse();
        smooth.reverse();
        let mut right = Vec::with_capacity(points.len() * 2);
        outline.side(&points, &smooth, true, &mut right);
        polygons.push(right);
        return;
    }
    let count = points.len();
    let mut polygon = Vec::with_capacity(count * 2 + 8);
    outline.side(&points, &smooth, false, &mut polygon);
    let end_direction = unit(points[count - 2], points[count - 1]);
    outline.cap(points[count - 1], end_direction, &mut polygon);
    points.reverse();
    smooth.reverse();
    outline.side(&points, &smooth, false, &mut polygon);
    let start_direction = unit(points[count - 2], points[count - 1]);
    outline.cap(points[count - 1], start_direction, &mut polygon);
    polygons.push(polygon);
}

fn unit(from: Point, to: Point) -> Point {
    let delta = to.minus(from);
    delta.scale(1.0 / delta.length())
}

/// The left normal of a direction, `half` long.
fn left(direction: Point, half: f64) -> Point {
    Point::new(-direction.y, direction.x).scale(half)
}

struct Outline<'a> {
    style: &'a StrokeStyle,
    half: f64,
    tolerance: f64,
}

impl Outline<'_> {
    /// The left side of `points` in order, with the joins at the inner
    /// points (and, for a closed loop, at every point).
    fn side(&self, points: &[Point], smooth: &[bool], closed: bool, out: &mut Vec<Point>) {
        let count = points.len();
        let direction = |index: usize| unit(points[index], points[(index + 1) % count]);
        if !closed {
            out.push(points[0].plus(left(direction(0), self.half)));
        }
        let (first, last) = if closed { (0, count) } else { (1, count - 1) };
        for index in first..last {
            let incoming = direction((index + count - 1) % count);
            let outgoing = direction(index % count);
            let point = points[index];
            // How far the inside of the turn may be cut back: half of the
            // shorter side, the other half being the next turn's.
            let shorter = point
                .minus(points[(index + count - 1) % count])
                .length()
                .min(points[(index + 1) % count].minus(point).length());
            self.turn(point, incoming, outgoing, smooth[index], shorter / 2.0, out);
        }
        if !closed {
            out.push(points[count - 1].plus(left(direction(count - 2), self.half)));
        }
    }

    /// The left side's points where the run turns at `point`.
    fn turn(
        &self,
        point: Point,
        incoming: Point,
        outgoing: Point,
        smooth: bool,
        room: f64,
        out: &mut Vec<Point>,
    ) {
        let before = point.plus(left(incoming, self.half));
        let after = point.plus(left(outgoing, self.half));
        let cross = incoming.cross(outgoing);
        let dot = incoming.dot(outgoing);
        if cross.abs() < 1e-12 && dot > 0.0 {
            out.push(before);
            return;
        }
        if cross > 0.0 {
            // The left is the inside of the turn. Where its two edges meet
            // is the corner, when they are long enough to.
            let sum = before.minus(point).plus(after.minus(point));
            let square = sum.dot(sum);
            if dot > -1.0 && self.half * cross / (1.0 + dot) <= room && square > 0.0 {
                let reach = 2.0 * self.half * self.half / square;
                out.push(point.plus(sum.scale(reach)));
                return;
            }
            // Else through the vertex, so the overlap winds positive: what
            // lies under it counts twice in the pixels at its edge.
            out.push(before);
            out.push(point);
            out.push(after);
            return;
        }
        // The left side is outside the turn: the join.
        out.push(before);
        let join = if smooth {
            LineJoin::Miter
        } else {
            self.style.join
        };
        match join {
            LineJoin::Round => {
                let start = (before.y - point.y).atan2(before.x - point.x);
                let mut end = (after.y - point.y).atan2(after.x - point.x);
                // Round the outside of the turn: the short way, clockwise
                // in angle as the outside of a turn to the right is.
                while end > start {
                    end -= TAU;
                }
                while end < start - TAU {
                    end += TAU;
                }
                arc(point, self.half, start, end, self.tolerance, out);
            }
            LineJoin::Miter | LineJoin::MiterClip => {
                let sum = before.minus(point).plus(after.minus(point));
                let sum_length = sum.length();
                let limit = if smooth { 4.0 } else { self.style.miter_limit };
                if sum_length > 1e-12 && 2.0 * self.half / sum_length <= limit {
                    out.push(
                        point.plus(
                            sum.scale(2.0 * self.half * self.half / (sum_length * sum_length)),
                        ),
                    );
                } else if join == LineJoin::MiterClip {
                    // The outer edges run on to the line across the
                    // bisector as far out as the limit reaches.
                    let bisector = if sum_length > 1e-12 {
                        sum.scale(1.0 / sum_length)
                    } else {
                        incoming
                    };
                    let reached = before.minus(point).dot(bisector);
                    let speed = incoming.dot(bisector);
                    if speed > 1e-12 {
                        let run = ((limit * self.half - reached) / speed).max(0.0);
                        out.push(before.plus(incoming.scale(run)));
                        out.push(after.minus(outgoing.scale(run)));
                    }
                }
            }
            LineJoin::Bevel => {}
        }
        out.push(after);
    }

    /// The cap at the end `point` of a run heading `direction`, from the
    /// left side round to the right.
    fn cap(&self, point: Point, direction: Point, out: &mut Vec<Point>) {
        let side = left(direction, self.half);
        match self.style.cap {
            LineCap::Butt => {}
            LineCap::Square => {
                let ahead = direction.scale(self.half);
                out.push(point.plus(side).plus(ahead));
                out.push(point.minus(side).plus(ahead));
            }
            LineCap::Round => {
                let start = side.y.atan2(side.x);
                arc(point, self.half, start, start - PI, self.tolerance, out);
            }
        }
    }
}

/// The points strictly between the angles `start` and `end` on a circle,
/// close enough that no chord strays more than `tolerance` from it.
fn arc(center: Point, radius: f64, start: f64, end: f64, tolerance: f64, out: &mut Vec<Point>) {
    let ratio = (1.0 - tolerance / radius).clamp(-1.0, 1.0);
    let step = 2.0 * ratio.acos();
    let sweep = end - start;
    let pieces = if step > 0.0 {
        (sweep.abs() / step).ceil().clamp(1.0, 720.0)
    } else {
        4.0
    };
    let count = pieces as usize;
    for index in 1..count {
        let angle = start + sweep * index as f64 / pieces;
        out.push(Point::new(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        ));
    }
}

/// A circle as a polygon whose sides stay within `tolerance` of it.
pub fn circle(center: Point, radius: f64, tolerance: f64) -> Vec<Point> {
    let ratio = (1.0 - tolerance / radius).clamp(-1.0, 1.0);
    let step = 2.0 * ratio.acos();
    let sides = if step > 0.0 { (TAU / step).ceil() } else { 4.0 };
    let sides = sides.clamp(8.0, 720.0) as usize;
    // Pushed out so the polygon's area is the circle's: an inscribed one
    // would cover a little less.
    let wedge = TAU / sides as f64;
    let radius = radius * (std::f64::consts::PI / (sides as f64 / 2.0 * wedge.sin())).sqrt();
    (0..sides)
        .map(|index| {
            let angle = wedge * index as f64;
            Point::new(
                center.x + radius * angle.cos(),
                center.y + radius * angle.sin(),
            )
        })
        .collect()
}

#[cfg(test)]
fn signed_area(polygon: &[Point]) -> f64 {
    let mut area = 0.0;
    for (index, point) in polygon.iter().enumerate() {
        let next = polygon[(index + 1) % polygon.len()];
        area += point.cross(next);
    }
    area / 2.0
}

/// The most dashes one line is cut into.
const MAX_DASHES: f64 = 200_000.0;

/// Cuts `line` into its dashes. A pattern that sums to nothing, or holds
/// a negative length, draws the line solid (the specification's rule).
pub fn dash(line: &Polyline, pattern: &[f64], offset: f64, out: &mut Vec<Polyline>) {
    let mut lengths: Vec<f64> = pattern.to_vec();
    if lengths.len() % 2 == 1 {
        lengths.extend_from_slice(pattern);
    }
    let total: f64 = lengths.iter().sum();
    if lengths
        .iter()
        .any(|length| *length < 0.0 || !length.is_finite())
        || total.is_nan()
        || total <= 0.0
    {
        out.push(line.clone());
        return;
    }
    // Dashes far too fine to tell apart are a solid line.
    let run: f64 = line
        .points
        .windows(2)
        .map(|pair| pair[1].minus(pair[0]).length())
        .sum();
    if run / total * lengths.len() as f64 > MAX_DASHES || !run.is_finite() {
        out.push(line.clone());
        return;
    }
    let mut points = line.points.clone();
    let mut smooth = vec![false; points.len()];
    for index in &line.smooth {
        if let Some(flag) = smooth.get_mut(*index) {
            *flag = true;
        }
    }
    if line.closed && points.len() > 1 {
        points.push(points[0]);
        smooth.push(smooth[0]);
    }
    // Where the pattern stands at the line's start.
    let mut position = offset.rem_euclid(total);
    let mut index = 0;
    while position >= lengths[index] {
        position -= lengths[index];
        index = (index + 1) % lengths.len();
    }
    let mut remaining = lengths[index] - position;
    let mut current: Option<Polyline> = if index % 2 == 0 {
        Some(Polyline {
            points: vec![points[0]],
            closed: false,
            smooth: Vec::new(),
        })
    } else {
        None
    };
    for (segment, pair) in points.windows(2).enumerate() {
        let (mut from, to) = (pair[0], pair[1]);
        let mut length = to.minus(from).length();
        while length > remaining {
            let cut = from.lerp(to, remaining / length);
            match current.take() {
                Some(mut dash) => {
                    dash.points.push(cut);
                    out.push(dash);
                }
                None => {
                    current = Some(Polyline {
                        points: vec![cut],
                        closed: false,
                        smooth: Vec::new(),
                    });
                }
            }
            length -= remaining;
            from = cut;
            index = (index + 1) % lengths.len();
            remaining = lengths[index];
            // A zero-length gap keeps the dash going; a zero-length dash
            // still draws its caps.
        }
        remaining -= length;
        if let Some(dash) = current.as_mut() {
            if smooth[segment + 1] {
                dash.smooth.push(dash.points.len());
            }
            dash.points.push(to);
        }
    }
    if let Some(dash) = current
        && dash.points.len() > 1
    {
        out.push(dash);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw::raster::{Edges, FillRule, Rasterizer, Region};

    fn style(width: f64, cap: LineCap, join: LineJoin) -> StrokeStyle {
        StrokeStyle {
            width,
            cap,
            join,
            miter_limit: 4.0,
            dashes: Vec::new(),
            dash_offset: 0.0,
        }
    }

    fn line(points: &[(f64, f64)], closed: bool) -> Polyline {
        Polyline {
            points: points.iter().map(|(x, y)| Point::new(*x, *y)).collect(),
            closed,
            smooth: Vec::new(),
        }
    }

    /// The area the stroke covers, filled as drawn.
    fn covered(polygons: &[Vec<Point>]) -> f32 {
        let edges = Edges::from_polygons(polygons);
        let region = Region {
            left: -20,
            top: -20,
            width: 60,
            height: 60,
        };
        let mut coverage = Vec::new();
        Rasterizer::default().fill(
            &edges,
            FillRule::NonZero,
            region,
            u64::MAX,
            &mut coverage,
            &mut Vec::new(),
        );
        coverage.iter().sum()
    }

    #[test]
    fn a_butt_line_is_its_rectangle() {
        let polygons = stroke(
            &[line(&[(0.0, 0.0), (10.0, 0.0)], false)],
            &style(2.0, LineCap::Butt, LineJoin::Miter),
            0.1,
        )
        .unwrap();
        assert_eq!(polygons.len(), 1);
        assert!((covered(&polygons) - 20.0).abs() < 1e-3);
    }

    #[test]
    fn a_right_angle_miter_covers_both_arms_and_the_corner() {
        // Two 10 by 2 arms overlapping in a unit square, and the miter's
        // unit square outside the corner.
        let polygons = stroke(
            &[line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], false)],
            &style(2.0, LineCap::Butt, LineJoin::Miter),
            0.1,
        )
        .unwrap();
        assert!(
            (covered(&polygons) - 40.0).abs() < 1e-3,
            "{}",
            covered(&polygons)
        );
        let bevel = stroke(
            &[line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], false)],
            &style(2.0, LineCap::Butt, LineJoin::Bevel),
            0.1,
        )
        .unwrap();
        assert!((covered(&bevel) - 39.5).abs() < 1e-3, "{}", covered(&bevel));
    }

    #[test]
    fn turning_either_way_covers_the_same() {
        let right = stroke(
            &[line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], false)],
            &style(2.0, LineCap::Square, LineJoin::Round),
            0.01,
        )
        .unwrap();
        let left = stroke(
            &[line(&[(0.0, 10.0), (10.0, 10.0), (10.0, 0.0)], false)],
            &style(2.0, LineCap::Square, LineJoin::Round),
            0.01,
        )
        .unwrap();
        // Two arms with square caps, a round outer corner.
        let expected = 20.0 + 20.0 - 1.0 + std::f32::consts::PI / 4.0 + 2.0 + 2.0;
        assert!(
            (covered(&right) - expected).abs() < 0.01,
            "{}",
            covered(&right)
        );
        assert!(
            (covered(&left) - expected).abs() < 0.01,
            "{}",
            covered(&left)
        );
    }

    #[test]
    fn a_closed_square_is_a_ring() {
        let polygons = stroke(
            &[line(
                &[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)],
                true,
            )],
            &style(2.0, LineCap::Butt, LineJoin::Miter),
            0.1,
        )
        .unwrap();
        assert_eq!(polygons.len(), 2);
        // 12 by 12 outside less 8 by 8 inside.
        assert!(
            (covered(&polygons) - 80.0).abs() < 1e-3,
            "{}",
            covered(&polygons)
        );
    }

    #[test]
    fn a_self_crossing_stroke_has_no_hole() {
        // A Z folded back over itself: where the arms cross, still covered.
        let polygons = stroke(
            &[line(
                &[(0.0, 0.0), (10.0, 10.0), (10.0, 0.0), (0.0, 10.0)],
                false,
            )],
            &style(2.0, LineCap::Butt, LineJoin::Miter),
            0.1,
        )
        .unwrap();
        let edges = Edges::from_polygons(&polygons);
        let region = Region {
            left: 4,
            top: 4,
            width: 2,
            height: 2,
        };
        let mut coverage = Vec::new();
        Rasterizer::default().fill(
            &edges,
            FillRule::NonZero,
            region,
            u64::MAX,
            &mut coverage,
            &mut Vec::new(),
        );
        assert!(coverage.iter().all(|value| *value > 0.99), "{coverage:?}");
    }

    #[test]
    fn dashes_cut_where_the_pattern_says() {
        let mut out = Vec::new();
        dash(
            &line(&[(0.0, 0.0), (10.0, 0.0)], false),
            &[2.0, 3.0],
            0.0,
            &mut out,
        );
        let starts: Vec<f64> = out.iter().map(|dash| dash.points[0].x).collect();
        assert_eq!(starts, vec![0.0, 5.0]);
        assert!((out[1].points.last().map(|point| point.x).unwrap_or(0.0) - 7.0).abs() < 1e-9);
        // An offset moves the pattern back along the line.
        out.clear();
        dash(
            &line(&[(0.0, 0.0), (10.0, 0.0)], false),
            &[2.0, 3.0],
            1.0,
            &mut out,
        );
        assert!((out[0].points[1].x - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_zero_length_round_cap_is_a_dot() {
        let polygons = stroke(
            &[line(&[(5.0, 5.0), (5.0, 5.0)], false)],
            &style(4.0, LineCap::Round, LineJoin::Miter),
            0.01,
        )
        .unwrap();
        assert_eq!(polygons.len(), 1);
        let area = signed_area(&polygons[0]).abs();
        assert!((area - std::f64::consts::PI * 4.0).abs() < 1e-9);
    }

    #[test]
    fn a_stroked_circle_covers_each_place_once() {
        // Its pieces overlapped on the inside, and pixels at the edge there
        // came out too dark: the area is the ring's, with nothing twice.
        let mut path = crate::draw::geom::Path::ellipse(Point::new(0.0, 0.0), 20.0, 20.0);
        path.close();
        let lines = path.flatten(&crate::draw::geom::Transform::IDENTITY, 0.01);
        let style = StrokeStyle {
            width: 6.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            dashes: Vec::new(),
            dash_offset: 0.0,
        };
        let polygons = stroke(&lines, &style, 0.01).unwrap();
        let inner = polygons
            .iter()
            .min_by(|a, b| signed_area(a).abs().total_cmp(&signed_area(b).abs()))
            .unwrap();
        // No edge of the inner loop turns back on the one before it.
        let count = inner.len();
        for index in 0..count {
            let a = inner[(index + 1) % count].minus(inner[index]);
            let b = inner[(index + 2) % count].minus(inner[(index + 1) % count]);
            assert!(a.dot(b) > 0.0, "at {index} of {count}");
        }
        let area = signed_area(inner).abs();
        let true_area = PI * 17.0 * 17.0;
        assert!((area - true_area).abs() < 1.5, "{area} {true_area}");
    }
}
