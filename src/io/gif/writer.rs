//! Writes a GIF a frame at a time. Each frame stores the rectangle that
//! changed (`image::animation::Planner`), what did not change in it as the
//! transparent index, in the shared palette when that has its colours, in
//! its own exact one when 256 do, and otherwise in one chosen for what is
//! drawn (`palette`), dithered.

use std::io::{self, Write};

use super::lzw;
use super::palette::{Mapper, Quantizer};
use crate::format::{Dither, Effort};
use crate::image::animation::{
    Clock, ColorSet, Disposal, Frame, FrameSink, Patch, Piece, Planner, Rules, invalid,
};

/// How a GIF is written.
#[derive(Debug, Clone)]
pub struct GifOptions {
    /// How many times it plays; 0 is without end.
    pub plays: u32,
    /// 1 to 100, for frames of more than 256 colours: how small a change
    /// from the last frame is drawn, and how strongly it is dithered.
    /// Frames of 256 colours or fewer are always exact.
    pub quality: u8,
    pub dither: Dither,
    pub effort: Effort,
    /// The colours of every frame, when they are known beforehand to be 255
    /// or fewer: written once instead of with each frame that needs them.
    pub palette: Vec<[u8; 3]>,
}

impl Default for GifOptions {
    fn default() -> GifOptions {
        GifOptions {
            plays: 0,
            quality: super::DEFAULT_QUALITY,
            dither: Dither::default(),
            effort: Effort::default(),
            palette: Vec::new(),
        }
    }
}

/// A GIF written a frame at a time.
pub struct GifWriter<'a> {
    planner: Planner,
    quality: u8,
    out: Out<'a>,
}

/// Everything behind the planner: what turns pieces into bytes.
struct Out<'a> {
    sink: Box<dyn Write + 'a>,
    width: u32,
    height: u32,
    options: GifOptions,
    clock: Clock,
    /// The shared palette, once it is written (or given).
    shared: Option<ColorSet>,
    is_started: bool,
    quantizer: Quantizer,
    encoder: lzw::Encoder,
    indexes: Vec<u8>,
    /// Where a pixel that did not change also has its own colour in the
    /// palette: that index (`lzw::Encoder::encode`'s `either`).
    either: Vec<u8>,
    bytes: Vec<u8>,
    reduced_frames: u32,
}

/// The most a GIF plays: once, and as often again as 16 bits hold.
const MOST_PLAYS: u32 = 65_536;

impl<'a> GifWriter<'a> {
    pub fn new(
        sink: impl Write + 'a,
        width: u32,
        height: u32,
        options: GifOptions,
    ) -> io::Result<GifWriter<'a>> {
        GifWriter::open(Box::new(sink), width, height, options)
    }

    fn open(
        sink: Box<dyn Write + 'a>,
        width: u32,
        height: u32,
        options: GifOptions,
    ) -> io::Result<GifWriter<'a>> {
        if width == 0 || height == 0 || width > 65_535 || height > 65_535 {
            return Err(invalid("a GIF holds 1 to 65535 pixels on a side"));
        }
        let rules = Rules {
            draws_transparent: false,
            restores: true,
            step: 1,
            binary_alpha: true,
        };
        let mut shared = None;
        if !options.palette.is_empty() {
            let mut exact = ColorSet::new();
            for [red, green, blue] in &options.palette {
                if !exact.add(u32::from_le_bytes([*red, *green, *blue, 255]), 255) {
                    return Err(invalid("a GIF's shared palette holds 255 colours at most"));
                }
            }
            shared = Some(exact);
        }
        Ok(GifWriter {
            planner: Planner::new(width, height, rules)?,
            quality: options.quality.clamp(1, 100),
            out: Out {
                sink,
                width,
                height,
                options,
                clock: Clock::new(100, 65_535),
                shared,
                is_started: false,
                quantizer: Quantizer::new(),
                encoder: lzw::Encoder::new(),
                indexes: Vec::new(),
                either: Vec::new(),
                bytes: Vec::new(),
                reduced_frames: 0,
            },
        })
    }

    /// How far a pixel of `frame` may be from what is shown and be left: a
    /// squared distance, none for a frame whose colours can all be had.
    fn tolerance(&self, frame: &Frame<'_>) -> u32 {
        if self.quality >= 100 {
            return 0;
        }
        let step = u32::from(100 - self.quality);
        // At 90 a channel may be off by about 5.
        let tolerance = (step * step * 9 / 4).max(1);
        // Whether what changed has more than 256 colours.
        let stride = self.out.width as usize * 4;
        let left = frame.changed.x as usize * 4;
        let right = left + frame.changed.width as usize * 4;
        let top = frame.changed.y as usize;
        let rows = frame.pixels.chunks_exact(stride).skip(top);
        let mut colors = ColorSet::new();
        let mut last = 0;
        for row in rows.take(frame.changed.height as usize) {
            for pixel in row.get(left..right).unwrap_or_default().chunks_exact(4) {
                let color = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], 255]);
                if pixel[3] >= 128 && color != last {
                    last = color;
                    if !colors.add(color, 256) {
                        return tolerance;
                    }
                }
            }
        }
        0
    }
}

