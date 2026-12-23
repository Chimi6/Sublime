//! Animated PNG: `acTL` says how many frames there are and how often they
//! play, an `fcTL` before each frame where it goes, how long it is shown,
//! how it is blended and what becomes of it, and the frames' image data is
//! in `IDAT` (the first, unless the still image is no part of the
//! animation) and numbered `fdAT` chunks. A PNG without `acTL` reads as an
//! animation of one frame, and one frame is written as a plain PNG.

use std::io::{self, Read, Write};

use super::reader::{Decoder, Header, MAX_WHOLE_CHUNK, SIGNATURE, Source, parse_header};
use super::writer::{FilteredZlib, write_chunk};
use super::{PngError, RowSink, RowsError};
use crate::format::Effort;
use crate::image::animation::{
    AnimationNotes, Canvas, ColorSet, Delay, Disposal, Frame, FrameSink, FrameSource, Info, Patch,
    Piece, Planner, Rect, Rules, TOO_LARGE, invalid, over,
};
use crate::image::{ColorType, Image};
use crate::io::orient::Oriented;
use crate::io::zip::crc32::crc32_update;

fn fail<T>(message: &str) -> Result<T, RowsError> {
    Err(PngError(message.to_string()).into())
}

fn word(data: &[u8], at: usize) -> u32 {
    match data.get(at..at + 4) {
        Some(&[a, b, c, d]) => u32::from_be_bytes([a, b, c, d]),
        _ => 0,
    }
}

/// An `fcTL` chunk.
#[derive(Clone, Copy)]
struct Control {
    rect: Rect,
    delay: Delay,
    disposal: Disposal,
    /// Whether it is blended over the canvas or takes its place.
    blends: bool,
}

/// A chunk whose header was read and whose data is next.
#[derive(Clone, Copy)]
struct Chunk {
    kind: [u8; 4],
    length: usize,
}

/// A PNG, animated or not, read a frame at a time.
pub struct ApngReader<'a> {
    source: Source<'a>,
    header: Header,
    palette: Vec<[u8; 3]>,
    transparency: Vec<u8>,
    info: Info,
    is_animated: bool,
    canvas: Canvas,
    /// The image data that comes next.
    next: Option<Chunk>,
    control: Option<Control>,
    /// The number the next `fcTL` or `fdAT` has.
    sequence: u32,
    /// How the canvas is turned to be shown, and the canvas so turned.
    orientation: u16,
    upright: Image,
    notes: AnimationNotes,
    /// What went wrong after the last frame, whose data was whole: given
    /// when the next is asked for.
    failure: Option<RowsError>,
}

