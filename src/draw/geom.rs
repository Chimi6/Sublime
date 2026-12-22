//! Geometry: points, affine transforms, paths of lines and Bézier curves,
//! and flattening curves into polylines within a tolerance.

use crate::limits::DRAW_POINTS;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const fn new(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    pub fn plus(self, other: Point) -> Point {
        Point::new(self.x + other.x, self.y + other.y)
    }

    pub fn minus(self, other: Point) -> Point {
        Point::new(self.x - other.x, self.y - other.y)
    }

    pub fn scale(self, factor: f64) -> Point {
        Point::new(self.x * factor, self.y * factor)
    }

    pub fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    pub fn dot(self, other: Point) -> f64 {
        self.x * other.x + self.y * other.y
    }

    pub fn cross(self, other: Point) -> f64 {
        self.x * other.y - self.y * other.x
    }

    pub fn lerp(self, other: Point, t: f64) -> Point {
        Point::new(
            self.x + (other.x - self.x) * t,
            self.y + (other.y - self.y) * t,
        )
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// An affine map: `x' = a x + c y + e`, `y' = b x + d y + f`, as SVG's
/// `matrix(a b c d e f)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Default for Transform {
    fn default() -> Self {
        Transform::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Transform = Transform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    pub const fn new(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Transform {
        Transform { a, b, c, d, e, f }
    }

    pub const fn translate(x: f64, y: f64) -> Transform {
        Transform::new(1.0, 0.0, 0.0, 1.0, x, y)
    }

    pub const fn scale(x: f64, y: f64) -> Transform {
        Transform::new(x, 0.0, 0.0, y, 0.0, 0.0)
    }

    pub fn rotate(degrees: f64) -> Transform {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Transform::new(cos, sin, -sin, cos, 0.0, 0.0)
    }

    pub fn skew_x(degrees: f64) -> Transform {
        Transform::new(1.0, 0.0, degrees.to_radians().tan(), 1.0, 0.0, 0.0)
    }

    pub fn skew_y(degrees: f64) -> Transform {
        Transform::new(1.0, degrees.to_radians().tan(), 0.0, 1.0, 0.0, 0.0)
    }

    /// `self` applied after `inner`: a parent's transform times a child's.
    pub fn then(&self, inner: &Transform) -> Transform {
        Transform {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            e: self.a * inner.e + self.c * inner.f + self.e,
            f: self.b * inner.e + self.d * inner.f + self.f,
        }
    }

    pub fn apply(&self, point: Point) -> Point {
        Point::new(
            self.a * point.x + self.c * point.y + self.e,
            self.b * point.x + self.d * point.y + self.f,
        )
    }

    pub fn determinant(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    /// How much the map scales lengths, on average: the square root of
    /// the area it scales by.
    pub fn mean_scale(&self) -> f64 {
        self.determinant().abs().sqrt()
    }

    /// How much the map can stretch a length, at most.
    pub fn max_scale(&self) -> f64 {
        let column_x = self.a.hypot(self.b);
        let column_y = self.c.hypot(self.d);
        column_x.max(column_y)
    }

    pub fn invert(&self) -> Option<Transform> {
        let determinant = self.determinant();
        if determinant.abs() < 1e-12 || !determinant.is_finite() {
            return None;
        }
        let inverse = 1.0 / determinant;
        Some(Transform {
            a: self.d * inverse,
            b: -self.b * inverse,
            c: -self.c * inverse,
            d: self.a * inverse,
            e: (self.c * self.f - self.d * self.e) * inverse,
            f: (self.b * self.e - self.a * self.f) * inverse,
        })
    }

    pub fn is_finite(&self) -> bool {
        [self.a, self.b, self.c, self.d, self.e, self.f]
            .iter()
            .all(|value| value.is_finite())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    Move(Point),
    Line(Point),
    Quad(Point, Point),
    Cubic(Point, Point, Point),
    Close,
}

/// A path in absolute coordinates.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Path {
    pub segments: Vec<Segment>,
}

/// A run of connected points; `closed` when the path closes it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Polyline {
    pub points: Vec<Point>,
    pub closed: bool,
    /// The indexes of points a curve was cut at (not the path's own
    /// vertices): a stroke turns there smoothly rather than with a join.
    pub smooth: Vec<usize>,
}

/// An axis-aligned rectangle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Rect {
    pub const EMPTY: Rect = Rect {
        left: f64::INFINITY,
        top: f64::INFINITY,
        right: f64::NEG_INFINITY,
        bottom: f64::NEG_INFINITY,
    };

    /// A rectangle everything is in.
    pub const EVERYTHING: Rect = Rect {
        left: f64::NEG_INFINITY,
        top: f64::NEG_INFINITY,
        right: f64::INFINITY,
        bottom: f64::INFINITY,
    };

    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        }
    }

    pub fn is_empty(&self) -> bool {
        !(self.right > self.left && self.bottom > self.top)
    }

    pub fn width(&self) -> f64 {
        self.right - self.left
    }

    pub fn height(&self) -> f64 {
        self.bottom - self.top
    }

    pub fn include(&mut self, point: Point) {
        self.left = self.left.min(point.x);
        self.top = self.top.min(point.y);
        self.right = self.right.max(point.x);
        self.bottom = self.bottom.max(point.y);
    }

    pub fn union(&self, other: &Rect) -> Rect {
        Rect {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }

    pub fn intersect(&self, other: &Rect) -> Rect {
        Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }

    /// The four corners, clockwise from the top left.
    pub fn corners(&self) -> [Point; 4] {
        [
            Point::new(self.left, self.top),
            Point::new(self.right, self.top),
            Point::new(self.right, self.bottom),
            Point::new(self.left, self.bottom),
        ]
    }

    /// Whether there is no box to measure in: a line's, whatever rounding
    /// made of it.
    pub fn is_flat(&self) -> bool {
        let (width, height) = (self.width(), self.height());
        let least = 1e-9 * (self.left.abs() + self.top.abs() + width + height);
        !(width > least && height > least)
    }

    pub fn is_finite(&self) -> bool {
        self.left.is_finite()
            && self.top.is_finite()
            && self.right.is_finite()
            && self.bottom.is_finite()
    }

    /// The map that takes the unit square to this rectangle.
    pub fn unit_square(&self) -> Transform {
        Transform::translate(self.left, self.top)
            .then(&Transform::scale(self.width(), self.height()))
    }

    /// The bounds of this rectangle once mapped.
    pub fn transformed(&self, transform: &Transform) -> Rect {
        let mut bounds = Rect::EMPTY;
        for corner in self.corners() {
            bounds.include(transform.apply(corner));
        }
        bounds
    }
}

impl Path {
    pub fn move_to(&mut self, point: Point) {
        self.segments.push(Segment::Move(point));
    }

    pub fn line_to(&mut self, point: Point) {
        self.segments.push(Segment::Line(point));
    }

    pub fn cubic_to(&mut self, first: Point, second: Point, end: Point) {
        self.segments.push(Segment::Cubic(first, second, end));
    }

    pub fn close(&mut self) {
        self.segments.push(Segment::Close);
    }

    /// Adds another path's segments, mapped.
    pub fn append(&mut self, other: &Path, transform: &Transform) {
        let map = |point: Point| transform.apply(point);
        self.segments
            .extend(other.segments.iter().map(|segment| match *segment {
                Segment::Move(to) => Segment::Move(map(to)),
                Segment::Line(to) => Segment::Line(map(to)),
                Segment::Quad(control, to) => Segment::Quad(map(control), map(to)),
                Segment::Cubic(first, second, to) => {
                    Segment::Cubic(map(first), map(second), map(to))
                }
                Segment::Close => Segment::Close,
            }));
    }

    pub fn quad_to(&mut self, control: Point, end: Point) {
        self.segments.push(Segment::Quad(control, end));
    }

    pub fn is_empty(&self) -> bool {
        self.segments.is_empty()
    }

    /// An ellipse as four cubic quarters, clockwise from the right.
    pub fn ellipse(center: Point, radius_x: f64, radius_y: f64) -> Path {
        // The control-point distance that makes a cubic follow a quarter circle.
        const KAPPA: f64 = 0.552_284_749_830_793_6;
        let (cx, cy) = (center.x, center.y);
        let (kx, ky) = (radius_x * KAPPA, radius_y * KAPPA);
        let mut path = Path::default();
        path.move_to(Point::new(cx + radius_x, cy));
        path.cubic_to(
            Point::new(cx + radius_x, cy + ky),
            Point::new(cx + kx, cy + radius_y),
            Point::new(cx, cy + radius_y),
        );
        path.cubic_to(
            Point::new(cx - kx, cy + radius_y),
            Point::new(cx - radius_x, cy + ky),
            Point::new(cx - radius_x, cy),
        );
        path.cubic_to(
            Point::new(cx - radius_x, cy - ky),
            Point::new(cx - kx, cy - radius_y),
            Point::new(cx, cy - radius_y),
        );
        path.cubic_to(
            Point::new(cx + kx, cy - radius_y),
            Point::new(cx + radius_x, cy - ky),
            Point::new(cx + radius_x, cy),
        );
        path.close();
        path
    }

    /// The path flattened into polylines under `transform`, every curve
    /// within `tolerance` of the true one in the mapped space. Cut short
    /// once it has `limits::DRAW_POINTS` points.
    pub fn flatten(&self, transform: &Transform, tolerance: f64) -> Vec<Polyline> {
        let mut lines: Vec<Polyline> = Vec::new();
        let mut current = Polyline::default();
        let mut start = Point::default();
        let mut last = Point::default();
        let finish = |current: &mut Polyline, lines: &mut Vec<Polyline>| {
            if current.points.len() > 1 || (current.points.len() == 1 && current.closed) {
                lines.push(std::mem::take(current));
            } else {
                current.points.clear();
                current.smooth.clear();
                current.closed = false;
            }
        };
        let mut finished = 0;
        for segment in &self.segments {
            if finished + current.points.len() >= DRAW_POINTS {
                break;
            }
            match *segment {
                Segment::Move(point) => {
                    finished += current.points.len();
                    finish(&mut current, &mut lines);
                    start = point;
                    last = point;
                    current.points.push(transform.apply(point));
                }
                Segment::Line(point) => {
                    if current.points.is_empty() {
                        current.points.push(transform.apply(last));
                    }
                    current.points.push(transform.apply(point));
                    last = point;
                }
                Segment::Quad(control, end) => {
                    if current.points.is_empty() {
                        current.points.push(transform.apply(last));
                    }
                    let from = transform.apply(last);
                    let control = transform.apply(control);
                    let to = transform.apply(end);
                    let first_new = current.points.len();
                    flatten_quad(from, control, to, tolerance, &mut current.points);
                    current.smooth.extend(first_new..current.points.len() - 1);
                    last = end;
                }
                Segment::Cubic(first, second, end) => {
                    if current.points.is_empty() {
                        current.points.push(transform.apply(last));
                    }
                    let from = transform.apply(last);
                    let first = transform.apply(first);
                    let second = transform.apply(second);
                    let to = transform.apply(end);
                    let first_new = current.points.len();
                    flatten_cubic(from, first, second, to, tolerance, &mut current.points);
                    current.smooth.extend(first_new..current.points.len() - 1);
                    last = end;
                }
                Segment::Close => {
                    if current.points.is_empty() {
                        current.points.push(transform.apply(start));
                    }
                    current.closed = true;
                    finished += current.points.len();
                    finish(&mut current, &mut lines);
                    last = start;
                }
            }
        }
        finish(&mut current, &mut lines);
        lines
    }

    /// How long the path is as drawn.
    pub fn length(&self) -> f64 {
        let size = self.control_bounds();
        let size = size.width().max(size.height()).max(1e-9);
        self.flatten(&Transform::IDENTITY, size / 5000.0)
            .iter()
            .map(|line| {
                let closing = match (line.closed, line.points.first(), line.points.last()) {
                    (true, Some(first), Some(last)) => first.minus(*last).length(),
                    _ => 0.0,
                };
                let sides = line.points.windows(2);
                closing
                    + sides
                        .map(|pair| pair[1].minus(pair[0]).length())
                        .sum::<f64>()
            })
            .sum()
    }

    /// The bounds of the path's points and control points.
    pub fn control_bounds(&self) -> Rect {
        let mut bounds = Rect::EMPTY;
        for segment in &self.segments {
            match *segment {
                Segment::Move(point) | Segment::Line(point) => bounds.include(point),
                Segment::Quad(control, end) => {
                    bounds.include(control);
                    bounds.include(end);
                }
                Segment::Cubic(first, second, end) => {
                    bounds.include(first);
                    bounds.include(second);
                    bounds.include(end);
                }
                Segment::Close => {}
            }
        }
        bounds
    }

    /// The tight bounds of the path as drawn (its curves flattened finely).
    pub fn bounds(&self) -> Rect {
        let control = self.control_bounds();
        if control.left > control.right {
            return control;
        }
        let size = control.width().max(control.height()).max(1e-9);
        let mut bounds = Rect::EMPTY;
        for line in self.flatten(&Transform::IDENTITY, size / 1000.0) {
            for point in line.points {
                bounds.include(point);
            }
        }
        bounds
    }
}

/// A vertex of a path, where markers go: its point and the directions
/// (in degrees) the path arrives and leaves in, when it does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vertex {
    pub point: Point,
    pub incoming: Option<f64>,
    pub outgoing: Option<f64>,
}

