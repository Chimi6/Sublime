//! Animated WebP: an extended file (`VP8X`) whose `ANIM` chunk says how
//! often it plays and whose `ANMF` chunks are its frames, each a picture of
//! its own (`VP8 ` with or without `ALPH`, or `VP8L`) with where it goes,
//! how long it is shown, and whether it is blended and cleared. Written
//! frames are lossless.

use std::io::{self, Write};
use std::ops::Range;

use super::reader::{
    body, chunks, decode, decode_lossless, decode_lossy, picture_size, whole_chunks,
};
use super::writer::{Effort, WebpRows};
use super::{WebpError, to_rows};
use crate::image::ColorType;
use crate::image::animation::{
    AnimationNotes, Canvas, Clock, Delay, Disposal, Frame, FrameSink, FrameSource, Info, Patch,
    Piece, Planner, Rect, Rules, TOO_LARGE, invalid,
};
use crate::io::png::animation::draw_row;
use crate::io::png::{Collect, RowSink, RowsError};

fn fail<T>(message: &str) -> Result<T, RowsError> {
    Err(to_rows(WebpError(message.to_string())))
}

fn three(data: &[u8], at: usize) -> u32 {
    match data.get(at..at + 3) {
        Some(&[low, middle, high]) => u32::from_le_bytes([low, middle, high, 0]),
        _ => 0,
    }
}

/// Whether a WebP file has frames.
pub fn is_animated(bytes: &[u8]) -> bool {
    bytes.get(12..16) == Some(b"VP8X") && bytes.get(20).is_some_and(|flags| flags & 2 != 0)
}

/// A WebP, animated or not, read a frame at a time. The file is held (its
/// frames' bitstreams are not read in pieces), its pixels are not.
pub struct WebpReader<'a> {
    bytes: Box<dyn AsRef<[u8]> + 'a>,
    info: Info,
    canvas: Canvas,
    /// Where each `ANMF` chunk's data is; none for a still image.
    frames: Vec<Range<usize>>,
    /// The file ends before it says it does, after those.
    is_cut: bool,
    next: usize,
    notes: AnimationNotes,
}

