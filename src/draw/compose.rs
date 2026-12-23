//! Draws a scene a band of rows at a time and hands each finished row to
//! the sink, so a large picture is never held whole: every item is
//! rasterized again for each band it touches. Colours are premultiplied
//! floats while drawing and straight eight-bit RGBA when written.

use std::rc::Rc;

use super::blend::{Blend, blend};
use super::filter::{self, Filtered, Worked, to_linear};
use super::geom::{Point, Rect, Transform};
use super::list::{Clip, Group, Item, Mask, Picture, Sampling};
use super::paint::{Paint, Rgba};
use super::raster::{Edges, FillRule, Rasterizer, Region};
use super::shape::{Geometry, Shape};
use crate::image::ColorType;
use crate::io::png::RowSink;
use crate::limits::Budget;

/// About how many floats a band holds (four a pixel): 4 MB of them.
const BAND_FLOATS: usize = 1 << 20;

/// The most filter results kept between bands, in floats (96 MB). Past
/// that a result is worked out again for the next band.
const KEPT: usize = 24 << 20;

/// Why a drawing was not finished.
#[derive(Debug)]
pub enum DrawError {
    Io(std::io::Error),
    /// It asks for more work than any real drawing does.
    TooMuch,
}

impl From<std::io::Error> for DrawError {
    fn from(error: std::io::Error) -> DrawError {
        DrawError::Io(error)
    }
}

/// Draws `items` into a transparent premultiplied buffer `width` by
/// `height` (a pattern's tile). The work comes out of `budget`, which the
/// whole drawing shares; its layers hold at most `floats`.
pub fn render_items(
    items: &[Item],
    width: usize,
    height: usize,
    budget: &mut Budget,
    floats: usize,
) -> Result<Vec<f32>, DrawError> {
    let frame = Region {
        left: 0,
        top: 0,
        width,
        height,
    };
    let mut pixels = vec![0.0f32; width * height * 4];
    let mut composer = Composer::new(*budget, floats);
    composer.draw(items, &mut pixels, frame, frame);
    *budget = composer.budget;
    composer.finished()?;
    Ok(pixels)
}

/// Draws `items` on a canvas `width` by `height` pixels into `sink`,
/// within `budget`, its layers and filters holding at most `floats`.
pub fn render(
    items: &[Item],
    canvas: (u32, u32),
    budget: Budget,
    floats: usize,
    sink: &mut dyn RowSink,
) -> Result<(), DrawError> {
    sink.start(canvas.0, canvas.1, ColorType::Rgba)?;
    let mut bands = Bands::new(canvas, budget, floats);
    while bands.next(items, sink)? {}
    Ok(())
}

/// A drawing under way, a band of rows at a time, so that its caller can
/// stop between two of them.
pub struct Bands {
    composer: Composer,
    width: usize,
    height: usize,
    /// Rows in a whole band.
    rows: usize,
    top: usize,
    canvas: Vec<f32>,
    out: Vec<u8>,
    /// Whether what is drawn is set on white in the end.
    on_paper: bool,
}

impl Bands {
    pub fn new(canvas: (u32, u32), budget: Budget, floats: usize) -> Bands {
        let (width, height) = (canvas.0 as usize, canvas.1 as usize);
        let rows = (BAND_FLOATS / (width * 4).max(1)).clamp(1, height.max(1));
        Bands {
            composer: Composer::new(budget, floats),
            width,
            height,
            rows,
            top: 0,
            canvas: vec![0.0f32; width * rows * 4],
            out: vec![0u8; width * 4],
            on_paper: false,
        }
    }

    /// Sets the drawing on white once each band of it is done: what is
    /// drawn first meets nothing beneath it, and the rows are opaque.
    pub fn on_paper(mut self) -> Bands {
        self.on_paper = true;
        self
    }

    /// Draws the next band's rows into `sink`; false once all are.
    pub fn next(&mut self, items: &[Item], sink: &mut dyn RowSink) -> Result<bool, DrawError> {
        if self.top >= self.height {
            return Ok(false);
        }
        let width = self.width;
        let band_rows = self.rows.min(self.height - self.top);
        let frame = Region {
            left: 0,
            top: self.top as i32,
            width,
            height: band_rows,
        };
        let pixels = &mut self.canvas[..width * band_rows * 4];
        pixels.fill(0.0);
        self.composer.clips.clear();
        self.composer.draw(items, pixels, frame, frame);
        self.composer.finished()?;
        for source in pixels.chunks_exact(width * 4) {
            if self.on_paper {
                set_on_white(source, &mut self.out);
            } else {
                unpremultiply(source, &mut self.out);
            }
            sink.row(&self.out)?;
        }
        self.top += band_rows;
        Ok(self.top < self.height)
    }
}

