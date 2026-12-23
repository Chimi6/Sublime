//! Shadings: axial and radial ones as gradients, those of a function and
//! the meshes of triangles and patches as pixels.

use std::rc::Rc;

use super::color::{Rgb, Space};
use super::function::{Function, numbers};
use super::interpret::{Painter, State, box_path, filled, whole_pixels};
use crate::draw::geom::{Point, Rect, Transform};
use crate::draw::list::{Clip, Group, Item, Picture, Sampling, bounds_of};
use crate::draw::paint::{Gradient, Paint, Ramp, Rgba, Spread};
use crate::draw::raster::FillRule;
use crate::draw::shape::Shape;
use crate::image::{ColorType, Image};
use crate::io::pdf::object::{Dictionary, Object};

/// The most triangles or patches one mesh has.
const PIECES: usize = 2_000_000;

/// A shading's colour: components, or what its functions make of one or
/// two inputs.
struct Colors {
    space: Rc<Space>,
    functions: Vec<Function>,
}

impl Colors {
    fn at(&self, inputs: &[f64]) -> Rgb {
        if self.functions.is_empty() {
            return self.space.rgb(inputs);
        }
        let mut parts = Vec::with_capacity(4);
        for function in &self.functions {
            function.run(inputs, &mut parts);
        }
        self.space.rgb(&parts)
    }

    /// How many numbers a mesh gives each corner.
    fn inputs(&self) -> usize {
        if self.functions.is_empty() {
            self.space.components()
        } else {
            1
        }
    }
}

/// A corner of a mesh, on the device.
#[derive(Clone, Copy)]
struct Corner {
    place: Point,
    color: [f32; 3],
}

impl Painter<'_, '_> {
    /// The `sh` operator: a shading over all the clip leaves.
    pub fn shading(&mut self, shading: &Object, state: &State) {
        let area = state.clip_box.intersect(&self.canvas);
        if area.is_empty() {
            return;
        }
        let shape = Shape::rect(area, &Transform::IDENTITY);
        let items = self.shaded(
            shape,
            FillRule::NonZero,
            shading,
            &state.ctm,
            state.fill_alpha,
            false,
            state,
        );
        for item in items {
            self.push(item, state);
        }
    }

