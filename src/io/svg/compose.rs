//! Draws a scene a band of rows at a time and hands each finished row to
//! the sink, so a large picture is never held whole: every item is
//! rasterized again for each band it touches. Colours are premultiplied
//! floats while drawing and straight eight-bit RGBA when written.

use super::blend::blend;
use super::paint::{Paint, Rgba};
use super::raster::{Edges, FillRule, Rasterizer, Region};
use super::scene::{Clip, Group, Item, Mask, Picture, Scene};
use super::shape::Shape;
use crate::image::ColorType;
use crate::io::png::RowSink;

/// About how many floats a band holds (four a pixel): 4 MB of them.
const BAND_FLOATS: usize = 1 << 20;

/// Draws `items` into a transparent premultiplied buffer `width` by
/// `height` (a pattern's tile).
pub fn render_items(items: &[Item], width: usize, height: usize) -> Vec<f32> {
    let frame = Region {
        left: 0,
        top: 0,
        width,
        height,
    };
    let mut pixels = vec![0.0f32; width * height * 4];
    Composer::default().draw(items, &mut pixels, frame, frame);
    pixels
}

pub fn render(scene: &Scene, sink: &mut dyn RowSink) -> std::io::Result<()> {
    let width = scene.width as usize;
    let height = scene.height as usize;
    sink.start(scene.width, scene.height, ColorType::Rgba)?;
    let rows = (BAND_FLOATS / (width * 4).max(1)).clamp(1, height.max(1));
    let mut composer = Composer::default();
    let mut canvas = vec![0.0f32; width * rows * 4];
    let mut out = vec![0u8; width * 4];
    let mut top = 0;
    while top < height {
        let band_rows = rows.min(height - top);
        let frame = Region {
            left: 0,
            top: top as i32,
            width,
            height: band_rows,
        };
        let pixels = &mut canvas[..width * band_rows * 4];
        pixels.fill(0.0);
        composer.draw(&scene.items, pixels, frame, frame);
        for row in 0..band_rows {
            let source = &pixels[row * width * 4..(row + 1) * width * 4];
            for (pixel, bytes) in source.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
                bytes.copy_from_slice(&unpremultiply(pixel));
            }
            sink.row(&out)?;
        }
        top += band_rows;
    }
    Ok(())
}

fn unpremultiply(pixel: &[f32]) -> [u8; 4] {
    let alpha = pixel[3].clamp(0.0, 1.0);
    let alpha_byte = (alpha * 255.0).round();
    if alpha_byte <= 0.0 {
        return [0, 0, 0, 0];
    }
    let channel = |value: f32| ((value / alpha).clamp(0.0, 1.0) * 255.0).round() as u8;
    [
        channel(pixel[0]),
        channel(pixel[1]),
        channel(pixel[2]),
        alpha_byte as u8,
    ]
}

#[derive(Default)]
struct Composer {
    rasterizer: Rasterizer,
    /// The edges of the shape being drawn, rebuilt for each.
    edges: Edges,
    /// Spare buffers for coverage and layers, reused across items.
    spare_coverage: Vec<Vec<f32>>,
    spare_layers: Vec<Vec<f32>>,
}

impl Composer {
    /// The coverage of `shape` over `region`, its edges built for it.
    fn cover(&mut self, shape: &Shape, rule: FillRule, region: Region, coverage: &mut Vec<f32>) {
        shape.edges_into(&mut self.edges);
        self.rasterizer.fill(&self.edges, rule, region, coverage);
    }

    fn coverage_buffer(&mut self) -> Vec<f32> {
        self.spare_coverage.pop().unwrap_or_default()
    }

    /// A transparent layer the size of `frame`, from the spares.
    fn layer(&mut self, frame: Region) -> Vec<f32> {
        let mut layer = self.spare_layers.pop().unwrap_or_default();
        layer.clear();
        layer.resize(frame.width * frame.height * 4, 0.0);
        layer
    }

    /// Draws `items` onto `target` (a buffer laid out as `frame`), touching
    /// only the pixels of `limit`.
    fn draw(&mut self, items: &[Item], target: &mut [f32], frame: Region, limit: Region) {
        for item in items {
            let bounds = item.bounds();
            let region = limit.intersect(&Region::around(
                bounds.left,
                bounds.top,
                bounds.right,
                bounds.bottom,
            ));
            if region.is_empty() {
                continue;
            }
            match item {
                Item::Fill(fill) => {
                    let mut coverage = self.coverage_buffer();
                    self.cover(&fill.shape, fill.rule, region, &mut coverage);
                    paint_region(&fill.paint, &coverage, target, frame, region);
                    self.spare_coverage.push(coverage);
                }
                Item::Picture(picture) => {
                    let mut coverage = self.coverage_buffer();
                    self.cover(&picture.area, FillRule::NonZero, region, &mut coverage);
                    draw_picture(picture, &coverage, target, frame, region);
                    self.spare_coverage.push(coverage);
                }
                Item::Group(group) => self.group(group, target, frame, region),
            }
        }
    }