/// A row of premultiplied floats on white, as opaque eight-bit RGBA.
fn set_on_white(source: &[f32], out: &mut [u8]) {
    for (pixel, bytes) in source.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let bare = 1.0 - pixel[3];
        bytes[0] = ((pixel[0] + bare) * 255.0 + 0.5) as u8;
        bytes[1] = ((pixel[1] + bare) * 255.0 + 0.5) as u8;
        bytes[2] = ((pixel[2] + bare) * 255.0 + 0.5) as u8;
        bytes[3] = 255;
    }
}

/// A row of premultiplied floats as straight eight-bit RGBA.
fn unpremultiply(source: &[f32], out: &mut [u8]) {
    // Every channel is within 0 and 1, so adding a half and casting rounds.
    for (pixel, bytes) in source.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let alpha = pixel[3];
        let scale = if alpha >= 1.0 {
            255.0
        } else if alpha < 0.5 / 255.0 {
            bytes.fill(0);
            continue;
        } else {
            255.0 / alpha
        };
        bytes[0] = (pixel[0] * scale + 0.5) as u8;
        bytes[1] = (pixel[1] * scale + 0.5) as u8;
        bytes[2] = (pixel[2] * scale + 0.5) as u8;
        bytes[3] = (alpha * 255.0 + 0.5) as u8;
    }
}

/// A shape's coverage over a region, and where each row of it is not zero.
#[derive(Default)]
struct Coverage {
    values: Vec<f32>,
    spans: Vec<(usize, usize)>,
}

impl Coverage {
    /// How many pixels are covered, wholly or in part.
    fn painted(&self) -> usize {
        self.spans.iter().map(|(first, past)| past - first).sum()
    }
}

/// What a pixel of a paint costs beyond one of a solid colour.
fn paint_cost(paint: &Paint) -> usize {
    match paint {
        Paint::Solid(_) => 0,
        Paint::Gradient(gradient) if gradient.is_linear() => 1,
        Paint::Gradient(_) => 3,
        Paint::Pattern(_) => 8,
    }
}

struct Composer {
    rasterizer: Rasterizer,
    /// The edges of the shape being drawn, rebuilt for each.
    edges: Edges,
    /// Spare buffers for coverage and layers, reused across items.
    spare_coverage: Vec<Coverage>,
    spare_layers: Vec<Vec<f32>>,
    /// The work left, and whether it ran out: what was to be drawn after
    /// that was not.
    budget: Budget,
    exhausted: bool,
    /// The floats in layers in use, and in filter results being kept.
    held: usize,
    kept: usize,
    /// The most of both together.
    most: usize,
    /// The last clips worked out for shapes that carry one, each with the
    /// region it was worked out over: neighbours mostly share theirs.
    clips: Vec<(Rc<Clip>, Region, Coverage)>,
}

/// How many clips are kept.
const CLIPS: usize = 4;

impl Composer {
    fn new(budget: Budget, most: usize) -> Composer {
        Composer {
            rasterizer: Rasterizer::default(),
            edges: Edges::default(),
            spare_coverage: Vec::new(),
            spare_layers: Vec::new(),
            budget,
            exhausted: false,
            held: 0,
            kept: 0,
            most,
            clips: Vec::new(),
        }
    }

    /// Whether everything asked for was drawn.
    fn finished(&self) -> Result<(), DrawError> {
        if self.exhausted {
            return Err(DrawError::TooMuch);
        }
        Ok(())
    }

    /// Takes `units` of work; false when there is none left for them.
    fn work(&mut self, units: usize) -> bool {
        self.exhausted |= self.budget.take(units as u64).is_err();
        !self.exhausted
    }

    /// The coverage of `shape` over `region`, its edges built for it.
    fn cover(&mut self, shape: &Shape, rule: FillRule, region: Region, coverage: &mut Coverage) {
        // Going over a region costs far less than painting it.
        if !self.work(region.width * region.height / 8 + 16) {
            coverage.values.clear();
            coverage.values.resize(region.width * region.height, 0.0);
            coverage.spans.clear();
            coverage.spans.resize(region.height, (0, 0));
            return;
        }
        // Outlines are made anew for every band: a stroke's costs more.
        self.exhausted |= !shape.edges_into(&mut self.edges);
        let line_cost = match shape.geometry {
            Geometry::Stroke { .. } => 16,
            _ => 4,
        };
        let lines = self.edges.line_count() * line_cost;
        if !self.work(lines) {
            self.edges.clear();
        }
        let Coverage { values, spans } = coverage;
        let left = self.budget.left();
        let crossed = self
            .rasterizer
            .fill(&self.edges, rule, region, left, values, spans);
        self.work(crossed);
        let painted = coverage.painted();
        self.work(painted);
    }

