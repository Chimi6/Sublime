//! What a fill covers, kept as written (a path and the map to the device,
//! or a stroke's path and style) and turned into edges only when a band
//! of rows is drawn. A drawing of thousands of shapes then holds their
//! control points rather than every flattened line, and a shape outside a
//! band costs nothing there.

use std::rc::Rc;

use super::geom::{Path, Point, Polyline, Rect, Segment, Transform};
use super::raster::Edges;
use super::stroke::{LineCap, LineJoin, StrokeStyle, stroke};
use crate::limits::DRAW_POINTS;

/// How far a flattened curve may stray from the true one, in device pixels.
pub const TOLERANCE: f64 = 0.1;

pub enum Geometry {
    /// A path's interior, mapped to the device.
    Fill {
        path: Rc<Path>,
        transform: Transform,
    },
    /// A path's stroke: outlined in the path's own space (so a scale or
    /// skew changes its width as it should), then mapped.
    Stroke {
        path: Rc<Path>,
        transform: Transform,
        style: Rc<StrokeStyle>,
    },
    /// A polygon already in device pixels (a clip's rectangle).
    Polygon(Vec<Point>),
}

pub struct Shape {
    pub geometry: Geometry,
    /// Bounds in device pixels that hold the shape (not always tightly).
    pub bounds: Rect,
}

impl Shape {
    /// The same shape again; its path is shared.
    pub fn copy(&self) -> Shape {
        let geometry = match &self.geometry {
            Geometry::Fill { path, transform } => Geometry::Fill {
                path: Rc::clone(path),
                transform: *transform,
            },
            Geometry::Stroke {
                path,
                transform,
                style,
            } => Geometry::Stroke {
                path: Rc::clone(path),
                transform: *transform,
                style: Rc::clone(style),
            },
            Geometry::Polygon(points) => Geometry::Polygon(points.clone()),
        };
        Shape {
            geometry,
            bounds: self.bounds,
        }
    }

    pub fn fill(path: Rc<Path>, transform: Transform) -> Shape {
        let bounds = mapped_control_bounds(&path, &transform);
        Shape {
            geometry: Geometry::Fill { path, transform },
            bounds,
        }
    }

    pub fn stroke(path: Rc<Path>, transform: Transform, style: Rc<StrokeStyle>) -> Shape {
        let control = mapped_control_bounds(&path, &transform);
        // As far as a stroke reaches past the path: half its width, times
        // the miter limit for miters and the diagonal for square caps.
        let mut reach: f64 = 1.0;
        if matches!(style.join, LineJoin::Miter | LineJoin::MiterClip) {
            reach = reach.max(style.miter_limit);
        }
        if style.cap == LineCap::Square {
            reach = reach.max(std::f64::consts::SQRT_2);
        }
        let margin = style.width / 2.0 * reach * transform.max_scale() + 1.0;
        let bounds = Rect {
            left: control.left - margin,
            top: control.top - margin,
            right: control.right + margin,
            bottom: control.bottom + margin,
        };
        Shape {
            geometry: Geometry::Stroke {
                path,
                transform,
                style,
            },
            bounds,
        }
    }

    /// A polygon in device pixels.
    pub fn polygon(points: Vec<Point>) -> Shape {
        let mut bounds = Rect::EMPTY;
        for point in &points {
            bounds.include(*point);
        }
        Shape {
            geometry: Geometry::Polygon(points),
            bounds,
        }
    }

    /// A rectangle in user space, mapped.
    pub fn rect(rect: Rect, transform: &Transform) -> Shape {
        let corners = rect
            .corners()
            .iter()
            .map(|corner| transform.apply(*corner))
            .collect();
        Shape::polygon(corners)
    }

    /// The shape's edges, written into `edges` (whose memory is reused);
    /// false when there are more than `limits::DRAW_POINTS`, and what is
    /// written is only some of them.
    pub fn edges_into(&self, edges: &mut Edges) -> bool {
        edges.clear();
        let mut is_whole = true;
        match &self.geometry {
            Geometry::Fill { path, transform } => {
                let lines = path.flatten(transform, TOLERANCE);
                is_whole = is_within(&lines);
                for line in lines {
                    edges.add_polygon(line.points.into_iter());
                }
            }
            Geometry::Stroke {
                path,
                transform,
                style,
            } => {
                let tolerance = TOLERANCE / transform.max_scale().max(1e-9);
                let lines = path.flatten(&Transform::IDENTITY, tolerance);
                let polygons = stroke(&lines, style, tolerance);
                is_whole = is_within(&lines) && polygons.is_some();
                for polygon in polygons.unwrap_or_default() {
                    edges.add_polygon(polygon.iter().map(|point| transform.apply(*point)));
                }
            }
            Geometry::Polygon(points) => edges.add_polygon(points.iter().copied()),
        }
        edges.finish();
        is_whole
    }

    /// The shape's bounds as drawn, exactly (it is flattened to find them).
    pub fn exact_bounds(&self) -> Rect {
        let mut edges = Edges::default();
        self.edges_into(&mut edges);
        edges.bounds()
    }
}

/// Whether a flattened path was not cut short.
fn is_within(lines: &[Polyline]) -> bool {
    let points: usize = lines.iter().map(|line| line.points.len()).sum();
    points < DRAW_POINTS
}

/// The bounds of a path's points and control points once mapped.
fn mapped_control_bounds(path: &Path, transform: &Transform) -> Rect {
    let mut bounds = Rect::EMPTY;
    let mut include = |point: Point| bounds.include(transform.apply(point));
    for segment in &path.segments {
        match *segment {
            Segment::Move(point) | Segment::Line(point) => include(point),
            Segment::Quad(control, end) => {
                include(control);
                include(end);
            }
            Segment::Cubic(first, second, end) => {
                include(first);
                include(second);
                include(end);
            }
            Segment::Close => {}
        }
    }
    bounds
}