    fn group(&mut self, group: &Group, target: &mut [f32], frame: Region, region: Region) {
        // The layer covers only the group's part of the band.
        let mut layer = self.layer(region);
        self.draw(&group.items, &mut layer, region, region);
        // What lets the layer through, pixel by pixel over the region.
        let mut factor = self.coverage_buffer();
        factor.clear();
        factor.resize(region.width * region.height, group.opacity);
        if let Some(clip) = &group.clip {
            let mut coverage = self.coverage_buffer();
            self.clip_coverage(clip, region, &mut coverage);
            for (value, cover) in factor.iter_mut().zip(&coverage) {
                *value *= cover;
            }
            self.spare_coverage.push(coverage);
        }
        if let Some(mask) = &group.mask {
            let mut coverage = self.coverage_buffer();
            self.mask_coverage(mask, region, &mut coverage);
            for (value, cover) in factor.iter_mut().zip(&coverage) {
                *value *= cover;
            }
            self.spare_coverage.push(coverage);
        }
        for row in 0..region.height {
            let y = region.top + row as i32 - frame.top;
            let start = (y as usize * frame.width + (region.left - frame.left) as usize) * 4;
            let source = &layer[row * region.width * 4..(row + 1) * region.width * 4];
            let destination = &mut target[start..start + region.width * 4];
            let factors = &factor[row * region.width..(row + 1) * region.width];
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
        self.spare_coverage.push(factor);
        self.spare_layers.push(layer);
    }

    /// The union of a clip's shapes over `region`, cut by its own clip.
    fn clip_coverage(&mut self, clip: &Clip, region: Region, out: &mut Vec<f32>) {
        out.clear();
        out.resize(region.width * region.height, 0.0);
        let mut shape = self.coverage_buffer();
        for clip_shape in &clip.shapes {
            self.cover(&clip_shape.shape, clip_shape.rule, region, &mut shape);
            if let Some(own) = &clip_shape.clip {
                let mut own_coverage = self.coverage_buffer();
                self.clip_coverage(own, region, &mut own_coverage);
                for (value, cover) in shape.iter_mut().zip(&own_coverage) {
                    *value *= cover;
                }
                self.spare_coverage.push(own_coverage);
            }
            for (value, cover) in out.iter_mut().zip(&shape) {
                *value += cover - *value * cover;
            }
        }
        self.spare_coverage.push(shape);
        if let Some(outer) = &clip.clip {
            let mut coverage = self.coverage_buffer();
            self.clip_coverage(outer, region, &mut coverage);
            for (value, cover) in out.iter_mut().zip(&coverage) {
                *value *= cover;
            }
            self.spare_coverage.push(coverage);
        }
    }

    /// A mask's value over `region`: its content's luminance (or alpha)
    /// within its region, cut by its own mask.
    fn mask_coverage(&mut self, mask: &Mask, region: Region, out: &mut Vec<f32>) {
        let mut layer = self.layer(region);
        self.draw(&mask.items, &mut layer, region, region);
        let mut inside = self.coverage_buffer();
        self.cover(&mask.region, FillRule::NonZero, region, &mut inside);
        out.clear();
        out.resize(region.width * region.height, 0.0);
        for row in 0..region.height {
            let pixels = &layer[row * region.width * 4..(row + 1) * region.width * 4];
            for (column, pixel) in pixels.chunks_exact(4).enumerate() {
                // Premultiplied, so the luminance is already times alpha.
                let value = if mask.luminance {
                    0.2125 * pixel[0] + 0.7154 * pixel[1] + 0.0721 * pixel[2]
                } else {
                    pixel[3]
                };
                let index = row * region.width + column;
                out[index] = value.clamp(0.0, 1.0) * inside[index];
            }
        }
        self.spare_coverage.push(inside);
        self.spare_layers.push(layer);
        if let Some(outer) = &mask.mask {
            let mut coverage = self.coverage_buffer();
            self.mask_coverage(outer, region, &mut coverage);
            for (value, cover) in out.iter_mut().zip(&coverage) {
                *value *= cover;
            }
            self.spare_coverage.push(coverage);
        }
    }
}

/// Paints `coverage` (laid out as `region`) onto `target` (as `frame`).
fn paint_region(
    paint: &Paint,
    coverage: &[f32],
    target: &mut [f32],
    frame: Region,
    region: Region,
) {
    for row in 0..region.height {
        let y = region.top + row as i32;
        let start =
            ((y - frame.top) as usize * frame.width + (region.left - frame.left) as usize) * 4;
        let destination = &mut target[start..start + region.width * 4];
        let covers = &coverage[row * region.width..(row + 1) * region.width];
        match paint {
            Paint::Solid(color) => {
                for (dst, cover) in destination.chunks_exact_mut(4).zip(covers) {
                    if *cover > 0.0 {
                        paint_over(dst, color, *cover);
                    }
                }
            }
            Paint::Gradient(gradient) => {
                let center_y = y as f32 + 0.5;
                for (column, (dst, cover)) in
                    destination.chunks_exact_mut(4).zip(covers).enumerate()
                {
                    if *cover > 0.0 {
                        let x = (region.left + column as i32) as f32 + 0.5;
                        let color = gradient.at(x, center_y);
                        paint_over(dst, &color, *cover);
                    }
                }
            }
            Paint::Pattern(pattern) => {
                let center_y = y as f32 + 0.5;
                for (column, (dst, cover)) in
                    destination.chunks_exact_mut(4).zip(covers).enumerate()
                {
                    if *cover > 0.0 {
                        let x = (region.left + column as i32) as f32 + 0.5;
                        let color = pattern.at(x, center_y);
                        paint_over(dst, &color, *cover);
                    }
                }
            }
        }
    }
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
    coverage: &[f32],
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
        let start =
            ((y - frame.top) as usize * frame.width + (region.left - frame.left) as usize) * 4;
        let destination = &mut target[start..start + region.width * 4];
        let covers = &coverage[row * region.width..(row + 1) * region.width];
        for (column, (dst, cover)) in destination.chunks_exact_mut(4).zip(covers).enumerate() {
            if *cover <= 0.0 {
                continue;
            }
            let x = (region.left + column as i32) as f64 + 0.5;
            let point = picture
                .inverse
                .apply(super::geom::Point::new(x, f64::from(y) + 0.5));
            let color = if picture.smooth {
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
            paint_over(dst, &color, cover * picture.opacity);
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