    /// Cuts `coverage` (laid out as `region`) by a clip, which is worked
    /// out over the whole of `limit` and kept for the next shape.
    fn cut(&mut self, clip: &Rc<Clip>, region: Region, limit: Region, coverage: &mut Coverage) {
        let bounds = clip.bounds();
        let whole = limit.intersect(&Region::around(
            bounds.left,
            bounds.top,
            bounds.right,
            bounds.bottom,
        ));
        let known = self
            .clips
            .iter()
            .position(|(known, over, _)| Rc::ptr_eq(known, clip) && *over == whole);
        let kept = match known {
            Some(at) => self.clips.remove(at),
            None => {
                let mut made = if self.clips.len() >= CLIPS {
                    self.clips.remove(0).2
                } else {
                    self.coverage_buffer()
                };
                self.clip_coverage(clip, whole, &mut made);
                (Rc::clone(clip), whole, made)
            }
        };
        let shared = region.intersect(&whole);
        self.work(region.width * region.height / 8);
        let columns = (shared.left - region.left) as usize;
        for row in 0..region.height {
            let line = &mut coverage.values[row * region.width..(row + 1) * region.width];
            let y = region.top + row as i32;
            if shared.is_empty() || y < shared.top || y >= shared.bottom() {
                line.fill(0.0);
                coverage.spans[row] = (0, 0);
                continue;
            }
            let from = (y - whole.top) as usize * whole.width + (shared.left - whole.left) as usize;
            let cuts = &kept.2.values[from..from + shared.width];
            line[..columns].fill(0.0);
            line[columns + shared.width..].fill(0.0);
            for (value, cut) in line[columns..].iter_mut().zip(cuts) {
                *value *= cut;
            }
            let (first, past) = coverage.spans[row];
            let first = first.max(columns);
            coverage.spans[row] = (first, past.min(columns + shared.width).max(first));
        }
        self.clips.push(kept);
    }

    fn coverage_buffer(&mut self) -> Coverage {
        self.spare_coverage.pop().unwrap_or_default()
    }

    /// A transparent layer the size of `frame`, from the spares; `None`
    /// when the layers in use already hold more than any drawing needs.
    fn layer(&mut self, frame: Region) -> Option<Vec<f32>> {
        let size = frame.width * frame.height * 4;
        if !self.hold(size) {
            return None;
        }
        let mut layer = self.spare_layers.pop().unwrap_or_default();
        layer.clear();
        layer.resize(size, 0.0);
        Some(layer)
    }

    /// Counts `floats` more as held; false when they are too many.
    fn hold(&mut self, floats: usize) -> bool {
        self.exhausted |= self.held + self.kept + floats > self.most;
        if !self.exhausted {
            self.held += floats;
        }
        !self.exhausted
    }

    fn let_go(&mut self, layer: Vec<f32>) {
        self.held = self.held.saturating_sub(layer.len());
        if layer.len() <= 2 * BAND_FLOATS {
            self.spare_layers.push(layer);
        }
    }

    /// Draws `items` onto `target` (a buffer laid out as `frame`), touching
    /// only the pixels of `limit`.
    fn draw(&mut self, items: &[Item], target: &mut [f32], frame: Region, limit: Region) {
        for item in items {
            if self.exhausted {
                return;
            }
            let bounds = item.bounds();
            let region = limit.intersect(&Region::around(
                bounds.left,
                bounds.top,
                bounds.right,
                bounds.bottom,
            ));
            if let Item::Filtered(filtered) = item {
                self.filtered(filtered, target, frame, region, limit);
                continue;
            }
            if region.is_empty() {
                continue;
            }
            match item {
                Item::Fill(fill) => {
                    let mut coverage = self.coverage_buffer();
                    self.cover(&fill.shape, fill.rule, region, &mut coverage);
                    if self.exhausted {
                        return;
                    }
                    if let Some(clip) = &fill.clip {
                        self.cut(clip, region, limit, &mut coverage);
                    }
                    let mixing = if fill.blend == Blend::Normal { 0 } else { 8 };
                    self.work(coverage.painted() * (paint_cost(&fill.paint) + mixing));
                    if fill.blend == Blend::Normal {
                        paint_region(&fill.paint, &coverage, target, frame, region);
                    } else {
                        blend_region(fill.blend, &fill.paint, &coverage, target, frame, region);
                    }
                    self.spare_coverage.push(coverage);
                }
                Item::Picture(picture) => {
                    let mut coverage = self.coverage_buffer();
                    self.cover(&picture.area, FillRule::NonZero, region, &mut coverage);
                    if let Some(clip) = &picture.clip {
                        self.cut(clip, region, limit, &mut coverage);
                    }
                    // Sixteen texels are mixed for each smooth pixel.
                    let cost = match picture.sampling {
                        Sampling::Nearest => 8,
                        Sampling::Linear => 14,
                        Sampling::Cubic => 40,
                    };
                    if !self.work(coverage.painted() * cost) {
                        return;
                    }
                    draw_picture(picture, &coverage, target, frame, region);
                    self.spare_coverage.push(coverage);
                }
                Item::Group(group) => self.group(group, target, frame, region),
                Item::Filtered(_) => {}
            }
        }
    }

