//! Filters: a drawing turned into pixels, then worked on by a chain of
//! effects (SVG's filter primitives), each reading the source or earlier
//! results. Pixels are premultiplied floats, in sRGB or in linear light
//! as each step asks. Sizes and distances are in device pixels: whoever
//! builds the chain has scaled them.

use std::cell::RefCell;
use std::rc::Rc;

use super::blend::{Blend, blend};
use super::geom::{Rect, Transform};
use super::list::Item;
use super::paint::Rgba;
use super::raster::Region;

/// A drawing put through a filter.
pub struct Filtered {
    pub items: Vec<Item>,
    pub steps: Vec<Step>,
    /// The pixels worked on; nothing outside them shows.
    pub region: Region,
    /// From the filter's pixels to the device's when they differ: a
    /// filter works on an upright grid, and its result is then turned.
    pub placement: Option<Transform>,
    /// Where the result lies on the device.
    pub bounds: Rect,
    /// How many rows away a pixel of the source can still show, so that
    /// some rows are worked out without the rest; `None` when any can.
    pub reach: Option<usize>,
    /// The floats it may hold while it runs. The caller has made the
    /// region coarse enough for them.
    pub allowance: usize,
    /// The rows last worked out, kept until past the last band that
    /// shows the result.
    pub result: RefCell<Option<Worked>>,
}

/// Rows of a filter's result, and where they are. Premultiplied, sixteen
/// bits a channel: half the memory of floats, and far finer than what is
/// written.
pub struct Worked {
    pub region: Region,
    pub pixels: Vec<u16>,
}

impl Worked {
    pub fn new(region: Region, pixels: &[f32]) -> Worked {
        let narrow = |value: &f32| (value.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16;
        Worked {
            region,
            pixels: pixels.iter().map(narrow).collect(),
        }
    }

    /// What it holds, in floats.
    pub fn floats(&self) -> usize {
        self.pixels.len() / 2
    }

    /// A channel's value back as a float.
    #[inline]
    pub fn wide(value: u16) -> f32 {
        f32::from(value) * (1.0 / 65535.0)
    }
}

impl Filtered {
    /// The part of the region to work out when `rows` of the result (the
    /// first, and the one past the last) are asked for, and the part of
    /// that which is then right: all of it when it may be held, or as many
    /// rows as may be, with those around them that show in them.
    pub fn part(&self, rows: (i32, i32)) -> (Region, Region) {
        let whole = self.region;
        let row_floats = (whole.width * 4 * layers(&self.steps)).max(1);
        let most_rows = self.allowance / row_floats;
        let Some(reach) = self.reach.filter(|_| whole.height > most_rows) else {
            return (whole, whole);
        };
        let first = rows.0.max(whole.top);
        let asked = (rows.1 - first).max(1) as usize;
        let right = asked.max(most_rows.saturating_sub(2 * reach));
        let around = |rows: usize| {
            Region {
                top: first - rows as i32,
                height: right + 2 * rows,
                ..whole
            }
            .intersect(&whole)
        };
        (around(reach), around(0))
    }
}

/// How many layers the size of the region are held while `steps` run: the
/// source, a step's input, result and working copy, and the results later
/// steps still read.
pub fn layers(steps: &[Step]) -> usize {
    4 + most_kept(steps)
}

/// Passes over the steps that only hand on a picture: a transparent flood,
/// and a blend with nothing (design tools begin every filter with both).
/// `region` is what is worked on.
pub fn simplify(steps: &mut [Step], region: Region) {
    // What each step's result is, when it is another's.
    let mut same: Vec<Input> = Vec::with_capacity(steps.len());
    for index in 0..steps.len() {
        for at in 0..steps[index].inputs.len() {
            if let Input::Step(read) = steps[index].inputs[at] {
                steps[index].inputs[at] = same[read];
            }
        }
        let step = &steps[index];
        let shown = step.region.intersect(&region);
        let holds = |input: Input| match input {
            Input::Step(read) => {
                let made = steps[read].region.intersect(&region);
                made.intersect(&shown) == made
            }
            Input::Nothing => true,
            Input::Source | Input::SourceAlpha => shown == region,
        };
        let only = match (&step.effect, step.inputs.as_slice()) {
            (Effect::Flood(color), _) if color[3] <= 0.0 => Some(Input::Nothing),
            (Effect::Blend(_), [Input::Nothing, other] | [other, Input::Nothing]) => Some(*other),
            _ => None,
        };
        same.push(
            only.filter(|input| holds(*input))
                .unwrap_or(Input::Step(index)),
        );
    }
}

/// Where a step reads from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Source,
    SourceAlpha,
    /// The result of an earlier step.
    Step(usize),
    /// Transparent black: an input there is no picture of.
    Nothing,
}