impl<'a> ApngReader<'a> {
    /// Reads up to the first image data.
    pub fn new(reader: impl Read + 'a) -> Result<ApngReader<'a>, RowsError> {
        ApngReader::open(Box::new(reader), crate::limits::CANVAS)
    }

    /// As `new`, refused when the canvas has more than `most` pixels, before
    /// room is made for any.
    pub fn with_limit(reader: impl Read + 'a, most: u64) -> Result<ApngReader<'a>, RowsError> {
        ApngReader::open(Box::new(reader), most)
    }

    fn open(reader: Box<dyn Read + 'a>, most: u64) -> Result<ApngReader<'a>, RowsError> {
        let mut source = Source::new(reader);
        if source.exact(SIGNATURE.len())? != SIGNATURE {
            return fail("not a PNG: bad signature");
        }
        let head = source.exact(8)?;
        let length = word(head, 0) as usize;
        if &head[4..8] != b"IHDR" {
            return fail("a PNG that does not start with IHDR");
        }
        let data = source.whole_chunk(length, b"IHDR")?;
        let crc = crc32_update(crc32_update(0, b"IHDR"), data);
        let header = parse_header(data)?;
        source.check_crc(crc, b"IHDR")?;
        let Ok(canvas) = Canvas::new(header.width, header.height, most) else {
            return fail(TOO_LARGE);
        };
        let info = Info {
            width: header.width,
            height: header.height,
            plays: 1,
            frames: Some(1),
        };
        let notes = AnimationNotes {
            sixteen_bit: header.depth == 16,
            ..AnimationNotes::default()
        };
        let mut png = ApngReader {
            source,
            header,
            palette: Vec::new(),
            transparency: Vec::new(),
            info,
            is_animated: false,
            canvas,
            next: None,
            control: None,
            sequence: 0,
            orientation: 1,
            upright: Image::default(),
            notes,
            failure: None,
        };
        png.advance(true)?;
        if png.is_animated && png.control.is_none() {
            // The image in IDAT is for viewers that do not animate.
            while png.next.is_some_and(|chunk| &chunk.kind == b"IDAT") {
                png.pass_data()?;
                png.advance(false)?;
            }
        }
        if png.next.is_none() {
            return fail("no image data in the PNG");
        }
        if png.orientation >= 5 {
            png.info.width = png.header.height;
            png.info.height = png.header.width;
        }
        Ok(png)
    }

    /// Whether the file has an `acTL` chunk.
    pub fn is_animated(&self) -> bool {
        self.is_animated
    }

    /// Reads chunks up to the next one of image data (its header), or the
    /// file's end.
    fn advance(&mut self, before_data: bool) -> Result<(), RowsError> {
        self.next = None;
        loop {
            let head = self.source.exact(8)?;
            let chunk = Chunk {
                length: word(head, 0) as usize,
                kind: [head[4], head[5], head[6], head[7]],
            };
            if !chunk.kind.iter().all(u8::is_ascii_alphabetic) {
                return fail("bad chunk type");
            }
            let is_held = matches!(
                &chunk.kind,
                b"IHDR" | b"PLTE" | b"tRNS" | b"acTL" | b"fcTL" | b"IEND"
            ) || (&chunk.kind == b"eXIf" && chunk.length <= MAX_WHOLE_CHUNK);
            if matches!(&chunk.kind, b"IDAT" | b"fdAT") {
                if &chunk.kind == b"fdAT" && !self.is_animated {
                    self.pass_data_of(chunk)?;
                    continue;
                }
                self.next = Some(chunk);
                return Ok(());
            }
            if !is_held {
                if chunk.kind[0].is_ascii_uppercase() {
                    let name = String::from_utf8_lossy(&chunk.kind).to_string();
                    return fail(&format!("unknown critical chunk {name}"));
                }
                self.notes
                    .drop_named(&format!("{} chunk", String::from_utf8_lossy(&chunk.kind)));
                self.pass_data_of(chunk)?;
                continue;
            }
            let data = self.source.whole_chunk(chunk.length, &chunk.kind)?;
            let crc = crc32_update(crc32_update(0, &chunk.kind), data);
            let mut control = None;
            match &chunk.kind {
                b"IHDR" => return fail("two IHDR chunks"),
                b"PLTE" => {
                    if data.len() % 3 != 0 || data.is_empty() || data.len() > 768 {
                        return fail("bad palette length");
                    }
                    self.palette = data
                        .chunks_exact(3)
                        .map(|rgb| [rgb[0], rgb[1], rgb[2]])
                        .collect();
                }
                b"tRNS" => self.transparency = data.to_vec(),
                b"acTL" if before_data => {
                    if data.len() != 8 || word(data, 0) == 0 {
                        return fail("bad acTL chunk");
                    }
                    self.is_animated = true;
                    self.info.frames = Some(word(data, 0));
                    self.info.plays = word(data, 4);
                }
                b"eXIf" if before_data && self.orientation == 1 => {
                    self.orientation = crate::io::orient::exif_chunk_orientation(data)
                        .filter(|orientation| (1..=8).contains(orientation))
                        .unwrap_or(1);
                    self.notes.drop_named("eXIf chunk");
                }
                b"fcTL" if self.is_animated => control = Some(self::control(data)?),
                b"IEND" => {
                    self.source.check_crc(crc, &chunk.kind)?;
                    return Ok(());
                }
                _ => {}
            }
            self.source.check_crc(crc, &chunk.kind)?;
            if let Some((sequence, control)) = control {
                self.in_order(sequence)?;
                if !control.rect.fits(self.header.width, self.header.height)
                    || control.rect.is_empty()
                {
                    return fail("an animation frame lies outside its canvas");
                }
                let whole = Rect::whole(self.header.width, self.header.height);
                if before_data && control.rect != whole {
                    return fail("the animation's first frame is not the size of the image");
                }
                self.control = Some(control);
            }
        }
    }

    /// Checks a chunk's sequence number.
    fn in_order(&mut self, sequence: u32) -> Result<(), RowsError> {
        if sequence != self.sequence {
            return fail("the animation's chunks are out of order");
        }
        self.sequence += 1;
        Ok(())
    }

    /// Passes over the data and checksum of `chunk`.
    fn pass_data_of(&mut self, chunk: Chunk) -> Result<(), RowsError> {
        let mut crc = crc32_update(0, &chunk.kind);
        let mut left = chunk.length;
        while left > 0 {
            let piece = self.source.take(left)?;
            if piece.is_empty() {
                return fail("chunk cut short");
            }
            crc = crc32_update(crc, piece);
            left -= piece.len();
        }
        self.source.check_crc(crc, &chunk.kind)?;
        Ok(())
    }

    /// Passes over the image data that is next, counting its number.
    fn pass_data(&mut self) -> Result<(), RowsError> {
        let Some(chunk) = self.next.take() else {
            return Ok(());
        };
        if &chunk.kind == b"fdAT" {
            self.sequence += 1;
        }
        self.pass_data_of(chunk)
    }

    /// Hands the data of the chunk that is next to `decoder`.
    fn feed(
        &mut self,
        decoder: &mut Decoder,
        mut draw: Option<Draw>,
    ) -> Result<Option<Draw>, RowsError> {
        let Some(chunk) = self.next.take() else {
            return Ok(draw);
        };
        let mut crc = crc32_update(0, &chunk.kind);
        let mut left = chunk.length;
        if &chunk.kind == b"fdAT" {
            if left < 4 {
                return fail("bad fdAT chunk");
            }
            let number = self.source.exact(4)?;
            crc = crc32_update(crc, number);
            let sequence = word(number, 0);
            self.in_order(sequence)?;
            left -= 4;
        }
        while left > 0 {
            let piece = self.source.take(left)?;
            if piece.is_empty() {
                return fail("chunk cut short");
            }
            crc = crc32_update(crc, piece);
            left -= piece.len();
            match draw.take() {
                Some(state) => {
                    let mut sink = Drawing {
                        canvas: &mut self.canvas,
                        draw: state,
                    };
                    decoder.feed(piece, Some(&mut sink))?;
                    draw = Some(sink.draw);
                }
                None => decoder.feed(piece, None)?,
            }
        }
        self.source.check_crc(crc, &chunk.kind)?;
        Ok(draw)
    }

    /// Decodes the frame whose data is next onto the canvas.
    fn draw(&mut self, control: &Control) -> Result<Rect, RowsError> {
        if self.header.color == 3 && self.palette.is_empty() {
            return fail("a palette image without a PLTE chunk");
        }
        let changed = self
            .canvas
            .begin(control.rect, control.disposal, self.source.read)
            .map_err(io::Error::from)?;
        let header = Header {
            width: control.rect.width,
            height: control.rect.height,
            ..self.header.clone()
        };
        let color = super::reader::output_color(&header, &self.transparency);
        // An interlaced frame's rows come out of order: it is held whole.
        let streams = !header.interlaced;
        let mut draw = streams.then_some(Draw {
            rect: control.rect,
            row: 0,
            color,
            blends: control.blends,
        });
        let mut decoder = Decoder::new(&header, &self.palette, &self.transparency, streams, false);
        let kind = self.next.map(|chunk| chunk.kind);
        while self.next.is_some() && self.next.map(|chunk| chunk.kind) == kind {
            draw = self.feed(&mut decoder, draw)?;
            // The next frame's control, if one follows, is read with it and
            // kept for that frame.
            if let Err(failure) = self.advance(false) {
                self.failure = Some(failure);
                break;
            }
            if self.control.is_some() {
                break;
            }
        }
        match draw {
            Some(state) => {
                let mut sink = Drawing {
                    canvas: &mut self.canvas,
                    draw: state,
                };
                decoder.settle(Some(&mut sink))?;
                decoder.finish()?;
            }
            None => {
                decoder.settle(None)?;
                let image = decoder.finish()?;
                let mut sink = Drawing {
                    canvas: &mut self.canvas,
                    draw: Draw {
                        rect: control.rect,
                        row: 0,
                        color,
                        blends: control.blends,
                    },
                };
                for y in 0..image.height {
                    sink.row(image.row(y))?;
                }
            }
        }
        Ok(changed)
    }

    /// The control of the frame whose data is next; `None` when there is no
    /// more. A still image is one frame shown for no stated time.
    fn take_control(&mut self) -> Result<Option<Control>, RowsError> {
        if let Some(failure) = self.failure.take() {
            return Err(failure);
        }
        if self.next.is_none() {
            return Ok(None);
        }
        match self.control.take() {
            Some(control) => Ok(Some(control)),
            None if !self.is_animated => Ok(Some(Control {
                rect: Rect::whole(self.header.width, self.header.height),
                delay: Delay::ZERO,
                disposal: Disposal::Keep,
                blends: false,
            })),
            None => fail("an animation frame without its fcTL chunk"),
        }
    }
}

/// Reads an `fcTL` chunk: its sequence number and what it says.
fn control(data: &[u8]) -> Result<(u32, Control), RowsError> {
    if data.len() != 26 {
        return fail("bad fcTL chunk");
    }
    let half = |at: usize| u32::from(u16::from_be_bytes([data[at], data[at + 1]]));
    let disposal = match data[24] {
        0 => Disposal::Keep,
        1 => Disposal::Background,
        2 => Disposal::Previous,
        _ => return fail("bad fcTL chunk"),
    };
    if data[25] > 1 {
        return fail("bad fcTL chunk");
    }
    let control = Control {
        rect: Rect {
            x: word(data, 12),
            y: word(data, 16),
            width: word(data, 4),
            height: word(data, 8),
        },
        delay: Delay::new(half(20), half(22)),
        disposal,
        blends: data[25] == 1,
    };
    Ok((word(data, 0), control))
}

/// Where a frame's rows go on the canvas.
struct Draw {
    rect: Rect,
    row: u32,
    color: ColorType,
    blends: bool,
}

/// A frame's rows on their way onto the canvas.
struct Drawing<'c> {
    canvas: &'c mut Canvas,
    draw: Draw,
}

impl RowSink for Drawing<'_> {
    fn start(&mut self, _width: u32, _height: u32, _color: ColorType) -> io::Result<()> {
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> io::Result<()> {
        let Draw {
            rect,
            row,
            color,
            blends,
        } = self.draw;
        self.draw.row += 1;
        if row < rect.height {
            let span = self.canvas.span(rect.x, rect.y + row, rect.width);
            draw_row(span, pixels, color, blends.then_some(over));
        }
        Ok(())
    }
}

/// How a pixel goes over another.
pub(crate) type Over = fn([u8; 4], [u8; 4]) -> [u8; 4];

/// Puts a row of `color` pixels on a span of an RGBA canvas, over what is
/// there or in its place.
pub(crate) fn draw_row(span: &mut [u8], pixels: &[u8], color: ColorType, over: Option<Over>) {
    let targets = span.chunks_exact_mut(4);
    match color {
        ColorType::Gray => {
            for (target, gray) in targets.zip(pixels) {
                target.copy_from_slice(&[*gray, *gray, *gray, 255]);
            }
        }
        ColorType::Rgb => {
            for (target, rgb) in targets.zip(pixels.chunks_exact(3)) {
                target.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        ColorType::GrayAlpha | ColorType::Rgba => {
            let sources = pixels.chunks_exact(color.channels());
            for (target, source) in targets.zip(sources) {
                let source = match *source {
                    [gray, alpha] => [gray, gray, gray, alpha],
                    [red, green, blue, alpha] => [red, green, blue, alpha],
                    _ => [0; 4],
                };
                let pixel = match over {
                    None => source,
                    Some(over) => over(source, [target[0], target[1], target[2], target[3]]),
                };
                target.copy_from_slice(&pixel);
            }
        }
    }
}

impl FrameSource for ApngReader<'_> {
    fn info(&self) -> Info {
        self.info
    }

    fn next_frame(&mut self) -> Result<Option<Frame<'_>>, RowsError> {
        let Some(control) = self.take_control()? else {
            return Ok(None);
        };
        let mut changed = self.draw(&control)?;
        let mut pixels = self.canvas.pixels();
        if self.orientation != 1 {
            let mut turned = super::Collect::default();
            let mut oriented = Oriented::new(&mut turned, Some(self.orientation));
            oriented.start(self.header.width, self.header.height, ColorType::Rgba)?;
            for row in pixels.chunks_exact(self.header.width as usize * 4) {
                oriented.row(row)?;
            }
            self.upright = turned.image;
            pixels = &self.upright.pixels;
            changed = Rect::whole(self.info.width, self.info.height);
        }
        Ok(Some(Frame {
            pixels,
            delay: control.delay,
            changed,
        }))
    }

    fn skip_frame(&mut self) -> Result<Option<Delay>, RowsError> {
        let Some(control) = self.take_control()? else {
            return Ok(None);
        };
        while self.next.is_some() && self.control.is_none() {
            self.pass_data()?;
            self.advance(false)?;
        }
        Ok(Some(control.delay))
    }

    fn notes(&self) -> &AnimationNotes {
        &self.notes
    }
}

/// The most of a file `peek_animation` looks at.
const PEEK: usize = 4 << 20;

/// Whether a PNG is animated: reads up to its first image data and gives
/// back what it read, to be read again ahead of the rest.
pub fn peek_animation(reader: &mut dyn Read) -> io::Result<(bool, Vec<u8>)> {
    let mut head = Vec::new();
    let mut at = SIGNATURE.len();
    loop {
        let wanted = at + 8;
        if wanted > PEEK {
            return Ok((false, head));
        }
        let missing = wanted.saturating_sub(head.len()) as u64;
        (&mut *reader).take(missing).read_to_end(&mut head)?;
        let Some(chunk) = head.get(at..wanted) else {
            return Ok((false, head));
        };
        match &chunk[4..] {
            b"acTL" => return Ok((true, head)),
            b"IDAT" | b"IEND" => return Ok((false, head)),
            _ => {
                at = wanted
                    .saturating_add(word(chunk, 0) as usize)
                    .saturating_add(4)
            }
        }
    }
}

/// How an animated PNG is written.
#[derive(Debug, Clone, Default)]
pub struct ApngOptions {
    /// How many times it plays; 0 is without end.
    pub plays: u32,
    /// How many frames there will be, when that is known; the count is
    /// written over the file's start at the end when it is not (`Patch`).
    pub frames: Option<u32>,
    /// Every pixel of every frame is opaque: no alpha channel is written.
    pub opaque: bool,
    /// The colours of every frame, transparency among them, when they are
    /// known beforehand to be 256 or fewer: frames are then written as
    /// indexes into this palette, which is kept in its order, and one with
    /// another colour is refused. With a fully transparent colour in it,
    /// frames can leave out what did not change.
    pub palette: Vec<[u8; 4]>,
    pub effort: Effort,
    /// Leaves out a frame the same as the one before it, which is then shown
    /// for the time of both.
    pub merges: bool,
}

/// An animated PNG written a frame at a time.
pub struct ApngWriter<'a> {
    planner: Planner,
    out: Out<'a>,
}

struct Out<'a> {
    sink: Counted<'a>,
    width: u32,
    height: u32,
    options: ApngOptions,
    /// The palette by colour, the index of its transparent one, and the bits
    /// an index takes.
    colors: ColorSet,
    transparent: Option<u8>,
    depth: u32,
    frames: u32,
    sequence: u32,
    /// Where the `acTL` chunk is.
    control_at: u64,
    has_long_delay: bool,
}