    /// Draws a filtered drawing's pixels, working them out when this is
    /// the first of its rows and letting them go after its last.
    fn filtered(
        &mut self,
        filtered: &Filtered,
        target: &mut [f32],
        frame: Region,
        region: Region,
        limit: Region,
    ) {
        if !region.is_empty() {
            let inverse = filtered.placement.and_then(|placed| placed.invert());
            let rows = rows_read(region, inverse.as_ref(), filtered.region);
            let kept = filtered.result.borrow_mut().take();
            let has_rows = |made: &Worked| {
                rows.0 >= made.region.top.min(rows.1) && rows.1 <= made.region.bottom()
            };
            let made = match kept {
                Some(made) if has_rows(&made) => made,
                old => {
                    self.kept -= old.map_or(0, |old| old.floats());
                    let made = self.run_filter(filtered, rows);
                    self.kept += made.floats();
                    made
                }
            };
            // One that is scaled or turned is mixed from four pixels.
            let cost = match &inverse {
                None => 1,
                Some(inverse) if inverse.b == 0.0 && inverse.c == 0.0 => 3,
                Some(_) => 12,
            };
            self.work(region.width * region.height * cost);
            let source = made.region;
            let pixels = &made.pixels;
            match inverse {
                None => {
                    let region = region.intersect(&source);
                    for row in 0..region.height {
                        let y = region.top + row as i32;
                        let from = ((y - source.top) as usize * source.width
                            + (region.left - source.left) as usize)
                            * 4;
                        let line = &pixels[from..from + region.width * 4];
                        for (dst, src) in row_of(target, frame, region, row)
                            .chunks_exact_mut(4)
                            .zip(line.chunks_exact(4))
                        {
                            let color = std::array::from_fn(|at| Worked::wide(src[at]));
                            paint_over(dst, &color, 1.0);
                        }
                    }
                }
                Some(inverse) if inverse.b == 0.0 && inverse.c == 0.0 => {
                    enlarge(pixels, source, &inverse, target, frame, region);
                }
                Some(inverse) => {
                    for row in 0..region.height {
                        let y = f64::from(region.top + row as i32) + 0.5;
                        for (column, dst) in row_of(target, frame, region, row)
                            .chunks_exact_mut(4)
                            .enumerate()
                        {
                            let x = f64::from(region.left + column as i32) + 0.5;
                            let point = inverse.apply(Point::new(x, y));
                            let color = between(pixels, source, point);
                            paint_over(dst, &color, 1.0);
                        }
                    }
                }
            }
            if self.kept <= KEPT {
                *filtered.result.borrow_mut() = Some(made);
            } else {
                self.kept -= made.floats();
            }
        }
        if filtered.bounds.bottom <= f64::from(limit.bottom())
            && let Some(made) = filtered.result.borrow_mut().take()
        {
            self.kept -= made.floats();
        }
    }

    /// Works out a filter's result: at least `rows` of it.
    fn run_filter(&mut self, filtered: &Filtered, rows: (i32, i32)) -> Worked {
        let (region, right) = filtered.part(rows);
        let area = region.width * region.height;
        let effort = filter::effort(&filtered.steps);
        let held = filter::layers(&filtered.steps) * 4 * area;
        if !self.work(area.saturating_mul(effort)) || !self.hold(held) {
            // Nothing is drawn of it: the drawing is given up.
            return Worked {
                region: Region { height: 0, ..right },
                pixels: Vec::new(),
            };
        }
        let mut layer = vec![0.0; area * 4];
        self.draw(&filtered.items, &mut layer, region, region);
        let pixels = filter::run(&filtered.steps, region, layer, &mut |items| {
            let mut layer = vec![0.0; area * 4];
            self.draw(items, &mut layer, region, region);
            layer
        });
        self.held -= held;
        let row = region.width * 4;
        let skip = (right.top - region.top) as usize * row;
        Worked::new(right, &pixels[skip..skip + right.height * row])
    }

