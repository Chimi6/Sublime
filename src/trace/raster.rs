//! The picture as tracing reads it: pixels held whole with their colour
//! multiplied by their alpha, so that the pixels along an edge lie on the
//! straight line between the two colours they mix, transparency among
//! them.

use std::io;

use crate::image::ColorType;
use crate::io::png::RowSink;
use crate::limits::{LimitError, TRACE_PIXELS};

/// A pixel: red, green and blue multiplied by alpha, and alpha.
pub type Pixel = [u8; 4];

/// A picture held for tracing.
#[derive(Default, Clone)]
pub struct Raster {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Pixel>,
}

impl Raster {
    pub fn at(&self, column: usize, row: usize) -> Pixel {
        self.pixels[row * self.width + column]
    }

    /// The picture with a transparent pixel all round, so that a shape
    /// that reaches its border has an edge there like any other.
    pub fn framed(&self) -> Raster {
        let width = self.width + 2;
        let mut pixels = Vec::with_capacity(width * (self.height + 2));
        pixels.resize(width, [0; 4]);
        for row in self.pixels.chunks_exact(self.width.max(1)) {
            pixels.push([0; 4]);
            pixels.extend_from_slice(row);
            pixels.push([0; 4]);
        }
        pixels.resize(width * (self.height + 2), [0; 4]);
        Raster {
            width,
            height: self.height + 2,
            pixels,
        }
    }

    /// The picture with every `factor` by `factor` pixels made one.
    pub fn shrunk(&self, factor: usize) -> Raster {
        let mut gather = Gather::shrinking(self.width, self.height, factor);
        for row in self.pixels.chunks_exact(self.width.max(1)) {
            gather.add(row);
        }
        gather.finish()
    }
}

/// Takes a reader's rows and holds them as a `Raster`, shrunk on the way
/// when the picture has more pixels than are traced.
#[derive(Default)]
pub struct Gather {
    raster: Raster,
    channels: usize,
    /// The picture's own size.
    pub full: (usize, usize),
    /// How many of its pixels, each way, one held pixel is.
    pub factor: usize,
    /// The colours of the see-through pixels as they were read, in the
    /// order they came (of a picture held at its own size): multiplied by
    /// a small alpha, a colour is not to be had back.
    pub faint: Vec<[u8; 3]>,
    line: Vec<Pixel>,
    sums: Vec<[u32; 5]>,
    gathered: usize,
}

impl Gather {
    fn shrinking(width: usize, height: usize, factor: usize) -> Gather {
        let raster = Raster {
            width: width.div_ceil(factor),
            height: height.div_ceil(factor),
            pixels: Vec::with_capacity(width.div_ceil(factor) * height.div_ceil(factor)),
        };
        Gather {
            sums: vec![[0; 5]; if factor > 1 { raster.width } else { 0 }],
            raster,
            channels: 4,
            full: (width, height),
            factor,
            faint: Vec::new(),
            line: Vec::with_capacity(width),
            gathered: 0,
        }
    }

    fn add(&mut self, row: &[Pixel]) {
        if self.factor <= 1 {
            self.raster.pixels.extend_from_slice(row);
            return;
        }
        for (sum, block) in self.sums.iter_mut().zip(row.chunks(self.factor)) {
            for pixel in block {
                for (total, value) in sum.iter_mut().zip(pixel) {
                    *total += u32::from(*value);
                }
            }
            sum[4] += block.len() as u32;
        }
        self.gathered += 1;
        if self.gathered == self.factor {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.gathered == 0 {
            return;
        }
        for sum in &mut self.sums {
            let count = sum[4].max(1);
            let mean = |total: u32| ((total + count / 2) / count) as u8;
            self.raster
                .pixels
                .push([mean(sum[0]), mean(sum[1]), mean(sum[2]), mean(sum[3])]);
            *sum = [0; 5];
        }
        self.gathered = 0;
    }

    /// The picture, once every row is in.
    pub fn finish(mut self) -> Raster {
        self.flush();
        // A reader is held to its rows (`image::checked`); short of them
        // the rest is transparent.
        let expected = self.raster.width * self.raster.height;
        self.raster.pixels.resize(expected, [0; 4]);
        self.raster
    }
}

fn multiplied(value: u8, alpha: u8) -> u8 {
    ((u32::from(value) * u32::from(alpha) + 127) / 255) as u8
}

impl RowSink for Gather {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> io::Result<()> {
        let (width, height) = (width as usize, height as usize);
        let mut factor = 1;
        while width.div_ceil(factor) as u64 * height.div_ceil(factor) as u64 > TRACE_PIXELS {
            factor += 1;
        }
        // A block's sums stay far from the end of 32 bits.
        if factor > 4096 {
            return Err(LimitError::TooLarge.into());
        }
        *self = Gather::shrinking(width, height, factor);
        self.channels = color.channels();
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> io::Result<()> {
        let mut line = std::mem::take(&mut self.line);
        line.clear();
        match self.channels {
            1 => line.extend(pixels.iter().map(|gray| [*gray, *gray, *gray, 255])),
            2 => line.extend(pixels.chunks_exact(2).map(|pixel| {
                let gray = multiplied(pixel[0], pixel[1]);
                if self.factor == 1 && !matches!(pixel[1], 0 | 255) {
                    self.faint.push([pixel[0]; 3]);
                }
                [gray, gray, gray, pixel[1]]
            })),
            3 => line.extend(
                pixels
                    .chunks_exact(3)
                    .map(|pixel| [pixel[0], pixel[1], pixel[2], 255]),
            ),
            _ => line.extend(pixels.chunks_exact(4).map(|pixel| {
                let alpha = pixel[3];
                if alpha == 255 {
                    return [pixel[0], pixel[1], pixel[2], 255];
                }
                if self.factor == 1 && alpha > 0 {
                    self.faint.push([pixel[0], pixel[1], pixel[2]]);
                }
                [
                    multiplied(pixel[0], alpha),
                    multiplied(pixel[1], alpha),
                    multiplied(pixel[2], alpha),
                    alpha,
                ]
            })),
        }
        self.add(&line);
        self.line = line;
        Ok(())
    }
}
