//! Resizing as rows stream past: a separable resampler fed a source row
//! at a time, and `Resized`, the sink that puts it between an image
//! reader and a writer.
//!
//! Each axis has its own filter. Shrinking averages the source area a
//! target pixel covers (a box over its footprint, fractional edges
//! weighted by coverage): every source pixel counts once, there is no
//! ringing, and it is the cheapest filter that does not alias. Enlarging
//! interpolates with Lanczos-3 (a windowed sinc over six source pixels),
//! the sharpest of the common filters, as ImageMagick and Pillow use it.
//! Colour is resampled premultiplied by alpha, so a transparent pixel's
//! colour never bleeds into its neighbours, then divided back out.
//!
//! Rows are filtered across first, then down. Shrinking down adds each
//! source row into the one or two target rows it covers and hands a
//! target row on when its last source row has come; enlarging keeps the
//! last few filtered rows (Lanczos-3 reads six) and makes each target row
//! from them. Either way only a handful of rows is held, whatever the
//! image's height.

use std::collections::VecDeque;
use std::io;

use super::ColorType;
use super::size::{Geometry, ResizeOptions};
use crate::io::png::RowSink;
use crate::limits;

/// The Lanczos-3 kernel at `distance` source pixels.
fn lanczos3(distance: f64) -> f64 {
    let distance = distance.abs();
    if distance < 1e-9 {
        return 1.0;
    }
    if distance >= 3.0 {
        return 0.0;
    }
    let angle = std::f64::consts::PI * distance;
    3.0 * angle.sin() * (angle / 3.0).sin() / (angle * angle)
}

/// One axis's filter: for each target index, the first source index it
/// reads and the weights of that index and the ones after it.
#[derive(Debug)]
struct Axis {
    first: Vec<usize>,
    /// Where each target's weights start in `weights`; one entry more
    /// than there are targets.
    offsets: Vec<usize>,
    weights: Vec<f32>,
    /// Whether this axis shrinks (or keeps) the source: a box filter.
    shrinks: bool,
}

impl Axis {
    /// The filter from `source` pixels, of which the run `start` to
    /// `start + length` is drawn, to `target` pixels.
    fn new(source: usize, start: f64, length: f64, target: usize) -> Axis {
        let ratio = length / target as f64;
        let shrinks = ratio >= 1.0;
        let mut axis = Axis {
            first: Vec::with_capacity(target),
            offsets: Vec::with_capacity(target + 1),
            weights: Vec::new(),
            shrinks,
        };
        axis.offsets.push(0);
        let last = source.saturating_sub(1);
        let mut row: Vec<f64> = Vec::new();
        for index in 0..target {
            row.clear();
            let first;
            if shrinks {
                let from = start + index as f64 * ratio;
                let to = (from + ratio).min(source as f64);
                first = (from.floor() as usize).min(last);
                let mut at = first;
                while (at as f64) < to && at < source {
                    let covered = to.min(at as f64 + 1.0) - from.max(at as f64);
                    row.push(covered.max(0.0));
                    at += 1;
                }
            } else {
                // Pixel centres: target `index` sits at this source position.
                let centre = start + (index as f64 + 0.5) * ratio;
                let low = (centre - 3.0).floor() as i64;
                let high = (centre + 3.0).ceil() as i64;
                first = low.clamp(0, last as i64) as usize;
                let end = high.clamp(0, last as i64) as usize;
                row.resize(end - first + 1, 0.0);
                for tap in low..=high {
                    let weight = lanczos3(tap as f64 + 0.5 - centre);
                    // Past an edge, the edge pixel is repeated.
                    let at = tap.clamp(0, last as i64) as usize;
                    row[at - first] += weight;
                }
            }
            // Trim weights of nothing from both ends.
            let leading = row.iter().take_while(|weight| **weight == 0.0).count();
            let kept = row.len()
                - row
                    .iter()
                    .rev()
                    .take_while(|weight| **weight == 0.0)
                    .count();
            let (first, row) = if leading < kept {
                (first + leading, &row[leading..kept])
            } else {
                (first, &row[..row.len().min(1)])
            };
            let total: f64 = row.iter().sum();
            let total = if total.abs() < 1e-12 { 1.0 } else { total };
            axis.first.push(first);
            axis.weights
                .extend(row.iter().map(|weight| (weight / total) as f32));
            if row.is_empty() {
                axis.weights.push(1.0);
            }
            axis.offsets.push(axis.weights.len());
        }
        axis
    }