    fn group(&mut self, group: &Group, target: &mut [f32], frame: Region, region: Region) {
        // The layer covers only the group's part of the band.
        let cost = if group.blend == Blend::Normal { 2 } else { 10 };
        self.work(region.width * region.height * cost);
        let Some(mut layer) = self.layer(region) else {
            return;
        };
        let is_on_backdrop = !group.isolated && group.blend == Blend::Normal;
        if is_on_backdrop {
            for (row, line) in layer.chunks_exact_mut(region.width * 4).enumerate() {
                line.copy_from_slice(row_of(target, frame, region, row));
            }
        }
        self.draw(&group.items, &mut layer, region, region);
        // What lets the layer through, pixel by pixel over the region.
        let mut factors = self.coverage_buffer();
        let factor = &mut factors.values;
        factor.clear();
        factor.resize(region.width * region.height, group.opacity);
        if let Some(clip) = &group.clip {
            let mut coverage = self.coverage_buffer();
            self.clip_coverage(clip, region, &mut coverage);
            for (value, cover) in factor.iter_mut().zip(&coverage.values) {
                *value *= cover;
            }
            self.spare_coverage.push(coverage);
        }
        if let Some(mask) = &group.mask {
            let mut coverage = self.coverage_buffer();
            self.mask_coverage(mask, region, &mut coverage);
            for (value, cover) in factor.iter_mut().zip(&coverage.values) {
                *value *= cover;
            }
            self.spare_coverage.push(coverage);
        }
        for row in 0..region.height {
            let source = &layer[row * region.width * 4..(row + 1) * region.width * 4];
            let destination = row_of(target, frame, region, row);
            let factors = &factor[row * region.width..(row + 1) * region.width];
            if is_on_backdrop {
                // The layer began as what is beneath: it takes its place.
                for ((src, dst), amount) in source
                    .chunks_exact(4)
                    .zip(destination.chunks_exact_mut(4))
                    .zip(factors)
                {
                    for (value, made) in dst.iter_mut().zip(src) {
                        *value += (made - *value) * amount;
                    }
                }
                continue;
            }
            for ((src, dst), amount) in source
                .chunks_exact(4)
                .zip(destination.chunks_exact_mut(4))
                .zip(factors)
            {
                if *amount <= 0.0 || src[3] <= 0.0 {
                    continue;
                }
                let scaled = [
                    src[0] * amount,
                    src[1] * amount,
                    src[2] * amount,
                    src[3] * amount,
                ];
                blend(group.blend, scaled, dst);
            }
        }
        self.spare_coverage.push(factors);
        self.let_go(layer);
    }

    /// The union of a clip's shapes over `region`, cut by its own clip.
    fn clip_coverage(&mut self, clip: &Clip, region: Region, coverage: &mut Coverage) {
        let out = &mut coverage.values;
        out.clear();
        out.resize(region.width * region.height, 0.0);
        let mut shape = self.coverage_buffer();
        for clip_shape in &clip.shapes {
            self.cover(&clip_shape.shape, clip_shape.rule, region, &mut shape);
            if let Some(own) = &clip_shape.clip {
                let mut own_coverage = self.coverage_buffer();
                self.clip_coverage(own, region, &mut own_coverage);
                for (value, cover) in shape.values.iter_mut().zip(&own_coverage.values) {
                    *value *= cover;
                }
                self.spare_coverage.push(own_coverage);
            }
            for (value, cover) in out.iter_mut().zip(&shape.values) {
                *value += cover - *value * cover;
            }
        }
        self.spare_coverage.push(shape);
        if let Some(outer) = &clip.clip {
            let mut coverage = self.coverage_buffer();
            self.clip_coverage(outer, region, &mut coverage);
            for (value, cover) in out.iter_mut().zip(&coverage.values) {
                *value *= cover;
            }
            self.spare_coverage.push(coverage);
        }
    }

    /// A mask's value over `region`: its content's luminance (or alpha)
    /// within its region, cut by its own mask.
    fn mask_coverage(&mut self, mask: &Mask, region: Region, masked: &mut Coverage) {
        let out = &mut masked.values;
        out.clear();
        out.resize(region.width * region.height, 0.0);
        self.work(region.width * region.height * 2);
        let Some(mut layer) = self.layer(region) else {
            return;
        };
        self.draw(&mask.items, &mut layer, region, region);
        let mut inside = self.coverage_buffer();
        self.cover(&mask.region, FillRule::NonZero, region, &mut inside);
        for row in 0..region.height {
            let pixels = &layer[row * region.width * 4..(row + 1) * region.width * 4];
            for (column, pixel) in pixels.chunks_exact(4).enumerate() {
                // Premultiplied, so the luminance is already times alpha.
                let light =
                    |red: f32, green: f32, blue: f32| 0.2125 * red + 0.7154 * green + 0.0721 * blue;
                let value = if !mask.luminance {
                    pixel[3]
                } else if mask.linear && pixel[3] > 0.0 {
                    let straight = |value: f32| to_linear((value / pixel[3]).clamp(0.0, 1.0));
                    pixel[3] * light(straight(pixel[0]), straight(pixel[1]), straight(pixel[2]))
                } else {
                    light(pixel[0], pixel[1], pixel[2])
                };
                let index = row * region.width + column;
                let value = value.clamp(0.0, 1.0);
                let value = match &mask.transfer {
                    Some(transfer) => transfer[(value * 255.0 + 0.5) as usize],
                    None => value,
                };
                out[index] = value * inside.values[index];
            }
        }
        self.spare_coverage.push(inside);
        self.let_go(layer);
        if let Some(outer) = &mask.mask {
            let mut coverage = self.coverage_buffer();
            self.mask_coverage(outer, region, &mut coverage);
            for (value, cover) in out.iter_mut().zip(&coverage.values) {
                *value *= cover;
            }
            self.spare_coverage.push(coverage);
        }
    }
}