pub struct Step {
    pub effect: Effect,
    pub inputs: Vec<Input>,
    /// Where the step writes; the rest of its result is transparent.
    pub region: Region,
    /// Whether it works in linear light.
    pub linear: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Operator {
    Over,
    In,
    Out,
    Atop,
    Xor,
    Lighter,
    Arithmetic([f32; 4]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeMode {
    Duplicate,
    Wrap,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Light {
    /// The direction toward the light.
    Distant([f32; 3]),
    Point([f32; 3]),
    Spot {
        at: [f32; 3],
        /// The unit vector the cone points along.
        toward: [f32; 3],
        exponent: f32,
        /// The cosine of the cone's half angle, when it is limited.
        cone: Option<f32>,
    },
}

pub enum Effect {
    /// Standard deviations across and down.
    Blur(f64, f64),
    Offset(f64, f64),
    /// A premultiplied colour, in the step's own light.
    Flood(Rgba),
    Merge,
    Blend(Blend),
    Composite(Operator),
    /// Four rows of five, on straight colour.
    ColorMatrix(Box<[f32; 20]>),
    /// A curve of 256 steps for each straight channel.
    Transfer(Box<[[f32; 256]; 4]>),
    Morphology {
        radius_x: f64,
        radius_y: f64,
        dilate: bool,
    },
    /// Repeats what the input shows in a region.
    Tile(Region),
    Turbulence {
        /// From device pixels to the noise's own space.
        inverse: Transform,
        frequency: (f64, f64),
        octaves: u32,
        seed: i32,
        fractal: bool,
        /// The tile to wrap at, in the noise's space.
        stitch: Option<Rect>,
    },
    Convolve {
        columns: usize,
        rows: usize,
        /// Already divided by the divisor, in reading order.
        kernel: Vec<f32>,
        bias: f32,
        target: (usize, usize),
        edges: EdgeMode,
        preserve_alpha: bool,
    },
    Displace {
        scale_x: f64,
        scale_y: f64,
        /// Which of the second input's channels moves x, and y.
        channels: (usize, usize),
    },
    Drawing(Vec<Item>),
    Lighting {
        light: Light,
        surface_scale: f32,
        /// The diffuse or specular constant.
        constant: f32,
        /// The specular exponent; diffuse light without one.
        exponent: Option<f32>,
        color: [f32; 3],
    },
}

/// Straight sRGB to linear light, for a channel from 0 to 1.
pub fn to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

pub fn to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// A curve from 0 to 1 read by interpolating a table.
struct Curve(Vec<f32>);

const CURVE_STEPS: usize = 4096;

impl Curve {
    fn new(curve: fn(f32) -> f32) -> Curve {
        Curve(
            (0..=CURVE_STEPS + 1)
                .map(|step| curve(step as f32 / CURVE_STEPS as f32))
                .collect(),
        )
    }

    fn at(&self, value: f32) -> f32 {
        let place = value.clamp(0.0, 1.0) * CURVE_STEPS as f32;
        let step = place as usize;
        let (low, high) = (self.0[step], self.0[step + 1]);
        low + (high - low) * (place - step as f32)
    }
}

/// Applies `change` to the straight colour of every pixel.
fn on_straight(pixels: &mut [f32], change: impl Fn([f32; 4]) -> [f32; 4]) {
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = pixel[3];
        let straight = if alpha > 0.0 {
            [pixel[0] / alpha, pixel[1] / alpha, pixel[2] / alpha, alpha]
        } else {
            [0.0; 4]
        };
        let [red, green, blue, alpha] = change(straight).map(|value| value.clamp(0.0, 1.0));
        pixel.copy_from_slice(&[red * alpha, green * alpha, blue * alpha, alpha]);
    }
}

fn convert(pixels: &mut [f32], curve: &Curve) {
    on_straight(pixels, |[red, green, blue, alpha]| {
        [curve.at(red), curve.at(green), curve.at(blue), alpha]
    });
}

/// A result and whether it is in linear light.
type Picture = (Rc<Vec<f32>>, bool);

/// The last step that reads each step's result: 0 when none does.
fn last_uses(steps: &[Step]) -> Vec<usize> {
    let mut last_use = vec![0; steps.len()];
    // From the end, so that what only an unread step reads is unread too.
    for (index, step) in steps.iter().enumerate().rev() {
        if last_use[index] == 0 && index + 1 != steps.len() {
            continue;
        }
        for input in &step.inputs {
            if let Input::Step(read) = input {
                last_use[*read] = last_use[*read].max(index);
            }
        }
    }
    last_use
}

/// What a pixel of the result takes, in pixels painted: the steps that
/// are worked out, as each was timed.
pub fn effort(steps: &[Step]) -> usize {
    let last_use = last_uses(steps);
    let mut total = 0;
    for (index, step) in steps.iter().enumerate() {
        if last_use[index] == 0 && index + 1 != steps.len() {
            continue;
        }
        let taps = |deviation: f64| match deviation {
            small if small < BOX_FROM => 2 * (small * 3.0).ceil() as usize + 1,
            _ => 5,
        };
        total += match &step.effect {
            Effect::Blur(across, down) => 1 + taps(*across) + taps(*down),
            Effect::Offset(..) | Effect::Flood(_) | Effect::Drawing(_) => 2,
            Effect::Merge => 2 + 2 * step.inputs.len(),
            Effect::Blend(Blend::Normal) | Effect::Composite(_) | Effect::ColorMatrix(_) => 4,
            Effect::Blend(_) => 10,
            Effect::Displace { .. } => 6,
            Effect::Transfer(_) | Effect::Morphology { .. } | Effect::Tile(_) => 17,
            Effect::Lighting { exponent, .. } => 22 + 14 * usize::from(exponent.is_some()),
            Effect::Convolve { kernel, .. } => 4 + kernel.len() * 3 / 2,
            Effect::Turbulence { octaves, .. } => 14 + 20 * *octaves as usize,
        };
        // An input in the other light is converted.
        for input in &step.inputs {
            let is_linear = match input {
                Input::Step(read) => steps[*read].linear,
                Input::Source => false,
                Input::SourceAlpha | Input::Nothing => step.linear,
            };
            total += 7 * usize::from(is_linear != step.linear);
        }
    }
    total
}

/// The most results kept for later steps while `steps` run.
fn most_kept(steps: &[Step]) -> usize {
    let last_use = last_uses(steps);
    let mut ending = vec![0usize; steps.len()];
    let mut held = 0;
    let mut most = 0;
    for (index, last) in last_use.iter().enumerate() {
        held -= ending[index];
        if *last > index {
            held += 1;
            ending[*last] += 1;
        }
        most = most.max(held);
    }
    most
}

/// Runs `steps` over `source`, a layer laid out as `region`; `draw` turns
/// items into such a layer. The last step's result, in sRGB.
pub fn run(
    steps: &[Step],
    region: Region,
    source: Vec<f32>,
    draw: &mut dyn FnMut(&[Item]) -> Vec<f32>,
) -> Rc<Vec<f32>> {
    let mut runner = Runner {
        region,
        source: Rc::new(source),
        results: Vec::new(),
        linear: Curve::new(to_linear),
        srgb: Curve::new(to_srgb),
    };
    // A result is let go after the last step that reads it, and one that
    // nothing reads is not worked out.
    let last_use = last_uses(steps);
    for (index, step) in steps.iter().enumerate() {
        if last_use[index] == 0 && index + 1 != steps.len() {
            runner.results.push(None);
            continue;
        }
        let mut pixels = match &step.effect {
            Effect::Drawing(items) => {
                let mut pixels = draw(items);
                if step.linear {
                    convert(&mut pixels, &runner.linear);
                }
                pixels
            }
            effect => runner.apply(effect, step),
        };
        clear_outside(&mut pixels, region, step.region);
        runner.results.push(Some((Rc::new(pixels), step.linear)));
        for (read, last) in last_use.iter().enumerate().take(index) {
            if *last == index {
                runner.results[read] = None;
            }
        }
    }
    let last = runner.results.pop().flatten();
    let Some((mut pixels, linear)) = last else {
        return Rc::new(vec![0.0; region.width * region.height * 4]);
    };
    if linear {
        convert(&mut Rc::make_mut(&mut pixels)[..], &runner.srgb);
    }
    pixels
}

/// Makes the pixels of a layer laid out as `frame` transparent outside
/// `kept`.
fn clear_outside(pixels: &mut [f32], frame: Region, kept: Region) {
    let kept = kept.intersect(&frame);
    if kept == frame {
        return;
    }
    let left = (kept.left - frame.left).max(0) as usize * 4;
    let right = left + kept.width * 4;
    for (row, line) in pixels.chunks_exact_mut(frame.width * 4).enumerate() {
        let y = frame.top + row as i32;
        if kept.is_empty() || y < kept.top || y >= kept.bottom() {
            line.fill(0.0);
        } else {
            line[..left].fill(0.0);
            line[right..].fill(0.0);
        }
    }
}

struct Runner {
    region: Region,
    source: Rc<Vec<f32>>,
    results: Vec<Option<Picture>>,
    linear: Curve,
    srgb: Curve,
}

impl Runner {
    /// An input's pixels in the light a step works in.
    fn input(&self, step: &Step, index: usize) -> Rc<Vec<f32>> {
        let blank = || Rc::new(vec![0.0; self.region.width * self.region.height * 4]);
        let (mut pixels, linear) = match step.inputs.get(index) {
            Some(Input::Source) => (Rc::clone(&self.source), false),
            Some(Input::SourceAlpha) => {
                let mut pixels = self.source.as_ref().clone();
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel[..3].fill(0.0);
                }
                (Rc::new(pixels), step.linear)
            }
            Some(Input::Step(read)) => match self.results.get(*read) {
                Some(Some((pixels, linear))) => (Rc::clone(pixels), *linear),
                _ => (blank(), step.linear),
            },
            Some(Input::Nothing) | None => (blank(), step.linear),
        };
        if linear != step.linear {
            let curve = if step.linear {
                &self.linear
            } else {
                &self.srgb
            };
            convert(&mut Rc::make_mut(&mut pixels)[..], curve);
        }
        pixels
    }

    /// An input to change in place.
    fn own_input(&self, step: &Step, index: usize) -> Vec<f32> {
        Rc::unwrap_or_clone(self.input(step, index))
    }

    fn apply(&self, effect: &Effect, step: &Step) -> Vec<f32> {
        let (width, height) = (self.region.width, self.region.height);
        match effect {
            // Drawn by the caller, which has the means to.
            Effect::Drawing(_) => Vec::new(),
            Effect::Blur(across, down) => {
                blur(self.own_input(step, 0), width, height, *across, *down)
            }
            Effect::Offset(dx, dy) => offset(&self.input(step, 0), width, height, *dx, *dy),
            Effect::Flood(color) => {
                let mut pixels = vec![0.0; width * height * 4];
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel.copy_from_slice(color);
                }
                pixels
            }
            Effect::Merge => {
                let mut pixels = vec![0.0; width * height * 4];
                for index in 0..step.inputs.len() {
                    let layer = self.input(step, index);
                    for (below, above) in pixels.chunks_exact_mut(4).zip(layer.chunks_exact(4)) {
                        let keep = 1.0 - above[3];
                        for channel in 0..4 {
                            below[channel] = above[channel] + below[channel] * keep;
                        }
                    }
                }
                pixels
            }
            Effect::Blend(mode) => {
                let above = self.input(step, 0);
                let mut below = self.own_input(step, 1);
                for (below, above) in below.chunks_exact_mut(4).zip(above.chunks_exact(4)) {
                    blend(*mode, [above[0], above[1], above[2], above[3]], below);
                }
                below
            }
            Effect::Composite(operator) => {
                let above = self.input(step, 0);
                let mut below = self.own_input(step, 1);
                for (below, above) in below.chunks_exact_mut(4).zip(above.chunks_exact(4)) {
                    composite(*operator, above, below);
                }
                below
            }
            Effect::ColorMatrix(matrix) => {
                let mut pixels = self.own_input(step, 0);
                on_straight(&mut pixels, |[red, green, blue, alpha]| {
                    let row = |at: usize| {
                        matrix[at] * red
                            + matrix[at + 1] * green
                            + matrix[at + 2] * blue
                            + matrix[at + 3] * alpha
                            + matrix[at + 4]
                    };
                    [row(0), row(5), row(10), row(15)]
                });
                pixels
            }
            Effect::Transfer(curves) => {
                let mut pixels = self.own_input(step, 0);
                on_straight(&mut pixels, |straight| {
                    let mut out = straight;
                    for (value, curve) in out.iter_mut().zip(curves.iter()) {
                        let place = value.clamp(0.0, 1.0) * 255.0;
                        let low = place as usize;
                        let high = (low + 1).min(255);
                        *value = curve[low] + (curve[high] - curve[low]) * (place - low as f32);
                    }
                    out
                });
                pixels
            }
            Effect::Morphology {
                radius_x,
                radius_y,
                dilate,
            } => {
                let (across, down) = (radius_x.round() as usize, radius_y.round() as usize);
                let pixels = extremes(&self.input(step, 0), width, height, across, *dilate, false);
                extremes(&pixels, width, height, down, *dilate, true)
            }
            Effect::Tile(tile) => self.tile(&self.input(step, 0), *tile),
            Effect::Turbulence {
                inverse,
                frequency,
                octaves,
                seed,
                fractal,
                stitch,
            } => {
                let noise = Turbulence::new(*seed);
                let mut pixels = vec![0.0; width * height * 4];
                for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
                    let x = self.region.left as f64 + (index % width) as f64;
                    let y = self.region.top as f64 + (index / width) as f64;
                    let point = inverse.apply(super::geom::Point::new(x, y));
                    let mut color = [0.0f32; 4];
                    for (channel, value) in color.iter_mut().enumerate() {
                        let sum = noise.sum(
                            channel,
                            (point.x, point.y),
                            *frequency,
                            *octaves,
                            *fractal,
                            *stitch,
                        );
                        *value = if *fractal { (sum + 1.0) / 2.0 } else { sum } as f32;
                    }
                    let [red, green, blue, alpha] = color.map(|value| value.clamp(0.0, 1.0));
                    pixel.copy_from_slice(&[red * alpha, green * alpha, blue * alpha, alpha]);
                }
                pixels
            }
            Effect::Convolve {
                columns,
                rows,
                kernel,
                bias,
                target,
                edges,
                preserve_alpha,
            } => {
                let mut source = self.own_input(step, 0);
                if *preserve_alpha {
                    for pixel in source.chunks_exact_mut(4) {
                        if pixel[3] > 0.0 {
                            for channel in 0..3 {
                                pixel[channel] /= pixel[3];
                            }
                        }
                    }
                }
                let place = |at: i64, size: usize| -> Option<usize> {
                    let size = size as i64;
                    match edges {
                        EdgeMode::Duplicate => Some(at.clamp(0, size - 1) as usize),
                        EdgeMode::Wrap => Some(at.rem_euclid(size) as usize),
                        EdgeMode::None => (0..size).contains(&at).then_some(at as usize),
                    }
                };
                let mut pixels = vec![0.0; width * height * 4];
                for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
                    let (x, y) = ((index % width) as i64, (index / width) as i64);
                    let mut sum = [0.0f32; 4];
                    for row in 0..*rows {
                        let Some(from_y) = place(y - target.1 as i64 + row as i64, height) else {
                            continue;
                        };
                        for column in 0..*columns {
                            let from_x = place(x - target.0 as i64 + column as i64, width);
                            let Some(from_x) = from_x else {
                                continue;
                            };
                            // The kernel is applied turned by half a turn.
                            let weight = kernel[(rows - 1 - row) * columns + columns - 1 - column];
                            let at = (from_y * width + from_x) * 4;
                            for (channel, total) in sum.iter_mut().enumerate() {
                                *total += source[at + channel] * weight;
                            }
                        }
                    }
                    let alpha = if *preserve_alpha {
                        source[index * 4 + 3]
                    } else {
                        (sum[3] + bias).clamp(0.0, 1.0)
                    };
                    for channel in 0..3 {
                        pixel[channel] = if *preserve_alpha {
                            (sum[channel] + bias).clamp(0.0, 1.0) * alpha
                        } else {
                            (sum[channel] + bias * alpha).clamp(0.0, alpha)
                        };
                    }
                    pixel[3] = alpha;
                }
                pixels
            }
            Effect::Displace {
                scale_x,
                scale_y,
                channels,
            } => {
                let source = self.input(step, 0);
                let map = self.input(step, 1);
                let mut pixels = vec![0.0; width * height * 4];
                for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
                    let moved = &map[index * 4..index * 4 + 4];
                    let shift = |channel: usize| {
                        let value = match (channel, moved[3] > 0.0) {
                            (3, _) => moved[3],
                            (_, true) => moved[channel] / moved[3],
                            (_, false) => 0.0,
                        };
                        f64::from(value) - 0.5
                    };
                    let x = (index % width) as f64 + scale_x * shift(channels.0);
                    let y = (index / width) as f64 + scale_y * shift(channels.1);
                    let (x, y) = (x.round(), y.round());
                    if x >= 0.0 && y >= 0.0 && x < width as f64 && y < height as f64 {
                        let at = (y as usize * width + x as usize) * 4;
                        pixel.copy_from_slice(&source[at..at + 4]);
                    }
                }
                pixels
            }
            Effect::Lighting {
                light,
                surface_scale,
                constant,
                exponent,
                color,
            } => {
                let source = self.input(step, 0);
                self.lighting(&source, light, *surface_scale, *constant, *exponent, *color)
            }
        }
    }

    fn tile(&self, source: &[f32], tile: Region) -> Vec<f32> {
        let (width, height) = (self.region.width, self.region.height);
        let mut pixels = vec![0.0; width * height * 4];
        let tile_left = tile.left - self.region.left;
        let tile_top = tile.top - self.region.top;
        if tile.is_empty() {
            return pixels;
        }
        for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let x = (index % width) as i32 - tile_left;
            let y = (index / width) as i32 - tile_top;
            let from_x = x.rem_euclid(tile.width as i32) + tile_left;
            let from_y = y.rem_euclid(tile.height as i32) + tile_top;
            if from_x >= 0 && from_y >= 0 && from_x < width as i32 && from_y < height as i32 {
                let at = (from_y as usize * width + from_x as usize) * 4;
                pixel.copy_from_slice(&source[at..at + 4]);
            }
        }
        pixels
    }

    /// The light a surface whose height is the source's alpha sends back.
    fn lighting(
        &self,
        source: &[f32],
        light: &Light,
        surface_scale: f32,
        constant: f32,
        exponent: Option<f32>,
        color: [f32; 3],
    ) -> Vec<f32> {
        let (width, height) = (self.region.width, self.region.height);
        let alpha_at = |x: i64, y: i64| {
            let x = x.clamp(0, width as i64 - 1) as usize;
            let y = y.clamp(0, height as i64 - 1) as usize;
            source[(y * width + x) * 4 + 3]
        };
        let mut pixels = vec![0.0; width * height * 4];
        for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let (x, y) = ((index % width) as i64, (index / width) as i64);
            // Sobel's operator, one-sided at the edges as the
            // specification's table has it.
            let slope = |before: (i64, i64), after: (i64, i64), along: (i64, i64), size: usize| {
                let at = x * before.0.abs() + y * before.1.abs();
                let low = if at > 0 { 1 } else { 0 };
                let high = if at + 1 < size as i64 { 1 } else { 0 };
                let across = x * along.0 + y * along.1;
                let limit = if along.0 == 1 { width } else { height } as i64;
                let mut sum = 0.0;
                let mut weights = 0.0;
                for (step, weight) in [(-1i64, 1.0f32), (0, 2.0), (1, 1.0)] {
                    if across + step < 0 || across + step >= limit {
                        continue;
                    }
                    let near = alpha_at(
                        x + before.0 * low + along.0 * step,
                        y + before.1 * low + along.1 * step,
                    );
                    let far = alpha_at(
                        x + after.0 * high + along.0 * step,
                        y + after.1 * high + along.1 * step,
                    );
                    sum += (far - near) * weight;
                    weights += weight;
                }
                let span = (low + high) as f32;
                if span > 0.0 {
                    2.0 * sum / (weights * span)
                } else {
                    0.0
                }
            };
            let normal = normalized([
                -surface_scale * slope((-1, 0), (1, 0), (0, 1), width),
                -surface_scale * slope((0, -1), (0, 1), (1, 0), height),
                1.0,
            ]);
            let here = [
                (self.region.left as i64 + x) as f32,
                (self.region.top as i64 + y) as f32,
                surface_scale * alpha_at(x, y),
            ];
            let from =
                |at: [f32; 3]| normalized([at[0] - here[0], at[1] - here[1], at[2] - here[2]]);
            let (toward_light, strength) = match light {
                Light::Distant(direction) => (*direction, 1.0),
                Light::Point(at) => (from(*at), 1.0),
                Light::Spot {
                    at,
                    toward,
                    exponent,
                    cone,
                } => {
                    let ray = from(*at);
                    let facing = -dot(ray, *toward);
                    let outside = cone.is_some_and(|cone| facing < cone);
                    let strength = if facing <= 0.0 || outside {
                        0.0
                    } else {
                        facing.powf(*exponent)
                    };
                    (ray, strength)
                }
            };
            let amount = match exponent {
                None => constant * dot(normal, toward_light).max(0.0),
                Some(exponent) => {
                    // Halfway between the light and the eye, which looks
                    // straight down.
                    let half =
                        normalized([toward_light[0], toward_light[1], toward_light[2] + 1.0]);
                    constant * dot(normal, half).max(0.0).powf(exponent)
                }
            };
            let lit = color.map(|channel| (channel * amount * strength).clamp(0.0, 1.0));
            let alpha = match exponent {
                None => 1.0,
                Some(_) => lit[0].max(lit[1]).max(lit[2]),
            };
            pixel.copy_from_slice(&[lit[0], lit[1], lit[2], alpha]);
        }
        pixels
    }
}

