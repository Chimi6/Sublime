//! Writes an animated WebP, a picture a frame, each lossless or, when a
//! quality is given, lossy where that is smaller (`animation.rs` has the
//! format).

use std::io::{self, Write};

use super::writer::{Effort, WebpRows};
use crate::image::ColorType;
use crate::image::animation::{Disposal, Frame, FrameSink, Patch};
use crate::image::planner::{Clock, Piece, Planner, Rules, invalid};
use crate::io::png::RowSink;
use crate::map::HashSet;

/// How an animated WebP is written.
#[derive(Debug, Clone, Copy, Default)]
pub struct WebpOptions {
    /// How many times it plays; 0 is without end.
    pub plays: u32,
    pub effort: Effort,
    /// Leaves out a frame the same as the one before it, which is then shown
    /// for the time of both.
    pub merges: bool,
    /// Codes the frames lossy, at a quality of 1 to 100; without one they
    /// are lossless.
    pub quality: Option<u8>,
}

/// An animated WebP written a frame at a time; one frame is written as a
/// still image. The file's size stands at its start and is
/// written over it at the end (`Patch`).
pub struct WebpAnimationWriter<'a> {
    planner: Planner,
    out: Out<'a>,
}

struct Out<'a> {
    sink: Box<dyn Write + 'a>,
    width: u32,
    height: u32,
    plays: u32,
    effort: Effort,
    quality: Option<u8>,
    clock: Clock,
    /// Bytes written after the RIFF header's eight.
    size: u64,
}

const MOST_PLAYS: u32 = 65_535;

impl<'a> WebpAnimationWriter<'a> {
    pub fn new(
        sink: impl Write + 'a,
        width: u32,
        height: u32,
        options: WebpOptions,
    ) -> io::Result<WebpAnimationWriter<'a>> {
        if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
            return Err(invalid("WebP holds 1 to 16384 pixels on a side"));
        }
        let rules = Rules {
            draws_transparent: true,
            restores: false,
            step: 2,
            binary_alpha: false,
        };
        let mut planner = Planner::new(width, height, rules)?;
        planner.merges = options.merges;
        if options.quality.is_some() && (width > 16_383 || height > 16_383) {
            return Err(invalid("a lossy WebP holds 1 to 16383 pixels on a side"));
        }
        Ok(WebpAnimationWriter {
            planner,
            out: Out {
                sink: Box::new(sink),
                width,
                height,
                plays: options.plays,
                effort: options.effort,
                quality: options.quality,
                clock: Clock::new(1000, 0xff_ffff),
                size: 0,
            },
        })
    }
}

impl Out<'_> {
    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.size += bytes.len() as u64;
        self.sink.write_all(bytes)
    }

    fn write(&mut self, piece: &Piece<'_>) -> io::Result<()> {
        if piece.is_first {
            self.sink.write_all(b"RIFF\0\0\0\0")?;
            let [width, wider, widest, _] = (self.width - 1).to_le_bytes();
            let [height, higher, highest, _] = (self.height - 1).to_le_bytes();
            // Animation and alpha: whether any frame has some is not known.
            self.put(b"WEBPVP8X\x0a\0\0\0\x12\0\0\0")?;
            self.put(&[width, wider, widest, height, higher, highest])?;
            let [low, high] = (self.plays.min(MOST_PLAYS) as u16).to_le_bytes();
            self.put(b"ANIM\x06\0\0\0\0\0\0\0")?;
            self.put(&[low, high])?;
        }
        let mut left = 0u64;
        let mut can_blend = !piece.is_first;
        for (before, after) in piece.rows() {
            for (old, new) in before.iter().zip(after) {
                if old == new {
                    left += 1;
                } else {
                    can_blend &= new >> 24 == 255;
                }
            }
        }
        let mut blends = can_blend && left > 0;
        // Which is smaller is told by trying: by itself a frame that mostly
        // changed is smaller as it is.
        let tries = self.effort != Effort::Fast
            && (self.effort == Effort::Max || left < piece.rect.area() / 2);
        let mut picture = Vec::new();
        if let Some(quality) = self.quality {
            let kept = if blends {
                kept_blocks(piece)
            } else {
                Vec::new()
            };
            blends = kept.contains(&true);
            picture = self.lossy(piece, &kept, quality)?;
            if blends && tries {
                let plain = self.lossy(piece, &[], quality)?;
                if plain.len() <= picture.len() {
                    picture = plain;
                    blends = false;
                }
            }
        }
        if self.quality.is_none() || self.effort != Effort::Fast && has_few_colors(piece) {
            for masks in [can_blend && left > 0, false] {
                let exact = self.lossless(piece, masks)?;
                if picture.is_empty() || exact.len() <= picture.len() {
                    picture = exact;
                    blends = masks;
                }
                if !(masks && tries) {
                    break;
                }
            }
        }
        let duration = self.clock.units(piece.delay);
        let mut head = Vec::with_capacity(24);
        head.extend_from_slice(b"ANMF");
        head.extend_from_slice(&((picture.len() + 16) as u32).to_le_bytes());
        for value in [
            piece.rect.x / 2,
            piece.rect.y / 2,
            piece.rect.width - 1,
            piece.rect.height - 1,
            duration,
        ] {
            head.extend_from_slice(&value.to_le_bytes()[..3]);
        }
        let clears = piece.disposal == Disposal::Background;
        head.push((u8::from(!blends) << 1) | u8::from(clears));
        self.put(&head)?;
        self.put(&picture)
    }

    /// The piece as a `VP8L` chunk.
    fn lossless(&self, piece: &Piece<'_>, blends: bool) -> io::Result<Vec<u8>> {
        let mut file = Vec::new();
        let mut rows = WebpRows::new(&mut file).with_effort(self.effort);
        rows.start(piece.rect.width, piece.rect.height, ColorType::Rgba)?;
        let mut line = Vec::with_capacity(piece.rect.width as usize * 4);
        for (before, after) in piece.rows() {
            line.clear();
            for (old, new) in before.iter().zip(after) {
                let pixel = if blends && old == new { 0 } else { *new };
                line.extend_from_slice(&pixel.to_le_bytes());
            }
            rows.row(&line)?;
        }
        drop(rows);
        // Past the RIFF header, the file is the chunk.
        file.drain(..12.min(file.len()));
        Ok(file)
    }

    /// The piece as a `VP8 ` chunk, after an `ALPH` one when any of it is
    /// not opaque; the blocks `kept` names are left as they were.
    fn lossy(&self, piece: &Piece<'_>, kept: &[bool], quality: u8) -> io::Result<Vec<u8>> {
        let mut file = Vec::new();
        let mut rows = WebpRows::new(&mut file)
            .with_effort(self.effort)
            .with_quality(Some(quality));
        rows.start(piece.rect.width, piece.rect.height, ColorType::Rgba)?;
        let mut line = Vec::with_capacity(piece.rect.width as usize * 4);
        let wide = (piece.rect.width as usize).div_ceil(BLOCK);
        let kept_rows = kept.chunks(wide).flat_map(|row| [row; BLOCK]);
        let mut kept_rows = kept_rows.chain(std::iter::repeat(&[][..]));
        for (_, after) in piece.rows() {
            line.clear();
            for pixel in after {
                line.extend_from_slice(&pixel.to_le_bytes());
            }
            let kept = kept_rows.next().unwrap_or_default();
            for (cells, is_kept) in line.chunks_mut(BLOCK * 4).zip(kept) {
                if *is_kept {
                    cells.fill(0);
                }
            }
            rows.row(&line)?;
        }
        drop(rows);
        // Past the RIFF header, and the extended one that alpha brings, the
        // file is the chunks.
        let is_extended = file.get(12..16) == Some(b"VP8X");
        let head = if is_extended { 30 } else { 12 };
        file.drain(..head.min(file.len()));
        Ok(file)
    }

    /// The only frame, as a still image.
    fn still(&mut self, piece: &Piece<'_>) -> io::Result<()> {
        let mut rows = WebpRows::new(&mut self.sink)
            .with_effort(self.effort)
            .with_quality(self.quality);
        rows.start(piece.rect.width, piece.rect.height, ColorType::Rgba)?;
        let mut line = Vec::with_capacity(piece.rect.width as usize * 4);
        for (_, after) in piece.rows() {
            line.clear();
            for pixel in after {
                line.extend_from_slice(&pixel.to_le_bytes());
            }
            rows.row(&line)?;
        }
        Ok(())
    }
}