/// The rows of a filter's result, laid out as `source`, that drawing
/// `region` reads (the first, and the one past the last) when `inverse`
/// maps the device to them.
fn rows_read(region: Region, inverse: Option<&Transform>, source: Region) -> (i32, i32) {
    let (first, past) = match inverse {
        None => (region.top, region.bottom()),
        Some(inverse) => {
            let area = Rect::new(
                f64::from(region.left),
                f64::from(region.top),
                region.width as f64,
                region.height as f64,
            );
            let area = area.transformed(inverse);
            // A pixel is mixed from those either side of its centre.
            (area.top.floor() as i32 - 1, area.bottom.ceil() as i32 + 1)
        }
    };
    let first = first.clamp(source.top, source.bottom());
    (first, past.clamp(first, source.bottom()))
}

/// The pixels of `region`'s row `row` in a buffer laid out as `frame`.
fn row_of(target: &mut [f32], frame: Region, region: Region, row: usize) -> &mut [f32] {
    let y = (region.top + row as i32 - frame.top) as usize;
    let start = (y * frame.width + (region.left - frame.left) as usize) * 4;
    &mut target[start..start + region.width * 4]
}

/// Paints `coverage` (laid out as `region`) onto `target` (as `frame`).
fn paint_region(
    paint: &Paint,
    coverage: &Coverage,
    target: &mut [f32],
    frame: Region,
    region: Region,
) {
    for (row, (first, past)) in coverage.spans.iter().copied().enumerate() {
        if first >= past {
            continue;
        }
        let destination = &mut row_of(target, frame, region, row)[first * 4..past * 4];
        let covers = &coverage.values[row * region.width + first..row * region.width + past];
        let pixels = destination.chunks_exact_mut(4).zip(covers);
        let center_y = (region.top + row as i32) as f32 + 0.5;
        let start_x = (region.left + first as i32) as f32 + 0.5;
        match paint {
            Paint::Solid(color) if color[3] >= 1.0 => {
                for (dst, cover) in pixels {
                    // Most of a large shape is its solid inside.
                    if *cover >= 1.0 {
                        dst.copy_from_slice(color);
                    } else {
                        paint_over(dst, color, *cover);
                    }
                }
            }
            Paint::Solid(color) => {
                for (dst, cover) in pixels {
                    paint_over(dst, color, *cover);
                }
            }
            Paint::Gradient(gradient) => {
                let mut row = gradient.row(start_x, center_y);
                for (dst, cover) in pixels {
                    let color = row.next_color();
                    if *cover > 0.0 {
                        paint_over(dst, &color, *cover);
                    }
                }
            }
            Paint::Pattern(pattern) => {
                for (column, (dst, cover)) in pixels.enumerate() {
                    if *cover > 0.0 {
                        let color = pattern.at(start_x + column as f32, center_y);
                        paint_over(dst, &color, *cover);
                    }
                }
            }
        }
    }
}

/// As `paint_region`, combining colours by a blend mode.
fn blend_region(
    mode: Blend,
    paint: &Paint,
    coverage: &Coverage,
    target: &mut [f32],
    frame: Region,
    region: Region,
) {
    for (row, (first, past)) in coverage.spans.iter().copied().enumerate() {
        if first >= past {
            continue;
        }
        let destination = &mut row_of(target, frame, region, row)[first * 4..past * 4];
        let covers = &coverage.values[row * region.width + first..row * region.width + past];
        let center_y = (region.top + row as i32) as f32 + 0.5;
        let start_x = (region.left + first as i32) as f32 + 0.5;
        for (column, (dst, cover)) in destination.chunks_exact_mut(4).zip(covers).enumerate() {
            if *cover <= 0.0 {
                continue;
            }
            let x = start_x + column as f32;
            let color = match paint {
                Paint::Solid(color) => *color,
                Paint::Gradient(gradient) => gradient.at(x, center_y),
                Paint::Pattern(pattern) => pattern.at(x, center_y),
            };
            blend(mode, color.map(|channel| channel * cover), dst);
        }
    }
}