fn dot(first: [f32; 3], second: [f32; 3]) -> f32 {
    first[0] * second[0] + first[1] * second[1] + first[2] * second[2]
}

/// The vector at length one (itself when it has none).
pub fn normalized(vector: [f32; 3]) -> [f32; 3] {
    let length = dot(vector, vector).sqrt();
    if length > 0.0 {
        vector.map(|part| part / length)
    } else {
        vector
    }
}

fn composite(operator: Operator, above: &[f32], below: &mut [f32]) {
    let (above_alpha, below_alpha) = (above[3], below[3]);
    if let Operator::Arithmetic([k1, k2, k3, k4]) = operator {
        for channel in (0..4).rev() {
            let (a, b) = (above[channel], below[channel]);
            let value = (k1 * a * b + k2 * a + k3 * b + k4).clamp(0.0, 1.0);
            // Premultiplied: no channel past the alpha, found first.
            below[channel] = if channel == 3 {
                value
            } else {
                value.min(below[3])
            };
        }
        return;
    }
    let (keep_above, keep_below) = match operator {
        Operator::Over => (1.0, 1.0 - above_alpha),
        Operator::In => (below_alpha, 0.0),
        Operator::Out => (1.0 - below_alpha, 0.0),
        Operator::Atop => (below_alpha, 1.0 - above_alpha),
        Operator::Xor => (1.0 - below_alpha, 1.0 - above_alpha),
        Operator::Lighter | Operator::Arithmetic(_) => (1.0, 1.0),
    };
    for channel in 0..4 {
        below[channel] = (above[channel] * keep_above + below[channel] * keep_below).min(1.0);
    }
}