impl<'a> WebpReader<'a> {
    pub fn new(file: impl AsRef<[u8]> + 'a) -> Result<WebpReader<'a>, RowsError> {
        WebpReader::open(Box::new(file), crate::limits::CANVAS)
    }

    /// As `new`, refused when the canvas has more than `most` pixels, before
    /// room is made for any.
    pub fn with_limit(file: impl AsRef<[u8]> + 'a, most: u64) -> Result<WebpReader<'a>, RowsError> {
        WebpReader::open(Box::new(file), most)
    }

    fn open(file: Box<dyn AsRef<[u8]> + 'a>, most: u64) -> Result<WebpReader<'a>, RowsError> {
        let bytes = file.as_ref().as_ref();
        let mut notes = AnimationNotes::default();
        let (mut width, mut height, mut plays) = (0, 0, 1);
        let mut frames = Vec::new();
        let held = body(bytes).map_err(to_rows)?;
        let (list, is_whole) = whole_chunks(&bytes[held.clone()]);
        let declared = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let is_cut = !is_whole || u64::from(declared) + 8 > bytes.len() as u64;
        for (at, chunk) in list.iter().enumerate() {
            match &chunk.kind {
                b"VP8X" if at == 0 => {
                    width = three(chunk.data, 4) + 1;
                    height = three(chunk.data, 7) + 1;
                }
                b"VP8 " | b"VP8L" if at == 0 => {
                    (width, height) = picture_size(chunk).unwrap_or((0, 0));
                }
                b"ANIM" => {
                    if let Some(&[low, high]) = chunk.data.get(4..6) {
                        plays = u32::from(u16::from_le_bytes([low, high]));
                    }
                }
                b"ANMF" => {
                    let start = held.start + chunk.at;
                    frames.push(start..start + chunk.data.len());
                }
                b"ICCP" => notes.drop_named("ICC profile"),
                b"EXIF" => notes.drop_named("Exif"),
                b"XMP " => notes.drop_named("XMP"),
                _ => {}
            }
        }
        if frames.is_empty() && is_cut {
            return fail("the WebP is cut short");
        }
        if width == 0 || height == 0 {
            return fail("no image in the WebP");
        }
        let Ok(canvas) = Canvas::new(width, height, most) else {
            return fail(TOO_LARGE);
        };
        let info = Info {
            width,
            height,
            plays: if frames.is_empty() { 1 } else { plays },
            frames: Some(frames.len().max(1) as u32),
        };
        Ok(WebpReader {
            bytes: file,
            info,
            canvas,
            frames,
            is_cut,
            next: 0,
            notes,
        })
    }

    /// Draws a still image: the whole file.
    fn draw_still(&mut self) -> Result<(), RowsError> {
        let mut picture = Collect::default();
        decode(self.bytes.as_ref().as_ref(), &mut picture)?;
        let picture = picture.image;
        if (picture.width, picture.height) != (self.info.width, self.info.height) {
            return fail("the WebP's picture is not the size its header says");
        }
        for y in 0..picture.height {
            let span = self.canvas.span(0, y, picture.width);
            draw_row(span, picture.row(y), picture.color, None);
        }
        Ok(())
    }

    /// What follows the last whole frame: nothing, or that the file was cut.
    fn end<T>(&self) -> Result<Option<T>, RowsError> {
        if self.is_cut {
            return fail("the WebP is cut short");
        }
        Ok(None)
    }

    pub fn is_animated(&self) -> bool {
        !self.frames.is_empty()
    }

    /// Draws the frame in `data`, an `ANMF` chunk's; returns how long it is
    /// shown and what changed.
    fn draw(&mut self, data: Range<usize>) -> Result<(Delay, Rect), RowsError> {
        let bytes_read = data.end as u64;
        let file = self.bytes.as_ref().as_ref();
        let data = file.get(data).unwrap_or_default();
        let Some(flags) = data.get(15) else {
            return fail("animation frame cut short");
        };
        let rect = Rect {
            x: three(data, 0) * 2,
            y: three(data, 3) * 2,
            width: three(data, 6) + 1,
            height: three(data, 9) + 1,
        };
        if !rect.fits(self.info.width, self.info.height) {
            return fail("an animation frame lies outside its canvas");
        }
        let disposal = if flags & 1 != 0 {
            Disposal::Background
        } else {
            Disposal::Keep
        };
        let blends = flags & 2 == 0;
        let mut alpha = None;
        let mut picture = Collect::default();
        for chunk in &chunks(data.get(16..).unwrap_or_default()).map_err(to_rows)? {
            match &chunk.kind {
                b"ALPH" => alpha = Some(chunk.data),
                b"VP8L" => {
                    decode_lossless(chunk.data, &mut picture)?;
                    break;
                }
                b"VP8 " => {
                    decode_lossy(chunk.data, alpha, &mut picture)?;
                    break;
                }
                _ => {}
            }
        }
        let picture = picture.image;
        if (picture.width, picture.height) != (rect.width, rect.height) {
            return fail("an animation frame's picture is not the size of the frame");
        }
        let changed = self
            .canvas
            .begin(rect, disposal, bytes_read)
            .map_err(io::Error::from)?;
        for y in 0..rect.height {
            let span = self.canvas.span(rect.x, rect.y + y, rect.width);
            draw_row(span, picture.row(y), picture.color, blends.then_some(over));
        }
        Ok((Delay::from_milliseconds(three(data, 12)), changed))
    }
}

/// `source` over `under` with libwebp's integers, so that a frame composes
/// to the very values its decoder gives.
fn over(source: [u8; 4], under: [u8; 4]) -> [u8; 4] {
    let share = u32::from(source[3]);
    if share == 0 {
        return under;
    }
    if share == 255 || under[3] == 0 {
        return source;
    }
    let under_share = (u32::from(under[3]) * (256 - share)) >> 8;
    let total = share + under_share;
    let scale = (1u32 << 24) / total;
    let mix = |above: u8, below: u8| {
        let sum = u32::from(above) * share + u32::from(below) * under_share;
        (sum.wrapping_mul(scale) >> 24) as u8
    };
    [
        mix(source[0], under[0]),
        mix(source[1], under[1]),
        mix(source[2], under[2]),
        total as u8,
    ]
}

impl FrameSource for WebpReader<'_> {
    fn info(&self) -> Info {
        self.info
    }

    fn next_frame(&mut self) -> Result<Option<Frame<'_>>, RowsError> {
        let index = self.next;
        let (delay, changed) = if self.frames.is_empty() && index == 0 {
            self.draw_still()?;
            (Delay::ZERO, Rect::whole(self.info.width, self.info.height))
        } else {
            let Some(data) = self.frames.get(index).cloned() else {
                return self.end();
            };
            self.draw(data)?
        };
        self.next += 1;
        Ok(Some(Frame {
            pixels: self.canvas.pixels(),
            delay,
            changed,
        }))
    }

    fn skip_frame(&mut self) -> Result<Option<Delay>, RowsError> {
        let index = self.next;
        if self.frames.is_empty() && index == 0 {
            self.next += 1;
            return Ok(Some(Delay::ZERO));
        }
        let Some(data) = self.frames.get(index).cloned() else {
            return self.end();
        };
        self.next += 1;
        let file = self.bytes.as_ref().as_ref();
        let data = file.get(data).unwrap_or_default();
        Ok(Some(Delay::from_milliseconds(three(data, 12))))
    }

    fn notes(&self) -> &AnimationNotes {
        &self.notes
    }
}

/// How an animated WebP is written.
#[derive(Debug, Clone, Copy, Default)]
pub struct WebpOptions {
    /// How many times it plays; 0 is without end.
    pub plays: u32,
    pub effort: Effort,
    /// Leaves out a frame the same as the one before it, which is then shown
    /// for the time of both.
    pub merges: bool,
}

/// An animated WebP written a frame at a time, lossless; one frame is
/// written as a still image. The file's size stands at its start and is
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
        Ok(WebpAnimationWriter {
            planner,
            out: Out {
                sink: Box::new(sink),
                width,
                height,
                plays: options.plays,
                effort: options.effort,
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
        let mut picture = if blends {
            self.picture(piece, true)?
        } else {
            self.picture(piece, false)?
        };
        // Which is smaller is told by trying: by itself a frame that mostly
        // changed is smaller as it is.
        let tries = self.effort == Effort::Max || left < piece.rect.area() / 2;
        if blends && tries && self.effort != Effort::Fast {
            let plain = self.picture(piece, false)?;
            if plain.len() <= picture.len() {
                picture = plain;
                blends = false;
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
    fn picture(&self, piece: &Piece<'_>, blends: bool) -> io::Result<Vec<u8>> {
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

    /// The only frame, as a still image.
    fn still(&mut self, piece: &Piece<'_>) -> io::Result<()> {
        let chunk = self.picture(piece, false)?;
        self.sink.write_all(b"RIFF")?;
        self.sink
            .write_all(&(chunk.len() as u32 + 4).to_le_bytes())?;
        self.sink.write_all(b"WEBP")?;
        self.sink.write_all(&chunk)
    }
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
        if self.out.clock.is_rounded {
            losses.push("frame delays rounded to thousandths of a second".to_string());
        }
        if self.out.plays > MOST_PLAYS {
            losses.push(format!("the animation plays {MOST_PLAYS} times at most"));
        }
        losses
    }
}