    fn taps(&self, target: usize) -> (usize, &[f32]) {
        let weights = &self.weights[self.offsets[target]..self.offsets[target + 1]];
        (self.first[target], weights)
    }

    /// The last source index target `target` reads.
    fn last(&self, target: usize) -> usize {
        let (first, weights) = self.taps(target);
        first + weights.len() - 1
    }

    /// The most source indices one target reads.
    fn widest(&self) -> usize {
        self.offsets
            .windows(2)
            .map(|pair| pair[1] - pair[0])
            .max()
            .unwrap_or(1)
    }
}

/// Source row samples as floats, colour premultiplied by alpha (the last
/// of `channels` when there are 2 or 4). The samples are converted
/// alike whatever the layout; only alpha needs the pixels.
fn decode(pixels: &[u8], channels: usize, deep: bool, line: &mut [f32]) {
    if deep {
        for (value, pair) in line.iter_mut().zip(pixels.chunks_exact(2)) {
            *value = f32::from(u16::from_be_bytes([pair[0], pair[1]]));
        }
    } else {
        for (value, byte) in line.iter_mut().zip(pixels) {
            *value = f32::from(*byte);
        }
    }
    if channels % 2 == 0 {
        let max = if deep { 65535.0 } else { 255.0 };
        for pixel in line.chunks_exact_mut(channels) {
            let (colour, alpha) = pixel.split_at_mut(channels - 1);
            let share = alpha[0] / max;
            for value in colour {
                *value *= share;
            }
        }
    }
}

/// Filters one row across: each target pixel the weighted sum of the
/// source pixels its taps name.
fn across<const N: usize>(axis: &Axis, line: &[f32], out: &mut [f32]) {
    for (target, cell) in out.chunks_exact_mut(N).enumerate() {
        let (first, weights) = axis.taps(target);
        let mut sums = [0.0f32; N];
        let source = &line[first * N..(first + weights.len()) * N];
        for (weight, pixel) in weights.iter().zip(source.chunks_exact(N)) {
            for channel in 0..N {
                sums[channel] += weight * pixel[channel];
            }
        }
        cell.copy_from_slice(&sums);
    }
}

/// Target samples from filtered sums: alpha clamped, colour divided back
/// out of it (in place), each rounded to the nearest sample.
fn encode(sums: &mut [f32], channels: usize, deep: bool, pixels: &mut [u8]) {
    let max = if deep { 65535.0f32 } else { 255.0 };
    if channels % 2 == 0 {
        for pixel in sums.chunks_exact_mut(channels) {
            let (colour, alpha) = pixel.split_at_mut(channels - 1);
            let opacity = alpha[0].clamp(0.0, max);
            let divisor = if opacity > 0.0 { max / opacity } else { 0.0 };
            for value in colour {
                *value *= divisor;
            }
            alpha[0] = opacity;
        }
    }
    if deep {
        for (value, pair) in sums.iter().zip(pixels.chunks_exact_mut(2)) {
            let sample = (value.clamp(0.0, max) + 0.5) as u16;
            pair.copy_from_slice(&sample.to_be_bytes());
        }
    } else {
        for (value, byte) in sums.iter().zip(pixels.iter_mut()) {
            *byte = (value.clamp(0.0, max) + 0.5) as u8;
        }
    }
}

/// The target rows being built.
enum Down {
    /// Shrinking: each open target row's running sum, oldest first, and
    /// the next target row to open.
    Sums {
        open: VecDeque<(usize, Vec<f32>)>,
        next: usize,
        spare: Vec<Vec<f32>>,
    },
    /// Enlarging: the last filtered source rows, by source row modulo
    /// their count, and the next target row to make.
    Ring {
        rows: Vec<Vec<f32>>,
        next: usize,
        sum: Vec<f32>,
    },
}