    /// A shape painted with a shading, `placed` mapping its space to the
    /// device; its background only counts for a pattern.
    #[allow(clippy::too_many_arguments)]
    pub fn shaded(
        &mut self,
        shape: Shape,
        rule: FillRule,
        shading: &Object,
        placed: &Transform,
        alpha: f32,
        is_pattern: bool,
        state: &State,
    ) -> Vec<Item> {
        let Ok(resolved) = self.document.resolve(shading) else {
            return Vec::new();
        };
        let Some(dictionary) = resolved.as_dictionary() else {
            return Vec::new();
        };
        let dictionary = self.document.shallow(dictionary);
        let space = dictionary
            .get(b"ColorSpace")
            .and_then(|space| self.space(space));
        let Some(space) = space else {
            self.notes.add("a shading that cannot be read is not drawn");
            return Vec::new();
        };
        let functions: Option<Vec<Function>> = match dictionary.get(b"Function") {
            Some(Object::Array(items)) => items
                .iter()
                .take(32)
                .map(|item| Function::read(self.document, item))
                .collect(),
            Some(one) => Function::read(self.document, one).map(|function| vec![function]),
            None => Some(Vec::new()),
        };
        let Some(functions) = functions else {
            self.notes.add("a shading that cannot be read is not drawn");
            return Vec::new();
        };
        let colors = Colors { space, functions };
        let mut items = Vec::new();
        let background = numbers(self.document, dictionary.get(b"Background"));
        if is_pattern && !background.is_empty() {
            let rgb = colors.space.rgb(&background).map(|channel| channel * alpha);
            let paint = Paint::Solid([rgb[0], rgb[1], rgb[2], alpha]);
            items.push(filled(shape.copy(), rule, paint));
        }
        let area = shape
            .bounds
            .intersect(&state.clip_box)
            .intersect(&self.canvas);
        let kind = dictionary.get(b"ShadingType").and_then(Object::as_integer);
        let mut made = match kind {
            Some(2 | 3) => {
                let gradient = self.gradient(&dictionary, &colors, placed, alpha, kind == Some(3));
                gradient
                    .map(|gradient| filled(shape.copy(), rule, Paint::Gradient(gradient)))
                    .into_iter()
                    .collect()
            }
            Some(1 | 4..=7) => {
                let picture = self.mesh(
                    shading,
                    &dictionary,
                    kind.unwrap_or(0),
                    &colors,
                    placed,
                    &area,
                    alpha,
                );
                let clip = Clip::to_shape(shape, rule);
                picture
                    .and_then(|picture| Group::clipped(vec![picture], clip))
                    .map(Item::Group)
                    .into_iter()
                    .collect()
            }
            _ => {
                self.notes.add("a shading of an unknown kind is not drawn");
                Vec::new()
            }
        };
        // A box of its own cuts what the shading paints.
        if let [x0, y0, x1, y1] = numbers(self.document, dictionary.get(b"BBox"))[..] {
            let edge = Shape::fill(Rc::new(box_path(x0, y0, x1, y1)), *placed);
            let clip = Clip::to_shape(edge, FillRule::NonZero);
            made = Group::clipped(made, clip)
                .map(Item::Group)
                .into_iter()
                .collect();
        }
        items.extend(made);
        if items.len() > 1 {
            // Pushed one by one they would take a blend mode one by one.
            let bounds = bounds_of(&items);
            items = vec![Item::Group(Group {
                items,
                opacity: 1.0,
                blend: Default::default(),
                clip: None,
                mask: None,
                bounds,
                isolated: true,
            })];
        }
        items
    }

    fn gradient(
        &mut self,
        dictionary: &Dictionary,
        colors: &Colors,
        placed: &Transform,
        alpha: f32,
        is_radial: bool,
    ) -> Option<Gradient> {
        let list = |key: &[u8]| numbers(self.document, dictionary.get(key));
        let coordinates = list(b"Coords");
        let shape = match (&coordinates[..], is_radial) {
            ([x0, y0, x1, y1], false) => Ramp::Linear {
                start: Point::new(*x0, *y0),
                end: Point::new(*x1, *y1),
            },
            ([x0, y0, r0, x1, y1, r1], true) => Ramp::Radial {
                center: Point::new(*x1, *y1),
                radius: r1.abs(),
                focal: Point::new(*x0, *y0),
                focal_radius: r0.abs(),
            },
            _ => return None,
        };
        let [low, high] = match list(b"Domain")[..] {
            [low, high] => [low, high],
            _ => [0.0, 1.0],
        };
        let extend = dictionary
            .get(b"Extend")
            .and_then(Object::as_array)
            .map_or([false, false], |ends| {
                [0, 1].map(|at| matches!(ends.get(at), Some(Object::Bool(true))))
            });
        let table: [Rgba; 256] = std::array::from_fn(|step| {
            let input = low + step as f64 / 255.0 * (high - low);
            let rgb = colors.at(&[input]).map(|channel| channel * alpha);
            [rgb[0], rgb[1], rgb[2], alpha]
        });
        let mut gradient =
            Gradient::with_table(placed.invert()?, shape, Spread::Pad, Rc::new(table));
        gradient.extend = extend;
        Some(gradient)
    }

