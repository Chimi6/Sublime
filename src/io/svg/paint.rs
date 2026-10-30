//! Paints in device space: a solid colour, or a gradient read through a
//! colour table of 256 steps. Colours are premultiplied, 0 to 1.

use super::geom::{Point, Transform};
use super::values::Color;

/// A premultiplied colour: red, green, blue, alpha.
pub type Rgba = [f32; 4];

pub fn premultiply(color: Color, opacity: f32) -> Rgba {
    let alpha = (color.alpha * opacity).clamp(0.0, 1.0);
    [
        color.red * alpha,
        color.green * alpha,
        color.blue * alpha,
        alpha,
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spread {
    Pad,
    Reflect,
    Repeat,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// From `start` (t = 0) to `end` (t = 1).
    Linear { start: Point, end: Point },
    /// Circles from the focal point (t = 0) to the outer circle (t = 1).
    Radial {
        center: Point,
        radius: f64,
        focal: Point,
    },
}

#[derive(Debug, Clone)]
pub struct Gradient {
    /// From device pixels to the gradient's own space.
    pub inverse: Transform,
    pub shape: Shape,
    pub spread: Spread,
    pub table: Box<[Rgba; 256]>,
}

#[derive(Debug, Clone)]
pub enum Paint {
    Solid(Rgba),
    Gradient(Gradient),
}

/// A stop: where (0 to 1) and its colour with its opacity applied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stop {
    pub offset: f32,
    pub color: Color,
}

impl Gradient {
    pub fn new(
        inverse: Transform,
        shape: Shape,
        spread: Spread,
        stops: &[Stop],
        opacity: f32,
    ) -> Gradient {
        let mut table = Box::new([[0.0f32; 4]; 256]);
        for (index, entry) in table.iter_mut().enumerate() {
            let t = index as f32 / 255.0;
            *entry = premultiply(color_at(stops, t), opacity);
        }
        let shape = match shape {
            // A focal point on or outside the circle is moved just inside
            // it, as the specification asks.
            Shape::Radial {
                center,
                radius,
                focal,
            } => {
                let offset = focal.minus(center);
                let distance = offset.length();
                let limit = radius * 0.999;
                let focal = if distance > limit && distance > 0.0 {
                    center.plus(offset.scale(limit / distance))
                } else {
                    focal
                };
                Shape::Radial {
                    center,
                    radius,
                    focal,
                }
            }
            linear => linear,
        };
        Gradient {
            inverse,
            shape,
            spread,
            table,
        }
    }

    /// The colour at the centre of device pixel `(x, y)`.
    pub fn at(&self, x: f32, y: f32) -> Rgba {
        let point = self.inverse.apply(Point::new(f64::from(x), f64::from(y)));
        let t = match self.shape {
            Shape::Linear { start, end } => {
                let direction = end.minus(start);
                let length = direction.dot(direction);
                if length <= 0.0 {
                    1.0
                } else {
                    point.minus(start).dot(direction) / length
                }
            }
            Shape::Radial {
                center,
                radius,
                focal,
            } => radial_t(point, center, radius, focal),
        };
        let t = match self.spread {
            Spread::Pad => t.clamp(0.0, 1.0),
            Spread::Repeat => t.rem_euclid(1.0),
            Spread::Reflect => {
                let folded = t.rem_euclid(2.0);
                if folded > 1.0 { 2.0 - folded } else { folded }
            }
        };
        let index = if t.is_finite() {
            (t * 255.0).round() as usize
        } else {
            255
        };
        self.table[index.min(255)]
    }
}

/// The t whose circle (centred on the line from the focal point to the
/// centre, its radius growing from 0 to `radius`) passes through `point`.
fn radial_t(point: Point, center: Point, radius: f64, focal: Point) -> f64 {
    let toward = center.minus(focal);
    let from_focal = point.minus(focal);
    let a = toward.dot(toward) - radius * radius;
    let b = from_focal.dot(toward);
    let c = from_focal.dot(from_focal);
    if a.abs() < 1e-12 {
        if b.abs() < 1e-12 {
            return 0.0;
        }
        return c / (2.0 * b);
    }
    let discriminant = (b * b - a * c).max(0.0);
    (b - discriminant.sqrt()) / a
}

/// Stops are interpolated in sRGB with straight alpha.
fn color_at(stops: &[Stop], t: f32) -> Color {
    let Some(first) = stops.first() else {
        return Color::TRANSPARENT;
    };
    if t <= first.offset {
        return first.color;
    }
    for pair in stops.windows(2) {
        let (low, high) = (pair[0], pair[1]);
        if t <= high.offset {
            let span = high.offset - low.offset;
            if span <= 0.0 {
                return high.color;
            }
            let along = (t - low.offset) / span;
            let mix = |a: f32, b: f32| a + (b - a) * along;
            return Color {
                red: mix(low.color.red, high.color.red),
                green: mix(low.color.green, high.color.green),
                blue: mix(low.color.blue, high.color.blue),
                alpha: mix(low.color.alpha, high.color.alpha),
            };
        }
    }
    stops[stops.len() - 1].color
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops() -> Vec<Stop> {
        vec![
            Stop {
                offset: 0.0,
                color: Color::rgb(0, 0, 0),
            },
            Stop {
                offset: 1.0,
                color: Color::rgb(255, 255, 255),
            },
        ]
    }

    #[test]
    fn a_linear_gradient_runs_from_start_to_end() {
        let gradient = Gradient::new(
            Transform::IDENTITY,
            Shape::Linear {
                start: Point::new(0.0, 0.0),
                end: Point::new(100.0, 0.0),
            },
            Spread::Pad,
            &stops(),
            1.0,
        );
        assert_eq!(gradient.at(0.0, 5.0)[0], 0.0);
        assert!((gradient.at(50.0, 5.0)[0] - 0.5).abs() < 0.01);
        assert_eq!(gradient.at(500.0, 5.0)[0], 1.0);
    }

    #[test]
    fn spread_methods_extend_the_ramp() {
        let make = |spread| {
            Gradient::new(
                Transform::IDENTITY,
                Shape::Linear {
                    start: Point::new(0.0, 0.0),
                    end: Point::new(10.0, 0.0),
                },
                spread,
                &stops(),
                1.0,
            )
        };
        assert!((make(Spread::Repeat).at(12.5, 0.0)[0] - 0.25).abs() < 0.01);
        assert!((make(Spread::Reflect).at(12.5, 0.0)[0] - 0.75).abs() < 0.01);
    }

    #[test]
    fn a_centred_radial_gradient_is_the_distance() {
        let gradient = Gradient::new(
            Transform::IDENTITY,
            Shape::Radial {
                center: Point::new(50.0, 50.0),
                radius: 50.0,
                focal: Point::new(50.0, 50.0),
            },
            Spread::Pad,
            &stops(),
            1.0,
        );
        assert!((gradient.at(75.0, 50.0)[0] - 0.5).abs() < 0.01);
        assert_eq!(gradient.at(50.0, 50.0)[0], 0.0);
        // Off-centre focal point: t is 0 there and 1 on the circle.
        let focal = Gradient::new(
            Transform::IDENTITY,
            Shape::Radial {
                center: Point::new(50.0, 50.0),
                radius: 50.0,
                focal: Point::new(30.0, 50.0),
            },
            Spread::Pad,
            &stops(),
            1.0,
        );
        assert_eq!(focal.at(30.0, 50.0)[0], 0.0);
        assert!((focal.at(99.9, 50.0)[0] - 1.0).abs() < 0.01);
        assert!((focal.at(0.1, 50.0)[0] - 1.0).abs() < 0.01);
    }
}