/// Resamples an image fed a source row at a time.
pub struct Resampler {
    channels: usize,
    deep: bool,
    across: Axis,
    down_axis: Axis,
    down: Down,
    /// The source row as floats.
    line: Vec<f32>,
    /// The source row filtered across.
    filtered: Vec<f32>,
    /// A finished target row's bytes.
    out: Vec<u8>,
    source_row: usize,
}

/// A float buffer of `count` samples, when that fits the budget.
fn floats(count: usize) -> io::Result<Vec<f32>> {
    limits::bytes(count as u64, 4)?;
    Ok(vec![0.0; count])
}

impl Resampler {
    /// A resampler from a `width` by `height` source of `color` (16-bit
    /// samples when `deep`) to `geometry`.
    pub fn new(
        width: u32,
        height: u32,
        color: ColorType,
        deep: bool,
        geometry: &Geometry,
    ) -> io::Result<Resampler> {
        let channels = color.channels();
        let sample_bits = if deep { 16 } else { 8 };
        limits::Dimensions::new(
            geometry.width,
            geometry.height,
            channels as u64 * sample_bits,
        )
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "the resized image, {}x{}, is too large to hold",
                    geometry.width, geometry.height
                ),
            )
        })?;
        let [left, top, kept_width, kept_height] = geometry.window;
        let across = Axis::new(width as usize, left, kept_width, geometry.width as usize);
        let down_axis = Axis::new(height as usize, top, kept_height, geometry.height as usize);
        let target_row = geometry.width as usize * channels;
        let down = if down_axis.shrinks {
            Down::Sums {
                open: VecDeque::new(),
                next: 0,
                spare: Vec::new(),
            }
        } else {
            let mut rows = Vec::new();
            for _ in 0..down_axis.widest() {
                rows.push(floats(target_row)?);
            }
            Down::Ring {
                rows,
                next: 0,
                sum: floats(target_row)?,
            }
        };
        let out_bytes = limits::bytes(target_row as u64, if deep { 2 } else { 1 })?;
        Ok(Resampler {
            channels,
            deep,
            across,
            down_axis,
            down,
            line: floats(width as usize * channels)?,
            filtered: floats(target_row)?,
            out: vec![0; out_bytes],
            source_row: 0,
        })
    }

    /// Takes the next source row, handing `emit` each target row it
    /// completes, top first.
    pub fn row(
        &mut self,
        pixels: &[u8],
        emit: &mut dyn FnMut(&[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let source_row = self.source_row;
        self.source_row += 1;
        if !self.wanted(source_row) {
            return Ok(());
        }
        let deep = self.deep;
        decode(pixels, self.channels, deep, &mut self.line);
        match self.channels {
            1 => across::<1>(&self.across, &self.line, &mut self.filtered),
            2 => across::<2>(&self.across, &self.line, &mut self.filtered),
            3 => across::<3>(&self.across, &self.line, &mut self.filtered),
            _ => across::<4>(&self.across, &self.line, &mut self.filtered),
        }
        let targets = self.down_axis.first.len();
        match &mut self.down {
            Down::Sums { open, next, spare } => {
                while *next < targets && self.down_axis.first[*next] <= source_row {
                    let mut sum = spare.pop().unwrap_or_default();
                    sum.clear();
                    sum.resize(self.filtered.len(), 0.0);
                    open.push_back((*next, sum));
                    *next += 1;
                }
                for (target, sum) in open.iter_mut() {
                    let (first, weights) = self.down_axis.taps(*target);
                    let weight = weights[source_row - first];
                    for (total, value) in sum.iter_mut().zip(&self.filtered) {
                        *total += weight * value;
                    }
                }
                while let Some((target, _)) = open.front() {
                    if self.down_axis.last(*target) != source_row {
                        break;
                    }
                    let Some((_, mut sum)) = open.pop_front() else {
                        break;
                    };
                    encode(&mut sum, self.channels, deep, &mut self.out);
                    emit(&self.out)?;
                    spare.push(sum);
                }
            }
            Down::Ring { rows, next, sum } => {
                let count = rows.len();
                rows[source_row % count].copy_from_slice(&self.filtered);
                while *next < targets && self.down_axis.last(*next) == source_row {
                    let (first, weights) = self.down_axis.taps(*next);
                    sum.fill(0.0);
                    for (offset, weight) in weights.iter().enumerate() {
                        let row = &rows[(first + offset) % count];
                        for (total, value) in sum.iter_mut().zip(row) {
                            *total += weight * value;
                        }
                    }
                    encode(sum, self.channels, deep, &mut self.out);
                    emit(&self.out)?;
                    *next += 1;
                }
            }
        }
        Ok(())
    }

    /// Whether any target row still to be finished reads source row `row`.
    fn wanted(&self, row: usize) -> bool {
        let targets = self.down_axis.first.len();
        let opens = |next: usize| next < targets && self.down_axis.first[next] <= row;
        match &self.down {
            Down::Sums { open, next, .. } => !open.is_empty() || opens(*next),
            Down::Ring { next, .. } => opens(*next),
        }
    }
}

/// A sink in front of a writer that resizes the image as `options` ask,
/// or passes it through untouched when they leave its size as it is.
pub struct Resized<'a> {
    sink: &'a mut dyn RowSink,
    options: &'a ResizeOptions,
    deep: bool,
    resampler: Option<Resampler>,
    note: Option<String>,
}