fn offset(source: &[f32], width: usize, height: usize, dx: f64, dy: f64) -> Vec<f32> {
    let mut pixels = vec![0.0; source.len()];
    let (dx, dy) = (dx.round(), dy.round());
    if dx.abs() >= width as f64 || dy.abs() >= height as f64 {
        return pixels;
    }
    let (dx, dy) = (dx as i64, dy as i64);
    let kept = width - dx.unsigned_abs() as usize;
    let to = dx.max(0) as usize * 4;
    let from = (-dx).max(0) as usize * 4;
    for row in 0..height {
        let source_row = row as i64 - dy;
        if !(0..height as i64).contains(&source_row) {
            continue;
        }
        let source_start = source_row as usize * width * 4 + from;
        let start = row * width * 4 + to;
        pixels[start..start + kept * 4]
            .copy_from_slice(&source[source_start..source_start + kept * 4]);
    }
    pixels
}

/// From this deviation on, three box blurs stand for the Gaussian, as the
/// specification allows; below it the kernel itself is applied.
const BOX_FROM: f64 = 2.0;

/// A Gaussian blur of the given deviations; one of zero (or less) leaves
/// its direction sharp.
fn blur(pixels: Vec<f32>, width: usize, height: usize, across: f64, down: f64) -> Vec<f32> {
    let mut pixels = pixels;
    let mut spare = vec![0.0f32; pixels.len()];
    for (deviation, vertical) in [(across, false), (down, true)] {
        if deviation.is_nan() || deviation <= 0.0 {
            continue;
        }
        if deviation >= BOX_FROM {
            let size = (deviation * 3.0 * std::f64::consts::TAU.sqrt() / 4.0 + 0.5).floor();
            let size = size.min((width.max(height) * 2) as f64) as usize;
            // An even box sits half a pixel off: once to each side, and
            // the third a pixel wider and centred.
            let boxes = if size % 2 == 1 {
                [(size, size / 2); 3]
            } else {
                [(size, size / 2), (size, size / 2 - 1), (size + 1, size / 2)]
            };
            for (size, before) in boxes {
                box_blur(&pixels, &mut spare, width, height, size, before, vertical);
                std::mem::swap(&mut pixels, &mut spare);
            }
        } else {
            let reach = (deviation * 3.0).ceil() as usize;
            let mut kernel: Vec<f32> = (0..=2 * reach)
                .map(|at| {
                    let distance = at as f64 - reach as f64;
                    (-distance * distance / (2.0 * deviation * deviation)).exp() as f32
                })
                .collect();
            let total: f32 = kernel.iter().sum();
            kernel.iter_mut().for_each(|weight| *weight /= total);
            gauss(&pixels, &mut spare, width, height, &kernel, vertical);
            std::mem::swap(&mut pixels, &mut spare);
        }
    }
    pixels
}