/// The output, and how much was written to it.
struct Counted<'a> {
    sink: Box<dyn Write + 'a>,
    written: u64,
}

impl Write for Counted<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = self.sink.write(bytes)?;
        self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()
    }
}

/// The `acTL` chunk's data.
fn animation_control(frames: u32, plays: u32) -> [u8; 8] {
    let mut data = [0; 8];
    data[..4].copy_from_slice(&frames.to_be_bytes());
    data[4..].copy_from_slice(&plays.to_be_bytes());
    data
}

impl<'a> ApngWriter<'a> {
    pub fn new(
        sink: impl Write + 'a,
        width: u32,
        height: u32,
        options: ApngOptions,
    ) -> io::Result<ApngWriter<'a>> {
        ApngWriter::open(Box::new(sink), width, height, options)
    }

    fn open(
        sink: Box<dyn Write + 'a>,
        width: u32,
        height: u32,
        options: ApngOptions,
    ) -> io::Result<ApngWriter<'a>> {
        let rules = Rules {
            draws_transparent: true,
            restores: true,
            step: 1,
            binary_alpha: false,
        };
        if options.palette.len() > 256 {
            return Err(invalid("a PNG palette holds 256 colours at most"));
        }
        // The palette is written as it is given: which index is which colour
        // may mean something to whoever reads it.
        let transparent = options.palette.iter().position(|color| color[3] == 0);
        let transparent = transparent.and_then(|index| u8::try_from(index).ok());
        let mut colors = ColorSet::new();
        for (index, color) in (0u8..=255).zip(&options.palette) {
            if color[3] != 0 {
                colors.place(u32::from_le_bytes(*color), index);
            }
        }
        // Indexes are packed in a still image only: ffmpeg composes the
        // frames of a packed animation wrongly.
        let depth = match options.palette.len() {
            _ if options.frames != Some(1) => 8,
            0..=2 => 1,
            3..=4 => 2,
            5..=16 => 4,
            _ => 8,
        };
        let mut planner = Planner::new(width, height, rules)?;
        planner.merges = options.merges;
        Ok(ApngWriter {
            planner,
            out: Out {
                sink: Counted { sink, written: 0 },
                width,
                height,
                options,
                colors,
                transparent,
                depth,
                frames: 0,
                sequence: 0,
                control_at: 0,
                has_long_delay: false,
            },
        })
    }
}