impl<'a> Resized<'a> {
    pub fn new(sink: &'a mut dyn RowSink, options: &'a ResizeOptions) -> Resized<'a> {
        Resized {
            sink,
            options,
            deep: false,
            resampler: None,
            note: None,
        }
    }

    /// What the resize did, for the conversion report: `None` when the
    /// image kept its size.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }
}

impl RowSink for Resized<'_> {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> io::Result<()> {
        let geometry = self
            .options
            .geometry(width, height)
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
        let Some(geometry) = geometry else {
            return self.sink.start(width, height, color);
        };
        self.resampler = Some(Resampler::new(width, height, color, self.deep, &geometry)?);
        self.note = Some(geometry.describe(width, height));
        self.sink.start(geometry.width, geometry.height, color)
    }

    fn row(&mut self, pixels: &[u8]) -> io::Result<()> {
        match &mut self.resampler {
            Some(resampler) => {
                let sink = &mut *self.sink;
                resampler.row(pixels, &mut |row| sink.row(row))
            }
            None => self.sink.row(pixels),
        }
    }

    fn lays_on_white(&self) -> bool {
        self.sink.lays_on_white()
    }

    fn keeps_density(&self) -> bool {
        self.sink.keeps_density()
    }

    /// The resolution is kept, so a page sized from it (PDF) follows the
    /// new pixel size.
    fn density(&mut self, across: f64, down: f64) {
        self.sink.density(across, down);
    }

    fn turned(&mut self, orientation: u16) {
        self.sink.turned(orientation);
    }

    fn icc_profile(&mut self, profile: &[u8]) -> bool {
        self.sink.icc_profile(profile)
    }

    fn exif(&mut self, exif: &[u8]) -> bool {
        self.sink.exif(exif)
    }

    fn accept_deep(&mut self, color: ColorType) -> bool {
        self.deep = self.sink.accept_deep(color);
        self.deep
    }
}