fn gauss(
    source: &[f32],
    out: &mut [f32],
    width: usize,
    height: usize,
    kernel: &[f32],
    vertical: bool,
) {
    out.fill(0.0);
    let reach = (kernel.len() / 2) as i64;
    let stride = width * 4;
    for (at, weight) in kernel.iter().enumerate() {
        let shift = at as i64 - reach;
        for row in 0..height {
            let from_row = if vertical {
                row as i64 + shift
            } else {
                row as i64
            };
            if !(0..height as i64).contains(&from_row) {
                continue;
            }
            let line = &source[from_row as usize * stride..(from_row as usize + 1) * stride];
            let target = &mut out[row * stride..(row + 1) * stride];
            let moved = if vertical { 0 } else { shift };
            let skip = (moved.unsigned_abs() as usize * 4).min(stride);
            let (to, from) = if moved >= 0 {
                (&mut target[..stride - skip], &line[skip..])
            } else {
                (&mut target[skip..], &line[..stride - skip])
            };
            for (total, value) in to.iter_mut().zip(from) {
                *total += value * weight;
            }
        }
    }
}

/// The mean of `size` pixels, `before` of them ahead of each pixel; the
/// pixels beyond the edges are transparent.
fn box_blur(
    source: &[f32],
    out: &mut [f32],
    width: usize,
    height: usize,
    size: usize,
    before: usize,
    vertical: bool,
) {
    let share = 1.0 / size as f64;
    let after = size - before;
    let stride = width * 4;
    if vertical {
        // Whole rows at a time: running sums for every column.
        let mut sums = vec![0.0f64; stride];
        for row in 0..after.min(height) {
            for (sum, value) in sums.iter_mut().zip(&source[row * stride..]) {
                *sum += f64::from(*value);
            }
        }
        for row in 0..height {
            for (target, sum) in out[row * stride..(row + 1) * stride].iter_mut().zip(&sums) {
                *target = (*sum * share) as f32;
            }
            if row + after < height {
                for (sum, value) in sums.iter_mut().zip(&source[(row + after) * stride..]) {
                    *sum += f64::from(*value);
                }
            }
            if row >= before {
                for (sum, value) in sums.iter_mut().zip(&source[(row - before) * stride..]) {
                    *sum -= f64::from(*value);
                }
            }
        }
        return;
    }
    for (line, target) in source
        .chunks_exact(stride)
        .zip(out.chunks_exact_mut(stride))
    {
        let mut sums = [0.0f64; 4];
        let add = |sums: &mut [f64; 4], x: usize, sign: f64| {
            for (sum, value) in sums.iter_mut().zip(&line[x * 4..x * 4 + 4]) {
                *sum += f64::from(*value) * sign;
            }
        };
        for x in 0..after.min(width) {
            add(&mut sums, x, 1.0);
        }
        for x in 0..width {
            for (value, sum) in target[x * 4..x * 4 + 4].iter_mut().zip(&sums) {
                *value = (*sum * share) as f32;
            }
            if x + after < width {
                add(&mut sums, x + after, 1.0);
            }
            if x >= before {
                add(&mut sums, x - before, -1.0);
            }
        }
    }
}