/// What a lossy frame keeps or changes whole: the format codes blocks of
/// 16x16 pixels, and one that is half kept would cost as much as another.
const BLOCK: usize = 16;

/// Which blocks of the piece, row by row, have nothing new in them.
fn kept_blocks(piece: &Piece<'_>) -> Vec<bool> {
    let wide = (piece.rect.width as usize).div_ceil(BLOCK);
    let high = (piece.rect.height as usize).div_ceil(BLOCK);
    let mut kept = vec![true; wide * high];
    for (y, (before, after)) in piece.rows().enumerate() {
        let row = &mut kept[y / BLOCK * wide..][..wide];
        let blocks = before.chunks(BLOCK).zip(after.chunks(BLOCK));
        for (is_kept, (old, new)) in row.iter_mut().zip(blocks) {
            *is_kept &= old == new;
        }
    }
    kept
}

/// Whether the piece has no more colors than a palette holds: drawn
/// pictures, which may well be smaller lossless.
fn has_few_colors(piece: &Piece<'_>) -> bool {
    let mut seen = HashSet::new();
    let mut last = None;
    for (_, after) in piece.rows() {
        for pixel in after {
            if last != Some(*pixel) {
                last = Some(*pixel);
                seen.insert(*pixel);
                if seen.len() > 256 {
                    return false;
                }
            }
        }
    }
    true
}

impl FrameSink for WebpAnimationWriter<'_> {
    fn frame(&mut self, frame: &Frame<'_>) -> io::Result<()> {
        let out = &mut self.out;
        self.planner.push(frame, &mut |piece| out.write(piece))
    }

    fn finish(&mut self) -> io::Result<Option<Patch>> {
        let out = &mut self.out;
        self.planner.finish(&mut |piece| {
            if piece.is_first {
                out.still(piece)
            } else {
                out.write(piece)
            }
        })?;
        out.sink.flush()?;
        if out.size == 0 {
            return Ok(None);
        }
        let Ok(size) = u32::try_from(out.size) else {
            return Err(invalid(
                "the animation is too large for a WebP, 4 GiB at most",
            ));
        };
        Ok(Some(Patch {
            offset: 4,
            bytes: size.to_le_bytes().to_vec(),
        }))
    }

    fn losses(&self) -> Vec<String> {
        let mut losses = Vec::new();
        if let Some(quality) = self.out.quality {
            losses.push(format!(
                "the frames are coded lossy at quality {quality}, their colour at half the resolution"
            ));
        }
        if self.out.clock.is_rounded {
            losses.push("frame delays rounded to thousandths of a second".to_string());
        }
        if self.out.plays > MOST_PLAYS {
            losses.push(format!("the animation plays {MOST_PLAYS} times at most"));
        }
        losses
    }
}
