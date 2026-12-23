//! Paints in device space: a solid colour, or a gradient read through a
//! colour table of 256 steps. Colours are premultiplied, 0 to 1.

use super::filter::{to_linear, to_srgb};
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
    /// Whether a padded ramp paints before its start and past its end.
    pub extend: [bool; 2],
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
        Gradient::with_table(inverse, shape, spread, ramp_table(stops, opacity, false))
    }

    /// A gradient whose colour table is already made.
    pub fn with_table(
        inverse: Transform,
        shape: Ramp,
        spread: Spread,
        table: std::rc::Rc<[Rgba; 256]>,
    ) -> Gradient {
        Gradient {
            inverse,
            shape,
            spread,
            extend: [true, true],
            table,
        }
    }

    pub fn is_linear(&self) -> bool {
        matches!(self.shape, Ramp::Linear { .. })
    }

    /// The colour at the centre of device pixel `(x, y)`.
    pub fn at(&self, x: f32, y: f32) -> Rgba {
        self.row(x, y).next_color()
    }

    /// The colours from a pixel's centre on, along its row.
    pub fn row(&self, x: f32, y: f32) -> GradientRow<'_> {
        let point = self.inverse.apply(Point::new(f64::from(x), f64::from(y)));
        let step = Point::new(self.inverse.a, self.inverse.b);
        let place = match self.shape {
            Ramp::Linear { start, end } => {
                let direction = end.minus(start);
                let length = direction.dot(direction);
                // With no length, all of it is past the end.
                if length > 0.0 {
                    Place::Along {
                        at: point.minus(start).dot(direction) / length,
                        step: step.dot(direction) / length,
                    }
                } else {
                    Place::Along { at: 1.0, step: 0.0 }
                }
            }
            Ramp::Radial { .. } => Place::Around { at: point, step },
        };
        GradientRow {
            gradient: self,
            place,
        }
    }

    /// Whether anything is painted at `t`.
    fn reaches(&self, t: f64) -> bool {
        (self.extend[0] || t >= 0.0) && (self.extend[1] || t <= 1.0)
    }

    fn color(&self, t: f64) -> Rgba {
        if !self.reaches(t) {
            return [0.0; 4];
        }
        let t = match self.spread {
            Spread::Pad => t.clamp(0.0, 1.0),
            Spread::Repeat => t.rem_euclid(1.0),
            Spread::Reflect => {
                let folded = t.rem_euclid(2.0);
                if folded > 1.0 { 2.0 - folded } else { folded }
            }
        };
        if !t.is_finite() {
            return self.table[255];
        }
        // t is not below 0: half more and a cast round it.
        self.table[((t * 255.0 + 0.5) as usize).min(255)]
    }
}

/// Where a row of pixels is in a gradient: a linear one's t itself moves
/// evenly along it, a radial one's point does.
enum Place {
    Along { at: f64, step: f64 },
    Around { at: Point, step: Point },
}

/// A gradient's colours along a row, pixel by pixel.
pub struct GradientRow<'a> {
    gradient: &'a Gradient,
    place: Place,
}

impl GradientRow<'_> {
    #[inline]
    pub fn next_color(&mut self) -> Rgba {
        match &mut self.place {
            Place::Along { at, step } => {
                let t = *at;
                *at += *step;
                self.gradient.color(t)
            }
            Place::Around { at, step } => {
                let point = *at;
                *at = at.plus(*step);
                let Ramp::Radial {
                    center,
                    radius,
                    focal,
                    focal_radius,
                } = self.gradient.shape
                else {
                    return [0.0; 4];
                };
                let reaches = |t: f64| self.gradient.reaches(t);
                match radial_t(point, center, radius, focal, focal_radius, reaches) {
                    Some(t) => self.gradient.color(t),
                    // Outside the cone the circles sweep nothing is painted.
                    None => [0.0; 4],
                }
            }
        }
    }
}

/// The colours of `stops` at 256 steps, premultiplied, at `opacity`: mixed
/// in sRGB, or in linear light.
pub fn ramp_table(stops: &[Stop], opacity: f32, linear: bool) -> std::rc::Rc<[Rgba; 256]> {
    let convert = |color: Color, curve: fn(f32) -> f32| Color {
        red: curve(color.red),
        green: curve(color.green),
        blue: curve(color.blue),
        alpha: color.alpha,
    };
    let stops: Vec<Stop> = stops
        .iter()
        .map(|stop| Stop {
            offset: stop.offset,
            color: if linear {
                convert(stop.color, to_linear)
            } else {
                stop.color
            },
        })
        .collect();
    let mut table = [[0.0f32; 4]; 256];
    for (index, entry) in table.iter_mut().enumerate() {
        let t = index as f32 / 255.0;
        let mut color = color_at(&stops, t);
        if linear {
            color = convert(color, to_srgb);
        }
        *entry = premultiply(color, opacity);
    }
    std::rc::Rc::new(table)
}

/// The largest t whose circle (its centre going from the focal point to
/// the centre, its radius from `focal_radius` to `radius`) passes through
/// `point` and has not shrunk past nothing; `None` when no circle does,
/// which takes a focal point outside the outer circle.
fn radial_t(
    point: Point,
    center: Point,
    radius: f64,
    focal: Point,
    focal_radius: f64,
    reaches: impl Fn(f64) -> bool,
) -> Option<f64> {
    let toward = center.minus(focal);
    let from_focal = point.minus(focal);
    let growth = radius - focal_radius;
    let a = toward.dot(toward) - growth * growth;
    let b = from_focal.dot(toward) + focal_radius * growth;
    let c = from_focal.dot(from_focal) - focal_radius * focal_radius;
    if growth == 0.0 && toward == Point::default() {
        // Two circles in one: before the first, and past the last.
        return Some(if c < 0.0 { 0.0 } else { 1.0 });
    }
    let grown = |t: &f64| focal_radius + t * growth >= 0.0 && reaches(*t);
    if a.abs() < 1e-9 * (radius * radius) {
        // The focal point lies on the outer circle.
        return Some(c / (2.0 * b)).filter(|t| t.is_finite() && grown(t));
    }
    let discriminant = b * b - a * c;
    if discriminant < 0.0 {
        return None;
    }
    let root = discriminant.sqrt();
    let (first, second) = ((b - root) / a, (b + root) / a);
    [first.max(second), first.min(second)]
        .into_iter()
        .find(grown)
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