/// The largest (or smallest) of each channel among the pixels within
/// `radius` along one direction. Pixels beyond the edges are transparent.
/// The block method of van Herk: three comparisons a pixel, whatever the
/// radius.
fn extremes(
    source: &[f32],
    width: usize,
    height: usize,
    radius: usize,
    largest: bool,
    vertical: bool,
) -> Vec<f32> {
    if radius == 0 {
        return source.to_vec();
    }
    let pick = |first: f32, second: f32| {
        if largest {
            first.max(second)
        } else {
            first.min(second)
        }
    };
    let (length, lines) = if vertical {
        (height, width)
    } else {
        (width, height)
    };
    let radius = radius.min(length);
    let window = 2 * radius + 1;
    // The line with `radius` transparent pixels on each side.
    let padded = length + 2 * radius;
    let mut line = vec![[0.0f32; 4]; padded];
    let mut forward = line.clone();
    let mut backward = line.clone();
    let mut out = vec![0.0f32; source.len()];
    for index in 0..lines {
        let place = |at: usize| {
            if vertical {
                (at * width + index) * 4
            } else {
                (index * width + at) * 4
            }
        };
        for at in 0..length {
            let from = place(at);
            line[at + radius].copy_from_slice(&source[from..from + 4]);
        }
        for at in 0..padded {
            forward[at] = line[at];
            if at % window != 0 {
                for channel in 0..4 {
                    forward[at][channel] = pick(forward[at - 1][channel], line[at][channel]);
                }
            }
        }
        for at in (0..padded).rev() {
            backward[at] = line[at];
            if (at + 1) % window != 0 && at + 1 < padded {
                for channel in 0..4 {
                    backward[at][channel] = pick(backward[at + 1][channel], line[at][channel]);
                }
            }
        }
        for at in 0..length {
            let to = place(at);
            for channel in 0..4 {
                out[to + channel] = pick(backward[at][channel], forward[at + 2 * radius][channel]);
            }
        }
    }
    out
}

