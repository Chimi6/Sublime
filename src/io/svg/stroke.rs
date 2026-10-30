//! Strokes as polygons. Each segment becomes a quadrilateral, each join
//! and cap its own piece (a circle for round ones, a triangle or a
//! four-sided miter for the others), every piece wound the same way, so
//! that filling them all with the nonzero rule draws their union: the
//! stroke's outline without computing one.

use std::f64::consts::TAU;

use super::geom::{Point, Polyline};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineCap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineJoin {
    Miter,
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

/// The stroke of `lines` as polygons; `tolerance` is how far a circle's
/// sides may stray from the true circle, in the lines' units.
pub fn stroke(lines: &[Polyline], style: &StrokeStyle, tolerance: f64) -> Vec<Vec<Point>> {
    let mut polygons = Vec::new();
    if style.width.is_nan() || style.width <= 0.0 || !style.width.is_finite() {
        return polygons;
    }
    let half = style.width / 2.0;
    let mut pieces = Vec::new();
    for line in lines {
        pieces.clear();
        if style.dashes.is_empty() {
            pieces.push(line.clone());
        } else {
            dash(line, &style.dashes, style.dash_offset, &mut pieces);
        }
        for piece in &pieces {
            stroke_polyline(piece, style, half, tolerance, &mut polygons);
        }
    }
    for polygon in &mut polygons {
        if signed_area(polygon) < 0.0 {
            polygon.reverse();
        }
    }
    polygons
}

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
    let closed = line.closed && points.len() > 2;
    let count = points.len();
    let segment_count = if closed { count } else { count - 1 };
    let direction = |index: usize| -> Point {
        let from = points[index];
        let to = points[(index + 1) % count];
        let delta = to.minus(from);
        delta.scale(1.0 / delta.length())
    };
    for index in 0..segment_count {
        let from = points[index];
        let to = points[(index + 1) % count];
        let unit = direction(index);
        let normal = Point::new(-unit.y, unit.x).scale(half);
        polygons.push(vec![
            from.plus(normal),
            to.plus(normal),
            to.minus(normal),
            from.minus(normal),
        ]);
    }
    // Joins: at every inner point, and at the first point of a closed line.
    let first_join = if closed { 0 } else { 1 };
    let last_join = if closed { count } else { count - 1 };
    for index in first_join..last_join {
        let incoming = direction((index + segment_count - 1) % segment_count);
        let outgoing = direction(index % segment_count);
        let at = index % count;
        if smooth[at] {
            smooth_join(points[at], incoming, outgoing, half, polygons);
        } else {
            join(
                points[at], incoming, outgoing, style, half, tolerance, polygons,
            );
        }
    }
    if !closed {
        let start_direction = direction(0);
        let end_direction = direction(segment_count - 1);
        cap(
            points[0],
            start_direction.scale(-1.0),
            style.cap,
            half,
            tolerance,
            polygons,
        );
        cap(
            points[count - 1],
            end_direction,
            style.cap,
            half,
            tolerance,
            polygons,
        );
    }
}

fn join(
    point: Point,
    incoming: Point,
    outgoing: Point,
    style: &StrokeStyle,
    half: f64,
    tolerance: f64,
    polygons: &mut Vec<Vec<Point>>,
) {
    let cross = incoming.cross(outgoing);
    let dot = incoming.dot(outgoing);
    if cross.abs() < 1e-9 && dot > 0.0 {
        return;
    }
    if style.join == LineJoin::Round {
        polygons.push(circle(point, half, tolerance));
        return;
    }
    // The outer side is away from the turn.
    let side = if cross > 0.0 { -1.0 } else { 1.0 };
    let normal_in = Point::new(-incoming.y, incoming.x).scale(half * side);
    let normal_out = Point::new(-outgoing.y, outgoing.x).scale(half * side);
    let outer_in = point.plus(normal_in);
    let outer_out = point.plus(normal_out);
    if style.join == LineJoin::Miter {
        let sum = normal_in.plus(normal_out);
        let sum_length = sum.length();
        if sum_length > 1e-12 {
            // The miter's length over the stroke width is 1 / sin(angle / 2).
            let ratio = 2.0 * half / sum_length;
            if ratio <= style.miter_limit {
                let tip = point.plus(sum.scale(2.0 * half * half / (sum_length * sum_length)));
                polygons.push(vec![point, outer_in, tip, outer_out]);
                return;
            }
        }
    }
    if cross.abs() > 1e-12 {
        polygons.push(vec![point, outer_in, outer_out]);
    }
}

