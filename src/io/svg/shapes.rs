//! The outlines of the basic shapes and paths, in their own coordinates.

use super::document::Node;
use super::style::{Axis, Context};
use super::values;
use crate::draw::geom::{Path, Point, Rect, Transform, arc_to};

/// Whether an element is a shape or a path.
pub fn is_shape(name: &str) -> bool {
    matches!(
        name,
        "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon"
    )
}

/// The outline of a basic shape or path; `None` when it draws nothing.
pub fn shape_path(node: &Node<'_>, context: &Context) -> Option<Path> {
    let length = |name: &str, axis: Axis| context.length_of(node, name, axis, 0.0);
    // A radius that is missing, `auto`, or negative takes the other's.
    let radius = |name: &str, axis: Axis| {
        context
            .optional_length(node, name, axis)
            .filter(|value| *value >= 0.0)
    };
    let radii = || {
        let (rx, ry) = (radius("rx", Axis::X), radius("ry", Axis::Y));
        Some((rx.or(ry)?, ry.or(rx)?))
    };
    let center = || Point::new(length("cx", Axis::X), length("cy", Axis::Y));
    let mut path = Path::default();
    match node.name.as_ref() {
        "path" => return node.property("d").map(path_property),
        "rect" => {
            let rect = Rect::new(
                length("x", Axis::X),
                length("y", Axis::Y),
                length("width", Axis::X),
                length("height", Axis::Y),
            );
            if rect.is_empty() {
                return None;
            }
            let (rx, ry) = radii().unwrap_or((0.0, 0.0));
            return Some(rounded_rect(
                rect,
                rx.min(rect.width() / 2.0),
                ry.min(rect.height() / 2.0),
            ));
        }
        "circle" => {
            let radius = length("r", Axis::Diagonal);
            return (radius > 0.0).then(|| Path::ellipse(center(), radius, radius));
        }
        "ellipse" => {
            let (rx, ry) = radii()?;
            return (rx > 0.0 && ry > 0.0).then(|| Path::ellipse(center(), rx, ry));
        }
        "line" => {
            path.move_to(Point::new(length("x1", Axis::X), length("y1", Axis::Y)));
            path.line_to(Point::new(length("x2", Axis::X), length("y2", Axis::Y)));
        }
        "polyline" | "polygon" => {
            let numbers = values::numbers(node.attribute("points")?);
            let mut pairs = numbers.chunks_exact(2);
            let first = pairs.next()?;
            path.move_to(Point::new(first[0], first[1]));
            for pair in pairs {
                path.line_to(Point::new(pair[0], pair[1]));
            }
            if node.name == "polygon" {
                path.close();
            }
        }
        _ => return None,
    }
    Some(path)
}

/// The author's own measure of how long a path is (`pathLength`).
pub fn path_length(node: &Node<'_>) -> Option<f64> {
    let length = node.attribute("pathLength")?.trim().parse::<f64>().ok()?;
    (length > 0.0 && length.is_finite()).then_some(length)
}

/// Path data as an attribute, or CSS's `path("...")`.
fn path_property(text: &str) -> Path {
    let data = text
        .strip_prefix("path(")
        .and_then(|rest| rest.strip_suffix(')'))
        .map_or(text, |quoted| quoted.trim().trim_matches(['"', '\'']));
    values::path_data(data)
}

fn rounded_rect(rect: Rect, rx: f64, ry: f64) -> Path {
    let mut path = Path::default();
    let Rect {
        left,
        top,
        right,
        bottom,
    } = rect;
    if !(rx > 0.0 && ry > 0.0) {
        path.move_to(Point::new(left, top));
        path.line_to(Point::new(right, top));
        path.line_to(Point::new(right, bottom));
        path.line_to(Point::new(left, bottom));
        path.close();
        return path;
    }
    // Clockwise from the top left: along each side, then round its corner.
    let corners = [
        (Point::new(right - rx, top), Point::new(right, top + ry)),
        (
            Point::new(right, bottom - ry),
            Point::new(right - rx, bottom),
        ),
        (Point::new(left + rx, bottom), Point::new(left, bottom - ry)),
        (Point::new(left, top + ry), Point::new(left + rx, top)),
    ];
    path.move_to(Point::new(left + rx, top));
    for (from, to) in corners {
        path.line_to(from);
        arc_to(&mut path, from, rx, ry, 0.0, false, true, to);
    }
    path.close();
    path
}

/// The tight bounds of a path once mapped.
pub fn mapped_bounds(path: &Path, transform: &Transform) -> Rect {
    if *transform == Transform::IDENTITY {
        return path.bounds();
    }
    let mut bounds = Rect::EMPTY;
    let size = path
        .control_bounds()
        .transformed(transform)
        .width()
        .max(1e-9);
    for line in path.flatten(transform, size / 1000.0) {
        for point in line.points {
            bounds.include(point);
        }
    }
    bounds
}