impl Vertex {
    /// The direction halfway between the ways in and out, in degrees.
    pub fn direction(&self) -> f64 {
        match (self.incoming, self.outgoing) {
            (Some(incoming), Some(outgoing)) => {
                let mut turn = (outgoing - incoming).rem_euclid(360.0);
                if turn > 180.0 {
                    turn -= 360.0;
                }
                incoming + turn / 2.0
            }
            (Some(direction), None) | (None, Some(direction)) => direction,
            (None, None) => 0.0,
        }
    }
}

impl Path {
    /// Every vertex in order: each subpath's start, each segment's end,
    /// and a closed subpath's return to its start. A closed subpath's
    /// first and last vertices take each other's direction, as the path
    /// runs on through them.
    pub fn vertices(&self) -> Vec<Vertex> {
        let mut vertices: Vec<Vertex> = Vec::new();
        let mut current = Point::default();
        let mut start = Point::default();
        let mut start_index = 0;
        let angle = |from: Point, to: Point| -> Option<f64> {
            let delta = to.minus(from);
            (delta.length() > 1e-12).then(|| delta.y.atan2(delta.x).to_degrees())
        };
        // The direction a segment leaves `from` in and arrives at `to` in,
        // from its first and last control points that differ from its ends.
        let directions =
            |from: Point, controls: &[Point], to: Point| -> (Option<f64>, Option<f64>) {
                let leaving = controls
                    .iter()
                    .chain(std::iter::once(&to))
                    .find_map(|point| angle(from, *point));
                let arriving = controls
                    .iter()
                    .rev()
                    .chain(std::iter::once(&from))
                    .find_map(|point| angle(*point, to));
                (leaving, arriving)
            };
        let add_segment =
            |vertices: &mut Vec<Vertex>, from: Point, controls: &[Point], to: Point| {
                let (leaving, arriving) = directions(from, controls, to);
                if let Some(last) = vertices.last_mut() {
                    last.outgoing = leaving;
                }
                vertices.push(Vertex {
                    point: to,
                    incoming: arriving,
                    outgoing: None,
                });
            };
        for segment in &self.segments {
            match *segment {
                Segment::Move(point) => {
                    vertices.push(Vertex {
                        point,
                        incoming: None,
                        outgoing: None,
                    });
                    start = point;
                    start_index = vertices.len() - 1;
                    current = point;
                }
                Segment::Line(point) => {
                    add_segment(&mut vertices, current, &[], point);
                    current = point;
                }
                Segment::Quad(control, end) => {
                    add_segment(&mut vertices, current, &[control], end);
                    current = end;
                }
                Segment::Cubic(first, second, end) => {
                    add_segment(&mut vertices, current, &[first, second], end);
                    current = end;
                }
                Segment::Close => {
                    add_segment(&mut vertices, current, &[], start);
                    let last = vertices.len() - 1;
                    let closing = vertices[last].incoming;
                    let first_out = vertices.get(start_index).and_then(|vertex| vertex.outgoing);
                    vertices[last].outgoing = first_out;
                    if let Some(first) = vertices.get_mut(start_index) {
                        first.incoming = closing;
                    }
                    current = start;
                }
            }
        }
        vertices
    }
}