/// Where a curve was cut into lines the stroke follows the curve: the
/// outer side gets the small miter that closes the gap, whatever the
/// join style (round joins there would only cost circles), and a cusp's
/// sharp turn a bevel.
fn smooth_join(
    point: Point,
    incoming: Point,
    outgoing: Point,
    half: f64,
    polygons: &mut Vec<Vec<Point>>,
) {
    let cross = incoming.cross(outgoing);
    if cross.abs() < 1e-12 {
        return;
    }
    let side = if cross > 0.0 { -1.0 } else { 1.0 };
    let normal_in = Point::new(-incoming.y, incoming.x).scale(half * side);
    let normal_out = Point::new(-outgoing.y, outgoing.x).scale(half * side);
    let sum = normal_in.plus(normal_out);
    let sum_length = sum.length();
    let outer_in = point.plus(normal_in);
    let outer_out = point.plus(normal_out);
    if sum_length > 1e-12 && 2.0 * half / sum_length <= 4.0 {
        let tip = point.plus(sum.scale(2.0 * half * half / (sum_length * sum_length)));
        polygons.push(vec![point, outer_in, tip, outer_out]);
    } else {
        polygons.push(vec![point, outer_in, outer_out]);
    }
}

fn cap(
    point: Point,
    outward: Point,
    cap: LineCap,
    half: f64,
    tolerance: f64,
    polygons: &mut Vec<Vec<Point>>,
) {
    match cap {
        LineCap::Butt => {}
        LineCap::Round => polygons.push(circle(point, half, tolerance)),
        LineCap::Square => {
            let normal = Point::new(-outward.y, outward.x).scale(half);
            let ahead = outward.scale(half);
            polygons.push(vec![
                point.plus(normal),
                point.plus(normal).plus(ahead),
                point.minus(normal).plus(ahead),
                point.minus(normal),
            ]);
        }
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

fn signed_area(polygon: &[Point]) -> f64 {
    let mut area = 0.0;
    for (index, point) in polygon.iter().enumerate() {
        let next = polygon[(index + 1) % polygon.len()];
        area += point.cross(next);
    }
    area / 2.0
}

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

    #[test]
    fn a_butt_line_is_one_rectangle() {
        let polygons = stroke(
            &[line(&[(0.0, 0.0), (10.0, 0.0)], false)],
            &style(2.0, LineCap::Butt, LineJoin::Miter),
            0.1,
        );
        assert_eq!(polygons.len(), 1);
        let area = signed_area(&polygons[0]);
        assert!((area - 20.0).abs() < 1e-9);
    }

    #[test]
    fn a_right_angle_miter_fills_the_corner() {
        let polygons = stroke(
            &[line(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], false)],
            &style(2.0, LineCap::Butt, LineJoin::Miter),
            0.1,
        );
        // Two segments and one miter, whose tip is the outer corner.
        assert_eq!(polygons.len(), 3);
        let miter = &polygons[2];
        assert!(
            miter
                .iter()
                .any(|point| (point.x - 11.0).abs() < 1e-9 && (point.y + 1.0).abs() < 1e-9)
        );
    }

    #[test]
    fn a_sharp_miter_past_the_limit_is_a_bevel() {
        let polygons = stroke(
            &[line(&[(0.0, 0.0), (10.0, 0.0), (0.0, 1.0)], false)],
            &style(2.0, LineCap::Butt, LineJoin::Miter),
            0.1,
        );
        assert_eq!(polygons[2].len(), 3);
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
        );
        assert_eq!(polygons.len(), 1);
        let area = signed_area(&polygons[0]);
        assert!((area - std::f64::consts::PI * 4.0).abs() < 1e-9);
    }
}