    /// Shadings worked out pixel by pixel over the area they show in.
    #[allow(clippy::too_many_arguments)]
    fn mesh(
        &mut self,
        shading: &Object,
        dictionary: &Dictionary,
        kind: i64,
        colors: &Colors,
        placed: &Transform,
        area: &Rect,
        alpha: f32,
    ) -> Option<Item> {
        let area = whole_pixels(area);
        if area.is_empty() {
            return None;
        }
        let (width, height) = (area.width() as usize, area.height() as usize);
        if self.pictures.take((width * height) as u64).is_err() {
            self.fail(super::interpret::TOO_MUCH);
            return None;
        }
        let mut raster = Raster {
            left: area.left,
            top: area.top,
            width,
            height,
            pixels: vec![0; width * height * 4],
            work: 0,
        };
        if kind == 1 {
            let domain = numbers(self.document, dictionary.get(b"Domain"));
            let domain = <[f64; 4]>::try_from(domain).unwrap_or([0.0, 1.0, 0.0, 1.0]);
            let matrix = match numbers(self.document, dictionary.get(b"Matrix"))[..] {
                [a, b, c, d, e, f] => Transform::new(a, b, c, d, e, f),
                _ => Transform::IDENTITY,
            };
            if !self.spend_drawing(20 * (width * height) as u64) {
                return None;
            }
            let inverse = placed.then(&matrix).invert()?;
            for (index, pixel) in raster.pixels.chunks_exact_mut(4).enumerate() {
                let x = area.left + (index % width) as f64 + 0.5;
                let y = area.top + (index / width) as f64 + 0.5;
                let point = inverse.apply(Point::new(x, y));
                let is_in = (domain[0]..=domain[1]).contains(&point.x)
                    && (domain[2]..=domain[3]).contains(&point.y);
                if is_in {
                    let rgb = colors.at(&[point.x, point.y]);
                    pixel.copy_from_slice(&bytes(rgb));
                }
            }
        } else {
            let data = self.document.whole_stream(shading)?;
            let number = |key: &[u8]| dictionary.get(key).and_then(Object::as_integer);
            let limits = numbers(self.document, dictionary.get(b"Decode"));
            let is_functional = !colors.functions.is_empty();
            // A colour of one input is read off a table, exact between
            // corners however its function bends.
            let ramp = is_functional.then(|| {
                let [low, high] = match limits.get(4..6) {
                    Some([low, high]) => [*low, *high],
                    _ => [0.0, 1.0],
                };
                let table: Vec<Rgb> = (0..=255)
                    .map(|step| colors.at(&[low + f64::from(step) / 255.0 * (high - low)]))
                    .collect();
                (low, high, table)
            });
            let mut reader = Corners {
                data: &data,
                at: 0,
                place_bits: number(b"BitsPerCoordinate")?.clamp(1, 32) as usize,
                color_bits: number(b"BitsPerComponent")?.clamp(1, 16) as usize,
                flag_bits: number(b"BitsPerFlag").unwrap_or(0).clamp(0, 8) as usize,
                limits,
                inputs: colors.inputs(),
                colors,
                ramp: ramp.as_ref().map(|(low, high, _)| (*low, *high)),
                placed: *placed,
            };
            if reader.limits.len() < 4 + 2 * reader.inputs {
                return None;
            }
            let table = ramp.as_ref().map(|(_, _, table)| table.as_slice());
            match kind {
                4 => free_triangles(&mut reader, &mut raster, table),
                5 => {
                    let row = number(b"VerticesPerRow")?;
                    let row = usize::try_from(row)
                        .ok()
                        .filter(|row| (2..PIECES).contains(row))?;
                    lattice(&mut reader, row, &mut raster, table);
                }
                _ => patches(&mut reader, kind == 7, &mut raster, table),
            }
            if !self.spend_drawing(raster.work) {
                return None;
            }
        }
        let image = Image {
            width: width as u32,
            height: height as u32,
            color: ColorType::Rgba,
            pixels: raster.pixels,
        };
        Some(Item::Picture(Picture {
            image: Rc::new(image),
            inverse: Transform::translate(-area.left, -area.top),
            area: Shape::rect(area, &Transform::IDENTITY),
            sampling: Sampling::Nearest,
            opacity: alpha,
            clip: None,
            blend: Default::default(),
        }))
    }
}