/// Paints a layer laid out as `source` over `region` of `target` (laid
/// out as `frame`), scaled and moved as `inverse` maps the device to it:
/// `between` for every pixel, a row at a time.
fn enlarge(
    pixels: &[u16],
    source: Region,
    inverse: &Transform,
    target: &mut [f32],
    frame: Region,
    region: Region,
) {
    // A transparent pixel at each end stands for all beyond.
    let mut line = vec![0.0f32; (source.width + 2) * 4];
    let last = source.width as f64;
    let columns: Vec<(usize, f32)> = (0..region.width)
        .map(|column| {
            let x = f64::from(region.left + column as i32) + 0.5;
            let x = x * inverse.a + inverse.e - f64::from(source.left) - 0.5;
            let x = x.clamp(-1.0, last);
            let left = x.floor().min(last - 1.0);
            (((left + 1.0) as usize) * 4, (x - left) as f32)
        })
        .collect();
    let row_of_source = |row: f64| -> Option<&[u16]> {
        let is_inside = row >= 0.0 && row < source.height as f64;
        let start = is_inside.then_some(row as usize * source.width * 4)?;
        pixels.get(start..start + source.width * 4)
    };
    for row in 0..region.height {
        let y = f64::from(region.top + row as i32) + 0.5;
        let y = y * inverse.d + inverse.f - f64::from(source.top) - 0.5;
        let down = (y - y.floor()) as f32;
        let inner = &mut line[4..(source.width + 1) * 4];
        inner.fill(0.0);
        for (from, weight) in [(y.floor(), 1.0 - down), (y.floor() + 1.0, down)] {
            if let Some(from) = row_of_source(from) {
                for (total, value) in inner.iter_mut().zip(from) {
                    *total += Worked::wide(*value) * weight;
                }
            }
        }
        let destination = row_of(target, frame, region, row).chunks_exact_mut(4);
        for (dst, (at, across)) in destination.zip(&columns) {
            let mixed = &line[*at..*at + 8];
            let color: Rgba =
                std::array::from_fn(|at| mixed[at] + (mixed[at + 4] - mixed[at]) * across);
            paint_over(dst, &color, 1.0);
        }
    }
}

/// The colour at `point` in a layer laid out as `frame`, between its
/// pixels' centres; transparent beyond it.
fn between(pixels: &[u16], frame: Region, point: Point) -> Rgba {
    let x = point.x - f64::from(frame.left) - 0.5;
    let y = point.y - f64::from(frame.top) - 0.5;
    let mut mixed = [0.0f32; 4];
    if !(x > -1.0 && y > -1.0 && x < frame.width as f64 && y < frame.height as f64) {
        return mixed;
    }
    let (left, top) = (x.floor(), y.floor());
    let (across, down) = ((x - left) as f32, (y - top) as f32);
    for (dy, weight_y) in [(0, 1.0 - down), (1, down)] {
        for (dx, weight_x) in [(0, 1.0 - across), (1, across)] {
            let (column, row) = (left as i64 + dx, top as i64 + dy);
            if column < 0 || row < 0 || column >= frame.width as i64 || row >= frame.height as i64 {
                continue;
            }
            let at = (row as usize * frame.width + column as usize) * 4;
            for (total, value) in mixed.iter_mut().zip(&pixels[at..at + 4]) {
                *total += Worked::wide(*value) * weight_x * weight_y;
            }
        }
    }
    mixed
}

#[inline]
fn paint_over(dst: &mut [f32], color: &Rgba, cover: f32) {
    let alpha = color[3] * cover;
    let keep = 1.0 - alpha;
    dst[0] = color[0] * cover + dst[0] * keep;
    dst[1] = color[1] * cover + dst[1] * keep;
    dst[2] = color[2] * cover + dst[2] * keep;
    dst[3] = alpha + dst[3] * keep;
}

