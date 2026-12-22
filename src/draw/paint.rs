//! Paints in device space: a solid colour, or a gradient read through a
//! colour table of 256 steps. Colours are premultiplied, 0 to 1.

use super::geom::{Point, Transform};

/// A colour with straight alpha, each channel 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

impl Color {
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const TRANSPARENT: Color = Color {
        red: 0.0,
        green: 0.0,
        blue: 0.0,
        alpha: 0.0,
    };

    pub const fn rgb(red: u8, green: u8, blue: u8) -> Color {
        Color {
            red: red as f32 / 255.0,
            green: green as f32 / 255.0,
            blue: blue as f32 / 255.0,
            alpha: 1.0,
        }
    }
}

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
pub enum Ramp {
    /// From `start` (t = 0) to `end` (t = 1).
    Linear { start: Point, end: Point },
    /// Circles from the focal point (t = 0) to the outer circle (t = 1).
    Radial {
        center: Point,
        radius: f64,
        focal: Point,
        /// The radius of the circle at t = 0, about the focal point.
        focal_radius: f64,
    },
}

#[derive(Debug, Clone)]
pub struct Gradient {
    /// From device pixels to the gradient's own space.
    pub inverse: Transform,
    pub shape: Ramp,
    pub spread: Spread,
    /// The ramp's colours, shared by every element the gradient paints.
    pub table: std::rc::Rc<[Rgba; 256]>,
}

#[derive(Debug, Clone)]
pub enum Paint {
    Solid(Rgba),
    Gradient(Gradient),
    Pattern(Pattern),
}

/// A pattern's tile, drawn once at device resolution and repeated.
#[derive(Debug, Clone)]
pub struct Pattern {
    /// Premultiplied RGBA, `width` by `height`.
    pub pixels: std::rc::Rc<Vec<f32>>,
    pub width: usize,
    pub height: usize,
    /// From device pixels to the tile's pixels.
    pub inverse: Transform,
    pub opacity: f32,
}

impl Paint {
    /// Multiplies the paint's alpha by `opacity`.
    pub fn fade(&mut self, opacity: f32) {
        match self {
            Paint::Solid(color) => *color = color.map(|channel| channel * opacity),
            Paint::Gradient(gradient) => {
                for entry in std::rc::Rc::make_mut(&mut gradient.table) {
                    *entry = entry.map(|channel| channel * opacity);
                }
            }
            Paint::Pattern(pattern) => pattern.opacity *= opacity,
        }
    }
}

impl Pattern {
    /// The colour at the centre of device pixel `(x, y)`: bilinear
    /// between tile pixels, wrapping at the tile's edges.
    pub fn at(&self, x: f32, y: f32) -> Rgba {
        let point = self.inverse.apply(Point::new(f64::from(x), f64::from(y)));
        let (width, height) = (self.width as f64, self.height as f64);
        let u = (point.x - 0.5).rem_euclid(width);
        let v = (point.y - 0.5).rem_euclid(height);
        let x0 = (u.floor() as usize).min(self.width - 1);
        let y0 = (v.floor() as usize).min(self.height - 1);
        let x1 = (x0 + 1) % self.width;
        let y1 = (y0 + 1) % self.height;
        let fx = (u - u.floor()) as f32;
        let fy = (v - v.floor()) as f32;
        let texel = |x: usize, y: usize| -> &[f32] {
            let at = (y * self.width + x) * 4;
            &self.pixels[at..at + 4]
        };
        let (a, b, c, d) = (texel(x0, y0), texel(x1, y0), texel(x0, y1), texel(x1, y1));
        let mut out = [0.0f32; 4];
        for channel in 0..4 {
            let top = a[channel] + (b[channel] - a[channel]) * fx;
            let bottom = c[channel] + (d[channel] - c[channel]) * fx;
            out[channel] = (top + (bottom - top) * fy) * self.opacity;
        }
        out
    }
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
        shape: Ramp,
        spread: Spread,
        stops: &[Stop],
        opacity: f32,
    ) -> Gradient {
        Gradient::with_table(inverse, shape, spread, ramp_table(stops, opacity))
    }

    /// A gradient whose colour table is already made.
    pub fn with_table(
        inverse: Transform,
        shape: Ramp,
        spread: Spread,
        table: std::rc::Rc<[Rgba; 256]>,
    ) -> Gradient {
        let shape = match shape {
            // A focal point on or outside the circle is moved just inside
            // it, as the specification asks.
            Ramp::Radial {
                center,
                radius,
                focal,
                focal_radius,
            } => {
                let offset = focal.minus(center);
                let distance = offset.length();
                let limit = radius * 0.999;
                let focal = if distance > limit && distance > 0.0 {
                    center.plus(offset.scale(limit / distance))
                } else {
                    focal
                };
                Ramp::Radial {
                    center,
                    radius,
                    focal,
                    focal_radius: focal_radius.min(limit),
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
            Ramp::Linear { start, end } => {
                let direction = end.minus(start);
                let length = direction.dot(direction);
                if length <= 0.0 {
                    1.0
                } else {
                    point.minus(start).dot(direction) / length
                }
            }
            Ramp::Radial {
                center,
                radius,
                focal,
                focal_radius,
            } => radial_t(point, center, radius, focal, focal_radius),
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

/// The colours of `stops` at 256 steps, premultiplied, at `opacity`.
pub fn ramp_table(stops: &[Stop], opacity: f32) -> std::rc::Rc<[Rgba; 256]> {
    let mut table = [[0.0f32; 4]; 256];
    for (index, entry) in table.iter_mut().enumerate() {
        let t = index as f32 / 255.0;
        *entry = premultiply(color_at(stops, t), opacity);
    }
    std::rc::Rc::new(table)
}

/// The largest t whose circle (its centre going from the focal point to
/// the centre, its radius from `focal_radius` to `radius`) passes through
/// `point` and has not shrunk past nothing. Inside the circle at t = 0, t
/// is below 0 and pads with the first stop.
fn radial_t(point: Point, center: Point, radius: f64, focal: Point, focal_radius: f64) -> f64 {
    let toward = center.minus(focal);
    let from_focal = point.minus(focal);
    let growth = radius - focal_radius;
    let a = toward.dot(toward) - growth * growth;
    let b = from_focal.dot(toward) + focal_radius * growth;
    let c = from_focal.dot(from_focal) - focal_radius * focal_radius;
    if a.abs() < 1e-12 {
        if b.abs() < 1e-12 {
            return 0.0;
        }
        return c / (2.0 * b);
    }
    let discriminant = (b * b - a * c).max(0.0);
    let root = discriminant.sqrt();
    let (first, second) = ((b - root) / a, (b + root) / a);
    let grown = |t: f64| focal_radius + t * growth >= 0.0;
    let (low, high) = (first.min(second), first.max(second));
    if grown(high) { high } else { low }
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
            Ramp::Linear {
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
                Ramp::Linear {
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
            Ramp::Radial {
                center: Point::new(50.0, 50.0),
                radius: 50.0,
                focal: Point::new(50.0, 50.0),
                focal_radius: 0.0,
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
            Ramp::Radial {
                center: Point::new(50.0, 50.0),
                radius: 50.0,
                focal: Point::new(30.0, 50.0),
                focal_radius: 0.0,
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