const LATTICE: usize = 0x100;
const MASK: usize = 0xff;

/// Perlin's noise as the specification's reference code makes it, so the
/// same seed gives the same pattern everywhere.
struct Turbulence {
    lattice: Vec<usize>,
    gradients: Vec<[[f64; 2]; LATTICE + LATTICE + 2]>,
}

impl Turbulence {
    fn new(seed: i32) -> Turbulence {
        const MODULUS: i64 = 2_147_483_647;
        let mut seed = i64::from(seed);
        if seed <= 0 {
            seed = -(seed % (MODULUS - 1)) + 1;
        }
        let mut state = seed.min(MODULUS - 1);
        let mut random = || {
            state = 16_807 * (state % 127_773) - 2_836 * (state / 127_773);
            if state <= 0 {
                state += MODULUS;
            }
            state
        };
        let mut lattice: Vec<usize> = vec![0; LATTICE + LATTICE + 2];
        let mut gradients = vec![[[0.0; 2]; LATTICE + LATTICE + 2]; 4];
        for channel in &mut gradients {
            for index in 0..LATTICE {
                lattice[index] = index;
                let size = LATTICE as i64;
                let mut gradient = [0.0; 2];
                for part in &mut gradient {
                    *part = (random() % (size + size) - size) as f64 / size as f64;
                }
                let length = gradient[0].hypot(gradient[1]);
                if length > 0.0 {
                    gradient = gradient.map(|part| part / length);
                }
                channel[index] = gradient;
            }
        }
        for index in (1..LATTICE).rev() {
            let other = (random() % LATTICE as i64) as usize;
            lattice.swap(index, other);
        }
        for index in 0..LATTICE + 2 {
            lattice[LATTICE + index] = lattice[index];
            for channel in &mut gradients {
                channel[LATTICE + index] = channel[index];
            }
        }
        Turbulence { lattice, gradients }
    }

    /// One octave at a point; `stitch` holds the width, height, and the
    /// lattice columns and rows to wrap at.
    fn noise(&self, channel: usize, (x, y): (f64, f64), stitch: Option<[i64; 4]>) -> f64 {
        const FAR: f64 = 4096.0;
        let split = |value: f64| {
            let shifted = value + FAR;
            let whole = shifted.floor();
            (whole as i64, shifted - whole)
        };
        let (mut left, across) = split(x);
        let (mut top, down) = split(y);
        let (mut right, mut bottom) = (left + 1, top + 1);
        if let Some([width, height, wrap_x, wrap_y]) = stitch {
            for (cell, size, wrap) in [
                (&mut left, width, wrap_x),
                (&mut right, width, wrap_x),
                (&mut top, height, wrap_y),
                (&mut bottom, height, wrap_y),
            ] {
                if *cell >= wrap {
                    *cell -= size;
                }
            }
        }
        let cell = |value: i64| value as usize & MASK;
        let first = self.lattice[cell(left)];
        let second = self.lattice[cell(right)];
        let at = |column: usize, row: i64| self.lattice[column + cell(row)];
        let ease = |value: f64| value * value * (3.0 - 2.0 * value);
        let (sx, sy) = (ease(across), ease(down));
        let reach = |corner: usize, dx: f64, dy: f64| {
            let gradient = self.gradients[channel][corner];
            dx * gradient[0] + dy * gradient[1]
        };
        let mix = |low: f64, high: f64, along: f64| low + (high - low) * along;
        let upper = mix(
            reach(at(first, top), across, down),
            reach(at(second, top), across - 1.0, down),
            sx,
        );
        let lower = mix(
            reach(at(first, bottom), across, down - 1.0),
            reach(at(second, bottom), across - 1.0, down - 1.0),
            sx,
        );
        mix(upper, lower, sy)
    }