/// A whole image resampled to `width` by `height` (an icon's entries).
pub fn resample_image(image: &super::Image, width: u32, height: u32) -> io::Result<super::Image> {
    let geometry = Geometry {
        width,
        height,
        window: [0.0, 0.0, f64::from(image.width), f64::from(image.height)],
    };
    let mut resampler = Resampler::new(image.width, image.height, image.color, false, &geometry)?;
    let mut out = super::Image::new(width, height, image.color);
    out.pixels.clear();
    for y in 0..image.height {
        resampler.row(image.row(y), &mut |row| {
            out.pixels.extend_from_slice(row);
            Ok(())
        })?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Image;
    use crate::image::size::Fit;
    use crate::io::png::Collect;

    fn whole(width: u32, height: u32) -> [f64; 4] {
        [0.0, 0.0, f64::from(width), f64::from(height)]
    }

    fn resample(image: &Image, width: u32, height: u32) -> Image {
        resample_image(image, width, height).unwrap()
    }

    fn image(
        width: u32,
        height: u32,
        color: ColorType,
        pixel: impl Fn(u32, u32) -> Vec<u8>,
    ) -> Image {
        let mut image = Image::new(width, height, color);
        image.pixels.clear();
        for y in 0..height {
            for x in 0..width {
                image.pixels.extend(pixel(x, y));
            }
        }
        image
    }

    /// The same filters applied to the whole image at once: every row
    /// across, then each target row from all the rows it reads.
    fn reference(image: &Image, geometry: &Geometry) -> Vec<u8> {
        let channels = image.color.channels();
        let [left, top, kept_width, kept_height] = geometry.window;
        let across_axis = Axis::new(
            image.width as usize,
            left,
            kept_width,
            geometry.width as usize,
        );
        let down_axis = Axis::new(
            image.height as usize,
            top,
            kept_height,
            geometry.height as usize,
        );
        let target_row = geometry.width as usize * channels;
        let mut filtered = Vec::new();
        for y in 0..image.height {
            let mut line = vec![0.0; image.width as usize * channels];
            let mut out = vec![0.0; target_row];
            decode(image.row(y), channels, false, &mut line);
            if channels == 3 {
                across::<3>(&across_axis, &line, &mut out);
            } else {
                across::<4>(&across_axis, &line, &mut out);
            }
            filtered.push(out);
        }
        let mut pixels = Vec::new();
        for target in 0..geometry.height as usize {
            let (first, weights) = down_axis.taps(target);
            let mut sum = vec![0.0f32; target_row];
            for (offset, weight) in weights.iter().enumerate() {
                for (total, value) in sum.iter_mut().zip(&filtered[first + offset]) {
                    *total += weight * value;
                }
            }
            let mut row = vec![0u8; target_row];
            encode(&mut sum, channels, false, &mut row);
            pixels.extend(row);
        }
        pixels
    }

    fn stream(source: &Image, geometry: &Geometry) -> (Vec<u8>, u32) {
        let mut resampler =
            Resampler::new(source.width, source.height, source.color, false, geometry).unwrap();
        let mut streamed = Vec::new();
        let mut rows = 0;
        for y in 0..source.height {
            resampler
                .row(source.row(y), &mut |row| {
                    streamed.extend_from_slice(row);
                    rows += 1;
                    Ok(())
                })
                .unwrap();
        }
        (streamed, rows)
    }

    #[test]
    fn a_constant_image_stays_constant_shrunk_or_enlarged() {
        let source = image(37, 23, ColorType::Rgb, |_, _| vec![77, 140, 201]);
        for (width, height) in [(1, 1), (5, 3), (36, 22), (38, 24), (150, 7), (111, 92)] {
            let out = resample(&source, width, height);
            assert_eq!(out.pixels.len(), (width * height * 3) as usize);
            assert!(
                out.pixels
                    .chunks_exact(3)
                    .all(|cell| cell == [77, 140, 201]),
                "{width}x{height}"
            );
        }
    }

    #[test]
    fn a_gradient_stays_monotone() {
        let source = image(40, 3, ColorType::Gray, |x, _| vec![(x * 6) as u8]);
        for width in [10, 27, 40, 41, 97, 160] {
            let out = resample(&source, width, 3);
            let row = out.row(1);
            assert!(
                row.windows(2).all(|pair| pair[0] <= pair[1]),
                "{width}: {row:?}"
            );
            assert!(row[0] <= 9 && row[row.len() - 1] >= 225, "{width}: {row:?}");
        }
    }

    #[test]
    fn a_box_shrink_averages_its_area() {
        let source = image(2, 2, ColorType::Gray, |x, y| {
            vec![[0, 100, 200, 60][(y * 2 + x) as usize]]
        });
        assert_eq!(resample(&source, 1, 1).pixels, [90]);
        let three = image(3, 1, ColorType::Gray, |x, _| vec![[0, 90, 180][x as usize]]);
        assert_eq!(resample(&three, 2, 1).pixels, [30, 150]);
    }

    #[test]
    fn transparent_pixels_do_not_bleed_colour() {
        // Opaque red beside fully transparent green: red at half alpha.
        let source = image(2, 1, ColorType::Rgba, |x, _| {
            if x == 0 {
                vec![255, 0, 0, 255]
            } else {
                vec![0, 255, 0, 0]
            }
        });
        assert_eq!(resample(&source, 1, 1).pixels, [255, 0, 0, 128]);
        // Enlarged, the edge between them stays red as it fades out.
        let wide = resample(&source, 8, 1);
        for cell in wide.pixels.chunks_exact(4) {
            assert!(cell[3] == 0 || (cell[0] == 255 && cell[1] == 0), "{cell:?}");
        }
    }

    #[test]
    fn sixteen_bit_samples_stay_sixteen_bit() {
        let geometry = Geometry {
            width: 1,
            height: 1,
            window: whole(2, 1),
        };
        let mut resampler = Resampler::new(2, 1, ColorType::Gray, true, &geometry).unwrap();
        let mut out = Vec::new();
        resampler
            .row(&[0x12, 0x34, 0x12, 0x36], &mut |row| {
                out.extend_from_slice(row);
                Ok(())
            })
            .unwrap();
        assert_eq!(out, [0x12, 0x35]);
    }

    #[test]
    fn streaming_matches_the_whole_image() {
        let source = image(53, 41, ColorType::Rgba, |x, y| {
            vec![
                (x * 4) as u8,
                (y * 6) as u8,
                ((x * y) % 251) as u8,
                ((x + y) * 3) as u8,
            ]
        });
        let cases = [
            (13, 10, whole(53, 41)),
            (53, 41 * 3, whole(53, 41)),
            (200, 170, whole(53, 41)),
            (20, 90, whole(53, 41)),
            (30, 30, [6.0, 0.0, 41.0, 41.0]),
        ];
        for (width, height, window) in cases {
            let geometry = Geometry {
                width,
                height,
                window,
            };
            let (streamed, rows) = stream(&source, &geometry);
            assert_eq!(rows, height, "{width}x{height}");
            assert_eq!(streamed, reference(&source, &geometry), "{width}x{height}");
        }
        let rgb = image(31, 17, ColorType::Rgb, |x, y| {
            vec![(x * 8) as u8, (y * 15) as u8, 99]
        });
        let geometry = Geometry {
            width: 9,
            height: 70,
            window: whole(31, 17),
        };
        assert_eq!(stream(&rgb, &geometry).0, reference(&rgb, &geometry));
    }

    #[test]
    fn the_sink_resizes_and_says_so() {
        let options = ResizeOptions {
            width: Some(4),
            height: Some(4),
            fit: Some(Fit::Cover),
            ..ResizeOptions::default()
        };
        let mut collect = Collect::default();
        let mut resized = Resized::new(&mut collect, &options);
        resized.start(8, 4, ColorType::Gray).unwrap();
        for _ in 0..4 {
            resized.row(&[10, 20, 30, 40, 50, 60, 70, 80]).unwrap();
        }
        let note = resized.note().map(str::to_string);
        assert_eq!((collect.image.width, collect.image.height), (4, 4));
        // The centre four columns, at their own size: kept as they are.
        assert_eq!(collect.image.row(0), [30, 40, 50, 60]);
        assert_eq!(
            note.as_deref(),
            Some(
                "resized from 8x4 to 4x4, cropping 2 pixels from the left and 2 from the right to cover the box"
            )
        );
    }

    #[test]
    fn the_sink_passes_an_unchanged_size_through() {
        let options = ResizeOptions {
            width: Some(8),
            ..ResizeOptions::default()
        };
        let mut collect = Collect::default();
        let mut resized = Resized::new(&mut collect, &options);
        resized.start(8, 1, ColorType::Gray).unwrap();
        resized.row(&[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        assert_eq!(resized.note(), None);
        assert_eq!(collect.image.pixels, [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn a_target_too_large_is_refused_before_anything_is_held() {
        let options = ResizeOptions {
            scale: Some(200_000.0),
            ..ResizeOptions::default()
        };
        let mut collect = Collect::default();
        let mut resized = Resized::new(&mut collect, &options);
        assert!(resized.start(100, 100, ColorType::Rgba).is_err());
        // Within the side limit but past the 2 GiB budget.
        let options = ResizeOptions {
            width: Some(1 << 20),
            ..ResizeOptions::default()
        };
        let mut resized = Resized::new(&mut collect, &options);
        assert!(resized.start(1000, 1000, ColorType::Rgba).is_err());
    }
}