/// The bits of the smallest colour table with `count` entries.
fn table_bits(count: usize) -> u32 {
    let mut bits = 1;
    while (1 << bits) < count {
        bits += 1;
    }
    bits
}

/// The bits of the shared table: it has room for a transparent index past
/// its colours, unless they fill it.
fn shared_bits(count: usize) -> u32 {
    table_bits((count + 1).min(256))
}

/// How a piece's indexes are to be read.
struct Coded {
    /// `None`: the shared palette.
    palette: Option<Vec<u32>>,
    transparent: Option<u8>,
    /// The bits an index takes.
    bits: u32,
    has_either: bool,
}

impl Out<'_> {
    fn write(&mut self, piece: &Piece<'_>) -> io::Result<()> {
        // A frame of 256 colours has no index to spare for what it leaves as
        // it was, and is then drawn whole.
        let coded = match self.exact(piece, false).or_else(|| self.exact(piece, true)) {
            Some(coded) => coded,
            None => self.reduced(piece),
        };
        self.bytes.clear();
        let mut local = coded.palette;
        if !self.is_started {
            self.is_started = true;
            // A palette of the first frame's own is written as the shared
            // one: later frames may do with it.
            if self.shared.is_none()
                && let Some(palette) = local.take()
            {
                let mut exact = ColorSet::new();
                for color in palette {
                    exact.add(color, 256);
                }
                self.shared = Some(exact);
            }
            self.header();
        }
        let delay = self.clock.units(piece.delay) as u16;
        let disposal = match piece.disposal {
            Disposal::Keep => 1u8,
            Disposal::Background => 2,
            Disposal::Previous => 3,
        };
        let flags = (disposal << 2) | u8::from(coded.transparent.is_some());
        let [low, high] = delay.to_le_bytes();
        let transparent = coded.transparent.unwrap_or(0);
        self.bytes
            .extend_from_slice(&[0x21, 0xf9, 4, flags, low, high, transparent, 0, 0x2c]);
        for side in [
            piece.rect.x,
            piece.rect.y,
            piece.rect.width,
            piece.rect.height,
        ] {
            self.bytes.extend_from_slice(&(side as u16).to_le_bytes());
        }
        match &local {
            None => self.bytes.push(0),
            Some(palette) => {
                self.bytes.push(0x80 | (coded.bits - 1) as u8);
                table(palette, coded.bits, &mut self.bytes);
            }
        }
        let either = coded.has_either.then_some(self.either.as_slice());
        self.encoder
            .encode(&self.indexes, either, coded.bits, &mut self.bytes);
        self.sink.write_all(&self.bytes)
    }

    fn header(&mut self) {
        let out = &mut self.bytes;
        out.extend_from_slice(b"GIF89a");
        out.extend_from_slice(&(self.width as u16).to_le_bytes());
        out.extend_from_slice(&(self.height as u16).to_le_bytes());
        let colors = self
            .shared
            .as_ref()
            .map_or(&[][..], |shared| &shared.colors);
        let bits = shared_bits(colors.len());
        out.extend_from_slice(&[0xf0 | (bits - 1) as u8, 0, 0]);
        table(colors, bits, out);
        if self.options.plays != 1 {
            let repeats = match self.options.plays {
                0 => 0,
                plays => (plays.min(MOST_PLAYS) - 1) as u16,
            };
            let [low, high] = repeats.to_le_bytes();
            out.extend_from_slice(b"\x21\xff\x0bNETSCAPE2.0\x03\x01");
            out.extend_from_slice(&[low, high, 0]);
        }
    }

    /// Indexes the piece in the shared palette or an exact one of its own;
    /// `None` when it draws too many colours. `draws_all` draws what did not
    /// change too.
    fn exact(&mut self, piece: &Piece<'_>, draws_all: bool) -> Option<Coded> {
        // The colours drawn, and whether any pixel is left as it was.
        let mut colors = ColorSet::new();
        let mut leaves = false;
        let mut last = 0;
        for (before, after) in piece.rows() {
            for (old, new) in before.iter().zip(after) {
                if *new == 0 || (old == new && !draws_all) {
                    leaves = true;
                } else if *new != last {
                    last = *new;
                    if !colors.add(*new, 256) {
                        return None;
                    }
                }
            }
        }
        if leaves && colors.colors.len() > 255 {
            return None;
        }
        let shared = self.shared.as_ref().filter(|shared| {
            let room = usize::from(leaves);
            shared.colors.len() + room <= 256
                && colors
                    .colors
                    .iter()
                    .all(|color| shared.index(*color).is_some())
        });
        let is_shared = shared.is_some();
        let palette = shared.unwrap_or(&colors);
        // One past the palette's colours, or without a use for it any.
        let transparent = palette.colors.len().min(255) as u8;
        self.indexes.clear();
        self.either.clear();
        for (before, after) in piece.rows() {
            for (old, new) in before.iter().zip(after) {
                if *new != 0 && (old != new || draws_all) {
                    let index = palette.index(*new).unwrap_or(0);
                    self.indexes.push(index);
                    self.either.push(index);
                } else {
                    let own = palette.index(*new);
                    self.indexes.push(transparent);
                    self.either.push(own.unwrap_or(transparent));
                }
            }
        }
        Some(Coded {
            bits: if is_shared {
                shared_bits(palette.colors.len())
            } else {
                table_bits(colors.colors.len() + usize::from(leaves))
            },
            palette: (!is_shared).then_some(colors.colors),
            transparent: leaves.then_some(transparent),
            has_either: leaves && self.options.effort != Effort::Fast,
        })
    }

    /// Indexes the piece in a palette chosen for what it draws.
    fn reduced(&mut self, piece: &Piece<'_>) -> Coded {
        self.reduced_frames += 1;
        let mut leaves = false;
        for (before, after) in piece.rows() {
            for (old, new) in before.iter().zip(after) {
                if old == new {
                    leaves = true;
                } else {
                    self.quantizer.add(*new);
                }
            }
        }
        let rounds = match self.options.effort {
            Effort::Fast => 1,
            Effort::Balanced => 4,
            Effort::Max => 16,
        };
        let palette = self.quantizer.palette(256 - usize::from(leaves), rounds);
        let transparent = palette.len().min(255) as u8;
        let width = piece.rect.width as usize;
        self.indexes.clear();
        self.indexes
            .resize(width * piece.rect.height as usize, transparent);
        // Down to half the strength at the lowest quality.
        let strength = 128 + 128 * i32::from(self.options.quality.clamp(1, 100)) / 100;
        let mut mapper = Mapper::new(&palette, width, self.options.dither, strength);
        let rows = piece.rows().zip(self.indexes.chunks_exact_mut(width));
        for (y, ((before, after), indexes)) in (piece.rect.y as usize..).zip(rows) {
            let place = (piece.rect.x as usize, y);
            mapper.row(after, |at| before[at] != after[at], place, indexes);
        }
        Coded {
            bits: table_bits(palette.len() + usize::from(leaves)),
            palette: Some(
                palette
                    .iter()
                    .map(|[red, green, blue]| u32::from_le_bytes([*red, *green, *blue, 255]))
                    .collect(),
            ),
            transparent: leaves.then_some(transparent),
            has_either: false,
        }
    }
}