impl Out<'_> {
    fn header(&mut self, is_still: bool) -> io::Result<()> {
        self.sink.write_all(&SIGNATURE)?;
        let is_indexed = !self.options.palette.is_empty();
        let (depth, color) = match (is_indexed, self.options.opaque) {
            (true, _) => (self.depth as u8, 3),
            (false, true) => (8, 2),
            (false, false) => (8, 6),
        };
        let mut header = Vec::with_capacity(13);
        header.extend_from_slice(&self.width.to_be_bytes());
        header.extend_from_slice(&self.height.to_be_bytes());
        header.extend_from_slice(&[depth, color, 0, 0, 0]);
        write_chunk(&mut self.sink, b"IHDR", &header)?;
        if !is_still {
            self.control_at = self.sink.written;
            // Until the count is known, one that no decoder refuses.
            let frames = self.options.frames.unwrap_or(1).max(1);
            let data = animation_control(frames, self.options.plays);
            write_chunk(&mut self.sink, b"acTL", &data)?;
        }
        if is_indexed {
            let palette = &self.options.palette;
            let colors: Vec<u8> = palette
                .iter()
                .flat_map(|color| color[..3].to_vec())
                .collect();
            write_chunk(&mut self.sink, b"PLTE", &colors)?;
            // Up to the last that is not opaque: the rest are.
            let last = palette.iter().rposition(|color| color[3] != 255);
            let count = last.map_or(0, |last| last + 1);
            let alphas: Vec<u8> = palette[..count].iter().map(|color| color[3]).collect();
            if !alphas.is_empty() {
                write_chunk(&mut self.sink, b"tRNS", &alphas)?;
            }
        }
        Ok(())
    }

    fn write(&mut self, piece: &Piece<'_>, is_still: bool) -> io::Result<()> {
        if piece.is_first {
            self.header(is_still)?;
        }
        let (parts, blends) = self.compress(piece)?;
        if !is_still {
            let (numerator, denominator) = self.delay(piece.delay);
            let mut control = Vec::with_capacity(26);
            for value in [
                self.sequence,
                piece.rect.width,
                piece.rect.height,
                piece.rect.x,
                piece.rect.y,
            ] {
                control.extend_from_slice(&value.to_be_bytes());
            }
            control.extend_from_slice(&numerator.to_be_bytes());
            control.extend_from_slice(&denominator.to_be_bytes());
            control.push(match piece.disposal {
                Disposal::Keep => 0,
                Disposal::Background => 1,
                Disposal::Previous => 2,
            });
            control.push(u8::from(blends));
            write_chunk(&mut self.sink, b"fcTL", &control)?;
            self.sequence += 1;
        }
        for part in parts {
            if piece.is_first {
                write_chunk(&mut self.sink, b"IDAT", &part)?;
                continue;
            }
            let mut data = Vec::with_capacity(part.len() + 4);
            data.extend_from_slice(&self.sequence.to_be_bytes());
            data.extend_from_slice(&part);
            write_chunk(&mut self.sink, b"fdAT", &data)?;
            self.sequence += 1;
        }
        self.frames += 1;
        Ok(())
    }

    /// A delay as two halves of 32 bits: as it is where it fits, and else the
    /// nearest fraction that does (33,333 millionths are a 30th).
    fn delay(&mut self, delay: Delay) -> (u16, u16) {
        if let (Ok(numerator), Ok(denominator)) = (
            u16::try_from(delay.numerator),
            u16::try_from(delay.denominator),
        ) {
            return (numerator, denominator);
        }
        // The continued fraction's convergents, as far as they fit.
        let (mut above, mut below) = (u64::from(delay.numerator), u64::from(delay.denominator));
        let (mut last, mut best) = ((0u64, 1u64), (1u64, 0u64));
        while below != 0 {
            let whole = above / below;
            let next = (whole * best.0 + last.0, whole * best.1 + last.1);
            if next.0 > 65_535 || next.1 > 65_535 {
                break;
            }
            (last, best) = (best, next);
            (above, below) = (below, above % below);
        }
        if best.1 == 0 {
            // Eighteen hours and more.
            best = (65_535, 1);
        }
        let shown = best.0 as f64 * 1000.0 / best.1 as f64;
        self.has_long_delay |= (shown - delay.milliseconds()).abs() > 0.001;
        (best.0 as u16, best.1 as u16)
    }

    /// The piece's image data, a zlib stream in parts, and whether it is
    /// blended over the canvas: with what did not change left transparent,
    /// when only opaque pixels are drawn, or all of it as it is, whichever
    /// is smaller.
    fn compress(&mut self, piece: &Piece<'_>) -> io::Result<(Vec<Vec<u8>>, bool)> {
        let mut left = 0u64;
        let mut can_blend = !piece.is_first
            && if self.options.palette.is_empty() {
                !self.options.opaque
            } else {
                self.index(0).is_some()
            };
        for (before, after) in piece.rows() {
            for (old, new) in before.iter().zip(after) {
                if old == new {
                    left += 1;
                } else {
                    can_blend &= new >> 24 == 255 || *old == 0;
                }
            }
        }
        let size = |parts: &[Vec<u8>]| parts.iter().map(Vec::len).sum::<usize>();
        let is_fast = self.options.effort == Effort::Fast;
        // A photograph wants the rows filtered. A dithered frame repeats its
        // pixels, which filters hide: half the size without. Only trying
        // tells (indexes are never filtered).
        let mut filters = self.options.palette.is_empty();
        let mut best = self.stream(piece, false, filters)?;
        if filters && !is_fast {
            let unfiltered = self.stream(piece, false, false)?;
            if size(&unfiltered) < size(&best) {
                best = unfiltered;
                filters = false;
            }
        }
        if !can_blend || left == 0 {
            return Ok((best, false));
        }
        let mut blends = false;
        let tries_other = self.options.effort == Effort::Max && self.options.palette.is_empty();
        for filters in [filters, !filters]
            .into_iter()
            .take(1 + usize::from(tries_other))
        {
            let blended = self.stream(piece, true, filters)?;
            if size(&blended) < size(&best) {
                best = blended;
                blends = true;
            }
        }
        Ok((best, blends))
    }

    fn index(&self, color: u32) -> Option<u8> {
        if color == 0 {
            return self.transparent;
        }
        self.colors.index(color)
    }

    fn stream(&self, piece: &Piece<'_>, blends: bool, filters: bool) -> io::Result<Vec<Vec<u8>>> {
        let width = piece.rect.width as usize;
        let is_indexed = !self.options.palette.is_empty();
        let (stride, unit) = match (is_indexed, self.options.opaque) {
            (true, _) => ((width * self.depth as usize).div_ceil(8), 1),
            (false, true) => (width * 3, 3),
            (false, false) => (width * 4, 4),
        };
        let mut stream = FilteredZlib::new(stride, unit).with_effort(self.options.effort);
        if !filters {
            stream = stream.without_filters();
        }
        let mut parts = Vec::new();
        let mut line = Vec::with_capacity(stride);
        let height = piece.rect.height as usize;
        for (y, (before, after)) in piece.rows().enumerate() {
            line.clear();
            let pixels = before.iter().zip(after).map(
                |(old, new)| {
                    if blends && old == new { 0 } else { *new }
                },
            );
            if is_indexed {
                self.pack(pixels, &mut line)?;
            } else if self.options.opaque {
                for pixel in pixels {
                    let [red, green, blue, alpha] = pixel.to_le_bytes();
                    if alpha != 255 {
                        return Err(invalid("a frame is not opaque, as the PNG was said to be"));
                    }
                    line.extend_from_slice(&[red, green, blue]);
                }
            } else {
                for pixel in pixels {
                    line.extend_from_slice(&pixel.to_le_bytes());
                }
            }
            stream.row(&line);
            if y + 1 == height {
                stream.finish_parts();
                parts.extend_from_slice(stream.parts());
            } else if stream.take_parts() {
                parts.extend_from_slice(stream.parts());
            }
        }
        Ok(parts)
    }

    /// A row of pixels as the palette's indexes, packed from the top bit.
    fn pack(&self, pixels: impl Iterator<Item = u32>, line: &mut Vec<u8>) -> io::Result<()> {
        let mut last = (0, self.index(0));
        let mut byte = 0u32;
        let mut held = 0;
        for pixel in pixels {
            if pixel != last.0 {
                last = (pixel, self.index(pixel));
            }
            let Some(index) = last.1 else {
                return Err(invalid("a frame has a colour the PNG's palette lacks"));
            };
            byte = (byte << self.depth) | u32::from(index);
            held += self.depth;
            if held == 8 {
                line.push(byte as u8);
                byte = 0;
                held = 0;
            }
        }
        if held > 0 {
            line.push((byte << (8 - held)) as u8);
        }
        Ok(())
    }
}

impl FrameSink for ApngWriter<'_> {
    fn frame(&mut self, frame: &Frame<'_>) -> io::Result<()> {
        let out = &mut self.out;
        self.planner
            .push(frame, &mut |piece| out.write(piece, false))
    }

    fn finish(&mut self) -> io::Result<Option<Patch>> {
        let out = &mut self.out;
        self.planner
            .finish(&mut |piece| out.write(piece, piece.is_first))?;
        write_chunk(&mut out.sink, b"IEND", &[])?;
        out.sink.flush()?;
        if out.frames == 1 || out.options.frames == Some(out.frames) {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        let data = animation_control(out.frames, out.options.plays);
        write_chunk(&mut bytes, b"acTL", &data)?;
        Ok(Some(Patch {
            offset: out.control_at,
            bytes,
        }))
    }

    fn losses(&self) -> Vec<String> {
        if self.out.has_long_delay {
            return vec!["frame delays rounded to what a PNG holds".to_string()];
        }
        Vec::new()
    }
}