fn bytes(rgb: Rgb) -> [u8; 4] {
    let [red, green, blue] = rgb.map(|channel| (channel.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
    [red, green, blue, 255]
}

/// The bits of a mesh's data, read as flags, places and colours.
struct Corners<'c> {
    data: &'c [u8],
    /// In bits.
    at: usize,
    place_bits: usize,
    color_bits: usize,
    flag_bits: usize,
    /// `/Decode`: the ranges of x, y, and each colour.
    limits: Vec<f64>,
    inputs: usize,
    colors: &'c Colors,
    /// The range of the one input, when functions make the colours.
    ramp: Option<(f64, f64)>,
    placed: Transform,
}

impl Corners<'_> {
    fn bits(&mut self, count: usize) -> Option<u32> {
        if self.at + count > self.data.len() * 8 {
            return None;
        }
        let mut value = 0u64;
        for _ in 0..count {
            let byte = self.data[self.at / 8];
            value = value << 1 | u64::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Some(value as u32)
    }

    fn decoded(&mut self, count: usize, which: usize) -> Option<f64> {
        let most = ((1u64 << count) - 1) as f64;
        let value = f64::from(self.bits(count)?) / most;
        let (low, high) = (self.limits[2 * which], self.limits[2 * which + 1]);
        Some(low + value * (high - low))
    }

    fn flag(&mut self) -> Option<u32> {
        self.bits(self.flag_bits)
    }

    fn place(&mut self) -> Option<Point> {
        let x = self.decoded(self.place_bits, 0)?;
        let y = self.decoded(self.place_bits, 1)?;
        Some(self.placed.apply(Point::new(x, y)))
    }

    fn color(&mut self) -> Option<[f32; 3]> {
        let mut parts = [0.0; super::color::COLORANTS];
        let count = self.inputs.min(parts.len());
        for (index, part) in parts.iter_mut().enumerate().take(count) {
            *part = self.decoded(self.color_bits, 2 + index)?;
        }
        Some(match self.ramp {
            // Where along the ramp, 0 to 1.
            Some((low, high)) => {
                let along = if high == low {
                    0.0
                } else {
                    (parts[0] - low) / (high - low)
                };
                [along.clamp(0.0, 1.0) as f32, 0.0, 0.0]
            }
            None => self.colors.space.rgb(&parts[..count]),
        })
    }

    /// Records start on whole bytes.
    fn align(&mut self) {
        self.at = self.at.div_ceil(8) * 8;
    }
}

/// The pixels a mesh is drawn into.
struct Raster {
    left: f64,
    top: f64,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    work: u64,
}

impl Raster {
    /// A triangle, its colour mixed from its corners'.
    fn triangle(&mut self, corners: [Corner; 3], table: Option<&[Rgb]>) {
        let points =
            corners.map(|corner| Point::new(corner.place.x - self.left, corner.place.y - self.top));
        if points.iter().any(|point| !point.is_finite()) {
            return;
        }
        let [a, b, c] = points;
        let area = b.minus(a).cross(c.minus(a));
        if area == 0.0 {
            return;
        }
        let low = a.y.min(b.y).min(c.y);
        let high = a.y.max(b.y).max(c.y);
        // Rows and columns whose centres the triangle may hold.
        let first = (low - 0.5).ceil().max(0.0) as usize;
        let last = ((high - 0.5).floor() + 1.0).clamp(0.0, self.height as f64) as usize;
        self.work += 8;
        for row in first..last {
            let y = row as f64 + 0.5;
            let (mut from, mut to) = (f64::INFINITY, f64::NEG_INFINITY);
            for (start, end) in [(a, b), (b, c), (c, a)] {
                if (start.y <= y) != (end.y <= y) {
                    let x = start.x + (y - start.y) * (end.x - start.x) / (end.y - start.y);
                    from = from.min(x);
                    to = to.max(x);
                }
            }
            if from > to {
                continue;
            }
            // A hair wider, so that neighbours leave no gap.
            let left = (from - 0.501).ceil().max(0.0) as usize;
            let right = ((to - 0.499).floor() + 1.0).clamp(0.0, self.width as f64) as usize;
            self.work += right.saturating_sub(left) as u64;
            for column in left..right {
                let point = Point::new(column as f64 + 0.5, y);
                let second = (point.minus(a).cross(c.minus(a)) / area).clamp(0.0, 1.0) as f32;
                let third = (b.minus(a).cross(point.minus(a)) / area).clamp(0.0, 1.0) as f32;
                let first = (1.0 - second - third).max(0.0);
                let mixed: [f32; 3] = std::array::from_fn(|channel| {
                    corners[0].color[channel] * first
                        + corners[1].color[channel] * second
                        + corners[2].color[channel] * third
                });
                let rgb = match table {
                    Some(table) => table[(mixed[0].clamp(0.0, 1.0) * 255.0 + 0.5) as usize],
                    None => mixed,
                };
                let at = (row * self.width + column) * 4;
                self.pixels[at..at + 4].copy_from_slice(&bytes(rgb));
            }
        }
    }
}

/// Type 4: each corner says which edge of the last triangle it carries on.
fn free_triangles(reader: &mut Corners<'_>, raster: &mut Raster, table: Option<&[Rgb]>) {
    let mut held: Vec<Corner> = Vec::with_capacity(3);
    for _ in 0..PIECES {
        let mut next = || {
            let flag = reader.flag()?;
            let corner = Corner {
                place: reader.place()?,
                color: reader.color()?,
            };
            reader.align();
            Some((flag, corner))
        };
        let Some((flag, corner)) = next() else {
            return;
        };
        if held.len() == 3 {
            match flag {
                1 => {
                    held.remove(0);
                }
                2 => {
                    held.remove(1);
                }
                _ => held.clear(),
            }
        }
        held.push(corner);
        if let [a, b, c] = held[..] {
            raster.triangle([a, b, c], table);
        }
    }
}

/// Type 5: rows of corners, two triangles between each four.
fn lattice(reader: &mut Corners<'_>, columns: usize, raster: &mut Raster, table: Option<&[Rgb]>) {
    let mut above: Vec<Corner> = Vec::new();
    let mut row: Vec<Corner> = Vec::new();
    for _ in 0..PIECES {
        let mut next = || {
            let corner = Corner {
                place: reader.place()?,
                color: reader.color()?,
            };
            reader.align();
            Some(corner)
        };
        let Some(corner) = next() else {
            return;
        };
        row.push(corner);
        if row.len() == columns {
            for (top, bottom) in above.windows(2).zip(row.windows(2)) {
                raster.triangle([top[0], top[1], bottom[0]], table);
                raster.triangle([top[1], bottom[1], bottom[0]], table);
            }
            above = std::mem::take(&mut row);
        }
    }
}

/// Types 6 and 7: patches bounded by curves, the second kind with the
/// four control points inside given too.
fn patches(reader: &mut Corners<'_>, is_tensor: bool, raster: &mut Raster, table: Option<&[Rgb]>) {
    let count = if is_tensor { 16 } else { 12 };
    // The twelve points around the edge, then those inside.
    let mut points = [Point::default(); 16];
    let mut colors = [[0.0f32; 3]; 4];
    for piece in 0..PIECES {
        let mut read = || {
            let flag = reader.flag()?;
            let kept = if flag == 0 || piece == 0 { 0 } else { 4 };
            if kept == 4 {
                // The edge the last patch shares, and its colours.
                let first = 3 * (flag.min(3) as usize);
                let edge: [Point; 4] = std::array::from_fn(|at| points[(first + at) % 12]);
                let shared = [
                    colors[flag.min(3) as usize],
                    colors[(flag.min(3) as usize + 1) % 4],
                ];
                points[..4].copy_from_slice(&edge);
                colors[..2].copy_from_slice(&shared);
            }
            for point in &mut points[kept..count] {
                *point = reader.place()?;
            }
            for color in &mut colors[kept / 2..] {
                *color = reader.color()?;
            }
            reader.align();
            Some(())
        };
        if read().is_none() || raster.work > 1 << 32 {
            return;
        }
        patch(&points, &colors, is_tensor, raster, table);
    }
}

fn patch(
    edge: &[Point; 16],
    colors: &[[f32; 3]; 4],
    is_tensor: bool,
    raster: &mut Raster,
    table: Option<&[Rgb]>,
) {
    // The control points as a grid: `grid[row][column]`, the edge going
    // round from the first corner.
    let e = edge;
    let mut grid = [
        [e[0], e[11], e[10], e[9]],
        [e[1], e[12], e[15], e[8]],
        [e[2], e[13], e[14], e[7]],
        [e[3], e[4], e[5], e[6]],
    ];
    if !is_tensor {
        // The points a Coons patch has inside, from those around.
        let g = grid;
        let inner =
            |a: Point, b: Point, c: Point, d: Point, f: Point, h: Point, i: Point, j: Point| {
                let sum = a
                    .scale(-4.0)
                    .plus(b.plus(c).scale(6.0))
                    .plus(d.plus(f).scale(-2.0))
                    .plus(h.plus(i).scale(3.0))
                    .plus(j.scale(-1.0));
                sum.scale(1.0 / 9.0)
            };
        grid[1][1] = inner(
            g[0][0], g[0][1], g[1][0], g[0][3], g[3][0], g[3][1], g[1][3], g[3][3],
        );
        grid[1][2] = inner(
            g[0][3], g[0][2], g[1][3], g[0][0], g[3][3], g[3][2], g[1][0], g[3][0],
        );
        grid[2][1] = inner(
            g[3][0], g[3][1], g[2][0], g[3][3], g[0][0], g[0][1], g[2][3], g[0][3],
        );
        grid[2][2] = inner(
            g[3][3], g[3][2], g[2][3], g[3][0], g[0][3], g[0][2], g[2][0], g[0][0],
        );
    }
    let mut bounds = Rect::EMPTY;
    for point in grid.iter().flatten() {
        bounds.include(*point);
    }
    let seen = Rect::new(
        raster.left,
        raster.top,
        raster.width as f64,
        raster.height as f64,
    );
    if !bounds.is_finite() || bounds.intersect(&seen).is_empty() {
        return;
    }
    // As many pieces as leave each a few pixels across.
    let side = bounds.width().max(bounds.height());
    let steps = (side / 4.0).ceil().clamp(2.0, 40.0) as usize;
    let weights = |t: f64| {
        let u = 1.0 - t;
        [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t]
    };
    let corner = |row: usize, column: usize| {
        let (v, u) = (row as f64 / steps as f64, column as f64 / steps as f64);
        let (down, across) = (weights(v), weights(u));
        let mut place = Point::default();
        for (line, down) in grid.iter().zip(down) {
            for (point, across) in line.iter().zip(across) {
                place = place.plus(point.scale(down * across));
            }
        }
        let (v, u) = (v as f32, u as f32);
        let color = std::array::from_fn(|channel| {
            let near = colors[0][channel] * (1.0 - v) + colors[1][channel] * v;
            let far = colors[3][channel] * (1.0 - v) + colors[2][channel] * v;
            near * (1.0 - u) + far * u
        });
        Corner { place, color }
    };
    let mut above: Vec<Corner> = (0..=steps).map(|column| corner(0, column)).collect();
    for row in 1..=steps {
        let line: Vec<Corner> = (0..=steps).map(|column| corner(row, column)).collect();
        for (top, bottom) in above.windows(2).zip(line.windows(2)) {
            raster.triangle([top[0], top[1], bottom[0]], table);
            raster.triangle([top[1], bottom[1], bottom[0]], table);
        }
        above = line;
    }
}