/// The most pieces one curve is cut into.
const MAX_PIECES: f64 = 500.0;

fn flatten_quad(from: Point, control: Point, to: Point, tolerance: f64, out: &mut Vec<Point>) {
    let bend = from.minus(control.scale(2.0)).plus(to).length();
    let pieces = (bend / (4.0 * tolerance))
        .sqrt()
        .ceil()
        .clamp(1.0, MAX_PIECES);
    let count = pieces as usize;
    for step in 1..count {
        let t = step as f64 / pieces;
        let near = from.lerp(control, t);
        let far = control.lerp(to, t);
        out.push(near.lerp(far, t));
    }
    out.push(to);
}

fn flatten_cubic(
    from: Point,
    first: Point,
    second: Point,
    to: Point,
    tolerance: f64,
    out: &mut Vec<Point>,
) {
    // Wang's bound: the second differences give the pieces needed.
    let bend_start = from.minus(first.scale(2.0)).plus(second).length();
    let bend_end = first.minus(second.scale(2.0)).plus(to).length();
    let bend = bend_start.max(bend_end);
    let pieces = (0.75 * bend / tolerance)
        .sqrt()
        .ceil()
        .clamp(1.0, MAX_PIECES);
    let count = pieces as usize;
    for step in 1..count {
        let t = step as f64 / pieces;
        let u = 1.0 - t;
        let w0 = u * u * u;
        let w1 = 3.0 * u * u * t;
        let w2 = 3.0 * u * t * t;
        let w3 = t * t * t;
        out.push(Point::new(
            w0 * from.x + w1 * first.x + w2 * second.x + w3 * to.x,
            w0 * from.y + w1 * first.y + w2 * second.y + w3 * to.y,
        ));
    }
    out.push(to);
}