    fn sum(
        &self,
        channel: usize,
        point: (f64, f64),
        frequency: (f64, f64),
        octaves: u32,
        fractal: bool,
        stitch: Option<Rect>,
    ) -> f64 {
        let (mut fx, mut fy) = frequency;
        let mut wrap = None;
        if let Some(tile) = stitch {
            // Frequencies nudged so that the tile holds whole cells.
            let fit = |frequency: f64, size: f64| {
                if frequency == 0.0 || size <= 0.0 {
                    return frequency;
                }
                let low = (size * frequency).floor() / size;
                let high = (size * frequency).ceil() / size;
                if low > 0.0 && frequency / low < high / frequency {
                    low
                } else {
                    high
                }
            };
            fx = fit(fx, tile.width());
            fy = fit(fy, tile.height());
            let cells = |size: f64, frequency: f64| (size * frequency + 0.5) as i64;
            let width = cells(tile.width(), fx);
            let height = cells(tile.height(), fy);
            wrap = Some([
                width,
                height,
                (tile.left * fx + 4096.0) as i64 + width,
                (tile.top * fy + 4096.0) as i64 + height,
            ]);
        }
        let mut at = (point.0 * fx, point.1 * fy);
        let mut ratio = 1.0;
        let mut sum = 0.0;
        for _ in 0..octaves {
            let noise = self.noise(channel, at, wrap);
            sum += if fractal { noise } else { noise.abs() } / ratio;
            at = (at.0 * 2.0, at.1 * 2.0);
            ratio *= 2.0;
            if let Some([width, height, wrap_x, wrap_y]) = &mut wrap {
                *width *= 2;
                *wrap_x = 2 * *wrap_x - 4096;
                *height *= 2;
                *wrap_y = 2 * *wrap_y - 4096;
            }
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGION: Region = Region {
        left: 0,
        top: 0,
        width: 21,
        height: 21,
    };

    /// One opaque white pixel in the middle.
    fn dot_source() -> Vec<f32> {
        let mut pixels = vec![0.0; 21 * 21 * 4];
        let middle = (10 * 21 + 10) * 4;
        pixels[middle..middle + 4].fill(1.0);
        pixels
    }

    fn apply(effect: Effect) -> Rc<Vec<f32>> {
        let step = Step {
            effect,
            inputs: vec![Input::Source],
            region: REGION,
            linear: false,
        };
        run(&[step], REGION, dot_source(), &mut |_| Vec::new())
    }

    #[test]
    fn a_transparent_flood_and_a_blend_with_it_are_passed_over() {
        let region = Region {
            left: 0,
            top: 0,
            width: 4,
            height: 4,
        };
        let step = |effect, inputs| Step {
            effect,
            inputs,
            region,
            linear: false,
        };
        let mut steps = [
            step(Effect::Flood([0.0; 4]), vec![]),
            step(
                Effect::Blend(Blend::Normal),
                vec![Input::Source, Input::Step(0)],
            ),
            step(Effect::Offset(1.0, 0.0), vec![Input::Step(1)]),
        ];
        simplify(&mut steps, region);
        assert_eq!(steps[2].inputs, [Input::Source]);
        assert_eq!(effort(&steps), 2);
    }

    #[test]
    fn a_blur_keeps_the_total_and_the_centre() {
        for deviation in [0.7, 1.9, 2.0, 2.4] {
            let pixels = apply(Effect::Blur(deviation, deviation));
            let mut total = 0.0;
            let mut mean = (0.0, 0.0);
            for (index, pixel) in pixels.chunks_exact(4).enumerate() {
                total += pixel[3];
                mean.0 += pixel[3] * (index % 21) as f32;
                mean.1 += pixel[3] * (index / 21) as f32;
            }
            assert!((total - 1.0).abs() < 0.01, "{deviation}: {total}");
            assert!((mean.0 / total - 10.0).abs() < 0.01, "{deviation}");
            assert!((mean.1 / total - 10.0).abs() < 0.01, "{deviation}");
        }
    }

    #[test]
    fn dilating_a_pixel_makes_a_block_and_eroding_removes_it() {
        let covered = |dilate| {
            apply(Effect::Morphology {
                radius_x: 2.0,
                radius_y: 1.0,
                dilate,
            })
            .chunks_exact(4)
            .filter(|pixel| pixel[3] == 1.0)
            .count()
        };
        assert_eq!(covered(true), 15);
        assert_eq!(covered(false), 0);
    }

    #[test]
    fn an_offset_moves_whole_pixels_and_drops_what_leaves() {
        let pixels = apply(Effect::Offset(3.0, -2.0));
        assert_eq!(pixels[(8 * 21 + 13) * 4 + 3], 1.0);
        let gone = apply(Effect::Offset(11.0, 0.0));
        assert!(gone.iter().all(|value| *value == 0.0));
    }

    #[test]
    fn the_curves_undo_each_other() {
        for step in 0..=255 {
            let value = step as f32 / 255.0;
            let there = Curve::new(to_linear).at(value);
            let back = Curve::new(to_srgb).at(there);
            assert!((back - value).abs() < 0.002, "{value} {back}");
        }
    }
}