/// Writes a colour table of `1 << bits` entries.
fn table(colors: &[u32], bits: u32, out: &mut Vec<u8>) {
    let start = out.len();
    for color in colors {
        out.extend_from_slice(&color.to_le_bytes()[..3]);
    }
    out.resize(start + (3 << bits), 0);
}

impl FrameSink for GifWriter<'_> {
    fn frame(&mut self, frame: &Frame<'_>) -> io::Result<()> {
        let tolerance = self.tolerance(frame);
        let out = &mut self.out;
        self.planner
            .push(frame, tolerance, &mut |piece| out.write(piece))
    }

    fn finish(&mut self) -> io::Result<Option<Patch>> {
        let out = &mut self.out;
        self.planner.finish(&mut |piece| out.write(piece))?;
        out.sink.write_all(&[0x3b])?;
        out.sink.flush()?;
        Ok(None)
    }

    fn losses(&self) -> Vec<String> {
        let mut losses = Vec::new();
        if self.out.reduced_frames > 0 {
            losses.push(format!(
                "{} with more colours than a GIF frame holds reduced to 256",
                match self.out.reduced_frames {
                    1 => "1 frame".to_string(),
                    count => format!("{count} frames"),
                }
            ));
        }
        if self.planner.is_partly_transparent() {
            losses.push("partly transparent pixels made opaque or fully transparent".to_string());
        }
        if self.out.clock.is_rounded {
            losses
                .push("frame delays rounded to hundredths of a second (at least two)".to_string());
        }
        if self.out.options.plays > MOST_PLAYS {
            losses.push(format!("the animation plays {MOST_PLAYS} times at most"));
        }
        losses
    }
}