/// Appends SVG's elliptical arc from `from` to `to` as cubics (the
/// endpoint parameterisation of the SVG specification, appendix F.6).
#[allow(clippy::too_many_arguments)]
pub fn arc_to(
    path: &mut Path,
    from: Point,
    radius_x: f64,
    radius_y: f64,
    rotation: f64,
    large_arc: bool,
    sweep: bool,
    to: Point,
) {
    if from == to {
        return;
    }
    let mut rx = radius_x.abs();
    let mut ry = radius_y.abs();
    if rx < 1e-12 || ry < 1e-12 {
        path.line_to(to);
        return;
    }
    let (sin_phi, cos_phi) = rotation.to_radians().sin_cos();
    let half_dx = (from.x - to.x) / 2.0;
    let half_dy = (from.y - to.y) / 2.0;
    let x1 = cos_phi * half_dx + sin_phi * half_dy;
    let y1 = -sin_phi * half_dx + cos_phi * half_dy;
    // Radii too small to reach are scaled up until they just do.
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1.0 {
        let root = lambda.sqrt();
        rx *= root;
        ry *= root;
    }
    let numerator = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let denominator = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut factor = (numerator / denominator).max(0.0).sqrt();
    if large_arc == sweep {
        factor = -factor;
    }
    let cx1 = factor * rx * y1 / ry;
    let cy1 = -factor * ry * x1 / rx;
    let cx = cos_phi * cx1 - sin_phi * cy1 + (from.x + to.x) / 2.0;
    let cy = sin_phi * cx1 + cos_phi * cy1 + (from.y + to.y) / 2.0;
    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| -> f64 {
        let dot = ux * vx + uy * vy;
        let length = ux.hypot(uy) * vx.hypot(vy);
        let mut value = (dot / length).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            value = -value;
        }
        value
    };
    let start_angle = angle(1.0, 0.0, (x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut sweep_angle = angle(
        (x1 - cx1) / rx,
        (y1 - cy1) / ry,
        (-x1 - cx1) / rx,
        (-y1 - cy1) / ry,
    );
    if !sweep && sweep_angle > 0.0 {
        sweep_angle -= std::f64::consts::TAU;
    } else if sweep && sweep_angle < 0.0 {
        sweep_angle += std::f64::consts::TAU;
    }
    if !sweep_angle.is_finite() {
        path.line_to(to);
        return;
    }
    let pieces = (sweep_angle.abs() / std::f64::consts::FRAC_PI_2)
        .ceil()
        .max(1.0);
    let step = sweep_angle / pieces;
    let handle = 4.0 / 3.0 * (step / 4.0).tan();
    let point_at = |theta: f64| -> (Point, Point) {
        let (sin, cos) = theta.sin_cos();
        let point = Point::new(
            cx + rx * cos * cos_phi - ry * sin * sin_phi,
            cy + rx * cos * sin_phi + ry * sin * cos_phi,
        );
        let derivative = Point::new(
            -rx * sin * cos_phi - ry * cos * sin_phi,
            -rx * sin * sin_phi + ry * cos * cos_phi,
        );
        (point, derivative)
    };
    let mut theta = start_angle;
    let (_, mut derivative) = point_at(theta);
    let mut current = from;
    for index in 0..pieces as usize {
        let next_theta = theta + step;
        let (mut next, next_derivative) = point_at(next_theta);
        if index + 1 == pieces as usize {
            next = to;
        }
        let first = current.plus(derivative.scale(handle));
        let second = next.minus(next_derivative.scale(handle));
        path.cubic_to(first, second, next);
        current = next;
        derivative = next_derivative;
        theta = next_theta;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transforms_compose_child_first() {
        let parent = Transform::translate(10.0, 0.0);
        let child = Transform::scale(2.0, 2.0);
        let both = parent.then(&child);
        assert_eq!(both.apply(Point::new(1.0, 1.0)), Point::new(12.0, 2.0));
        let inverse = both.invert().expect("invertible");
        let back = inverse.apply(Point::new(12.0, 2.0));
        assert!((back.x - 1.0).abs() < 1e-12 && (back.y - 1.0).abs() < 1e-12);
    }

    #[test]
    fn flattened_circle_stays_within_tolerance() {
        let circle = Path::ellipse(Point::new(0.0, 0.0), 100.0, 100.0);
        let lines = circle.flatten(&Transform::IDENTITY, 0.1);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].closed);
        for point in &lines[0].points {
            assert!((point.length() - 100.0).abs() < 0.1);
        }
        // Midpoints of each chord stay close too.
        for pair in lines[0].points.windows(2) {
            let middle = pair[0].lerp(pair[1], 0.5);
            assert!(
                (middle.length() - 100.0).abs() < 0.15,
                "{}",
                middle.length()
            );
        }
    }

    #[test]
    fn a_half_arc_ends_where_asked_and_bulges_the_right_way() {
        let mut path = Path::default();
        path.move_to(Point::new(0.0, 0.0));
        arc_to(
            &mut path,
            Point::new(0.0, 0.0),
            10.0,
            10.0,
            0.0,
            false,
            true,
            Point::new(20.0, 0.0),
        );
        let bounds = path.bounds();
        assert!((bounds.right - 20.0).abs() < 1e-9);
        // Sweep set, from left to right: the arc goes through y = -10.
        assert!((bounds.top + 10.0).abs() < 0.01, "{bounds:?}");
        assert!(bounds.bottom.abs() < 1e-9);
    }
}
