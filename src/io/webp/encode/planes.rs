//! Rows of pixels, as they come, into the planes of a picture.

use super::search::Picture;
use super::yuv;
use crate::image::ColorType;

/// Rows held before they are converted: enough for several threads to have
/// work for each.
const BAND: usize = 64;

/// A picture being taken in.
#[derive(Default)]
pub(crate) struct Planes {
    pub(super) picture: Picture,
    pub(super) width: usize,
    pub(super) height: usize,
    /// The alpha plane, once a pixel is not opaque.
    pub(super) alpha: Vec<u8>,
    color: ColorType,
    /// Rows taken but not converted, and how many are.
    held: Vec<u8>,
    done: usize,
    taken: usize,
}

impl Planes {
    pub(crate) fn new(width: usize, height: usize, color: ColorType) -> Planes {
        let (wide, high) = (width.div_ceil(16), height.div_ceil(16));
        Planes {
            picture: Picture {
                wide,
                high,
                y: vec![0; wide * high * 256],
                u: vec![0; wide * high * 64],
                v: vec![0; wide * high * 64],
            },
            width,
            height,
            alpha: Vec::new(),
            color,
            held: Vec::new(),
            done: 0,
            taken: 0,
        }
    }

    /// Takes the next row; whether it was the last.
    pub(crate) fn row(&mut self, pixels: &[u8], threads: usize) -> bool {
        let line = self.width * self.color.channels();
        self.held.extend_from_slice(&pixels[..line]);
        self.taken += 1;
        let is_last = self.taken == self.height;
        if is_last || self.taken - self.done == BAND * threads.max(1) {
            self.convert(threads);
        }
        is_last
    }

    /// Converts the rows held: an even number of them, but at the end.
    fn convert(&mut self, threads: usize) {
        let held = std::mem::take(&mut self.held);
        let color = self.color;
        let (width, first) = (self.width, self.done);
        let line = width * color.channels();
        if matches!(color, ColorType::GrayAlpha | ColorType::Rgba) {
            self.take_alpha(&held);
        }
        let has_alpha = !self.alpha.is_empty();
        let stride = self.picture.wide * 16;
        let half = stride / 2;
        let bands = held
            .chunks(BAND * line)
            .zip(self.picture.y[first * stride..].chunks_mut(BAND * stride))
            .zip(self.picture.u[first / 2 * half..].chunks_mut(BAND / 2 * half))
            .zip(self.picture.v[first / 2 * half..].chunks_mut(BAND / 2 * half));
        let mut tasks: Vec<Box<dyn FnOnce() + Send + '_>> = Vec::new();
        for (((pixels, y), u), v) in bands {
            tasks.push(Box::new(move || {
                let out = Band { y, u, v, stride };
                match (color, has_alpha) {
                    (ColorType::Gray, _) => out.gray::<1>(pixels, width),
                    (ColorType::GrayAlpha, _) => out.gray::<2>(pixels, width),
                    (ColorType::Rgb, _) => out.color::<3>(pixels, width, false),
                    (ColorType::Rgba, _) => out.color::<4>(pixels, width, has_alpha),
                }
            }));
        }
        if threads <= 1 {
            tasks.into_iter().for_each(|task| task());
        } else {
            super::super::writer::run_all(tasks);
        }
        self.done = self.taken;
        self.held = held;
        self.held.clear();
        if self.done == self.height {
            self.held = Vec::new();
            self.pad();
        }
    }

    fn take_alpha(&mut self, held: &[u8]) {
        let channels = self.color.channels();
        let alphas = held.chunks_exact(channels).map(|pixel| pixel[channels - 1]);
        if self.alpha.is_empty() {
            if alphas.clone().all(|alpha| alpha == 255) {
                return;
            }
            self.alpha = Vec::with_capacity(self.width * self.height);
            self.alpha.resize(self.width * self.done, 255);
        }
        self.alpha.extend(alphas);
    }

    /// Repeats the last row down to the end of the last macroblock.
    fn pad(&mut self) {
        let stride = self.picture.wide * 16;
        let chroma_height = self.height.div_ceil(2);
        for (plane, stride, rows) in [
            (&mut self.picture.y, stride, self.height),
            (&mut self.picture.u, stride / 2, chroma_height),
            (&mut self.picture.v, stride / 2, chroma_height),
        ] {
            let last = (rows - 1) * stride..rows * stride;
            let mut at = last.end;
            while at < plane.len() {
                plane.copy_within(last.clone(), at);
                at += stride;
            }
        }
    }
}

/// The part of the planes a band of rows goes into.
struct Band<'a> {
    y: &'a mut [u8],
    u: &'a mut [u8],
    v: &'a mut [u8],
    stride: usize,
}

/// Repeats the last of `length` samples to the end of the row.
fn extend(row: &mut [u8], length: usize) {
    let last = row[length - 1];
    row[length..].fill(last);
}

impl Band<'_> {
    fn gray<const N: usize>(self, pixels: &[u8], width: usize) {
        for (pixels, out) in pixels
            .chunks_exact(width * N)
            .zip(self.y.chunks_exact_mut(self.stride))
        {
            for (out, pixel) in out.iter_mut().zip(pixels.chunks_exact(N)) {
                let value = i32::from(pixel[0]);
                *out = yuv::luma(value, value, value);
            }
            extend(out, width);
        }
        self.u.fill(128);
        self.v.fill(128);
    }

    fn color<const N: usize>(self, pixels: &[u8], width: usize, has_alpha: bool) {
        let line = width * N;
        for (pixels, out) in pixels
            .chunks_exact(line)
            .zip(self.y.chunks_exact_mut(self.stride))
        {
            yuv::luma_row::<N>(pixels, &mut out[..width]);
            extend(out, width);
        }
        let half = width.div_ceil(2);
        let light = yuv::Light::new();
        let rows = self.u.chunks_exact_mut(self.stride / 2);
        let rows = rows.zip(self.v.chunks_exact_mut(self.stride / 2));
        for (pair, (u, v)) in pixels.chunks(line * 2).zip(rows) {
            let upper = &pair[..line];
            let lower = if pair.len() > line {
                &pair[line..]
            } else {
                upper
            };
            if has_alpha {
                yuv::chroma_row_seen(upper, lower, &mut u[..half], &mut v[..half]);
            } else {
                let rows = (upper, lower);
                yuv::chroma_row::<N>(&light, rows, &mut u[..half], &mut v[..half]);
            }
            extend(u, half);
            extend(v, half);
        }
    }
}