fn draw_picture(
    picture: &Picture,
    coverage: &Coverage,
    target: &mut [f32],
    frame: Region,
    region: Region,
) {
    let image = &picture.image;
    let width = image.width as usize;
    let height = image.height as usize;
    let texel = |x: usize, y: usize| -> Rgba {
        let at = (y * width + x) * 4;
        let pixel = &image.pixels[at..at + 4];
        let alpha = f32::from(pixel[3]) / 255.0;
        [
            f32::from(pixel[0]) / 255.0 * alpha,
            f32::from(pixel[1]) / 255.0 * alpha,
            f32::from(pixel[2]) / 255.0 * alpha,
            alpha,
        ]
    };
    for row in 0..region.height {
        let y = region.top + row as i32;
        let destination = row_of(target, frame, region, row);
        let covers = &coverage.values[row * region.width..(row + 1) * region.width];
        for (column, (dst, cover)) in destination.chunks_exact_mut(4).zip(covers).enumerate() {
            if *cover <= 0.0 {
                continue;
            }
            let x = (region.left + column as i32) as f64 + 0.5;
            let point = picture.inverse.apply(Point::new(x, f64::from(y) + 0.5));
            let color = if picture.sampling == Sampling::Linear {
                let u = point.x - 0.5;
                let v = point.y - 0.5;
                let (x0, y0) = (u.floor(), v.floor());
                let (across, down) = ((u - x0) as f32, (v - y0) as f32);
                let clamp = |value: f64, limit: usize| -> usize {
                    value.clamp(0.0, (limit - 1) as f64) as usize
                };
                let (left, right) = (clamp(x0, width), clamp(x0 + 1.0, width));
                let (top, bottom) = (clamp(y0, height), clamp(y0 + 1.0, height));
                let corners = [
                    texel(left, top),
                    texel(right, top),
                    texel(left, bottom),
                    texel(right, bottom),
                ];
                std::array::from_fn(|channel| {
                    let [a, b, c, d] = corners.map(|corner| corner[channel]);
                    let above = a + (b - a) * across;
                    let below = c + (d - c) * across;
                    above + (below - above) * down
                })
            } else if picture.sampling == Sampling::Cubic {
                // Bicubic over the sixteen nearest texel centres (the
                // Mitchell-Netravali filter, B = C = 1/3, as resvg uses).
                let u = point.x - 0.5;
                let v = point.y - 0.5;
                let (x0, y0) = (u.floor(), v.floor());
                let weights_x = mitchell_weights((u - x0) as f32);
                let weights_y = mitchell_weights((v - y0) as f32);
                let clamp = |value: f64, limit: usize| -> usize {
                    value.clamp(0.0, (limit - 1) as f64) as usize
                };
                let mut mixed = [0.0f32; 4];
                for (row, weight_y) in weights_y.iter().enumerate() {
                    let ty = clamp(y0 + row as f64 - 1.0, height);
                    for (column, weight_x) in weights_x.iter().enumerate() {
                        let tx = clamp(x0 + column as f64 - 1.0, width);
                        let sample = texel(tx, ty);
                        let weight = weight_x * weight_y;
                        for channel in 0..4 {
                            mixed[channel] += sample[channel] * weight;
                        }
                    }
                }
                // The filter rings a little: keep a valid premultiplied colour.
                mixed[3] = mixed[3].clamp(0.0, 1.0);
                for channel in 0..3 {
                    mixed[channel] = mixed[channel].clamp(0.0, mixed[3]);
                }
                mixed
            } else {
                let u = (point.x.floor().max(0.0) as usize).min(width - 1);
                let v = (point.y.floor().max(0.0) as usize).min(height - 1);
                texel(u, v)
            };
            if picture.blend == Blend::Normal {
                paint_over(dst, &color, *cover * picture.opacity);
            } else {
                let amount = *cover * picture.opacity;
                blend(picture.blend, color.map(|channel| channel * amount), dst);
            }
        }
    }
}

/// The Mitchell-Netravali weights (B = C = 1/3) of the four texels at
/// offsets -1, 0, 1, 2 from a sample `fraction` past the second.
fn mitchell_weights(fraction: f32) -> [f32; 4] {
    let kernel = |distance: f32| -> f32 {
        let x = distance.abs();
        if x < 1.0 {
            (7.0 * x * x * x - 12.0 * x * x + 16.0 / 3.0) / 6.0
        } else if x < 2.0 {
            (-7.0 / 3.0 * x * x * x + 12.0 * x * x - 20.0 * x + 32.0 / 3.0) / 6.0
        } else {
            0.0
        }
    };
    [
        kernel(fraction + 1.0),
        kernel(fraction),
        kernel(1.0 - fraction),
        kernel(2.0 - fraction),
    ]
}

#[cfg(test)]
mod tests {
    use super::super::list::Fill;
    use super::*;

    #[test]
    fn tiles_draw_on_one_budget_until_it_is_spent() {
        let items = [Item::Fill(Fill {
            shape: Shape::rect(Rect::new(0.0, 0.0, 10.0, 10.0), &Transform::IDENTITY),
            rule: FillRule::NonZero,
            paint: Paint::Solid([0.0, 0.0, 0.0, 1.0]),
            clip: None,
            blend: Blend::Normal,
        })];
        let mut budget = Budget::new(300);
        assert!(render_items(&items, 10, 10, &mut budget, 0).is_ok());
        assert!(budget.left() < 200);
        assert!(matches!(
            render_items(&items, 10, 10, &mut budget, 0),
            Err(DrawError::TooMuch)
        ));
    }
}
