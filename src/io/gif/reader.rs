//! Reads a GIF a frame at a time: the logical screen, its extensions, and
//! each image with its own or the shared palette, interlaced or not, drawn
//! where it says and disposed of as it says. Odd files are read as browsers
//! read them (`DOCS/formats/gif.md`, Odd files).

use std::io::Read;

use super::lzw;
use crate::image::ColorType;
use crate::image::animation::{
    AnimationNotes, Canvas, Delay, Disposal, Frame, FrameSource, Info, Rect, TOO_LARGE,
};
use crate::io::png::{PngError, RowSink, RowsError};

fn fail<T>(message: &str) -> Result<T, RowsError> {
    Err(PngError(message.to_string()).into())
}

/// The input, a byte or a block at a time.
struct Bytes<'a> {
    reader: Box<dyn Read + 'a>,
    buffer: Vec<u8>,
    at: usize,
    end: usize,
    /// How much of the input was read into the buffer.
    read: u64,
}

const PIECE: usize = 64 * 1024;

impl Bytes<'_> {
    fn fill(&mut self) -> Result<bool, RowsError> {
        self.buffer.copy_within(self.at..self.end, 0);
        self.end -= self.at;
        self.at = 0;
        loop {
            match self.reader.read(&mut self.buffer[self.end..]) {
                Ok(0) => return Ok(false),
                Ok(count) => {
                    self.end += count;
                    self.read += count as u64;
                    return Ok(true);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// The next byte, `None` at the end of the input.
    fn next(&mut self) -> Result<Option<u8>, RowsError> {
        if self.at == self.end && !self.fill()? {
            return Ok(None);
        }
        let byte = self.buffer[self.at];
        self.at += 1;
        Ok(Some(byte))
    }

    /// Exactly `count` bytes, at most a palette's 768.
    fn exact(&mut self, count: usize) -> Result<&[u8], RowsError> {
        while self.end - self.at < count {
            if !self.fill()? {
                return fail("the GIF is cut short");
            }
        }
        let start = self.at;
        self.at += count;
        Ok(&self.buffer[start..start + count])
    }

    /// The next of a run of data blocks; empty after the last.
    fn block(&mut self) -> Result<&[u8], RowsError> {
        let length = usize::from(self.exact(1)?[0]);
        self.exact(length)
    }

    fn skip_blocks(&mut self) -> Result<(), RowsError> {
        while !self.block()?.is_empty() {}
        Ok(())
    }
}

/// A palette as pixels.
type Palette = [[u8; 4]; 256];

/// What a graphic control extension says of the image after it.
#[derive(Clone, Copy, Default)]
struct Control {
    delay: u16,
    transparent: Option<u8>,
    disposal: Disposal,
}

/// An image descriptor.
struct Descriptor {
    rect: Rect,
    flags: u8,
    control: Control,
}

/// A GIF read a frame at a time.
pub struct GifReader<'a> {
    bytes: Bytes<'a>,
    info: Info,
    palette: Box<Palette>,
    local: Box<Palette>,
    canvas: Canvas,
    /// The image whose descriptor was read last and whose data is next.
    next: Option<Descriptor>,
    /// The image's indexes.
    indexes: Vec<u8>,
    notes: AnimationNotes,
    has_image: bool,
    /// The most pixels held of a canvas or an image.
    most: u64,
    /// Nothing follows `next`.
    is_ended: bool,
}

const BLACK: [u8; 4] = [0, 0, 0, 255];

impl<'a> GifReader<'a> {
    /// Reads up to the first image.
    pub fn new(reader: impl Read + 'a) -> Result<GifReader<'a>, RowsError> {
        GifReader::open(Box::new(reader), crate::limits::CANVAS)
    }

    /// As `new`, refused when the canvas has more than `most` pixels, before
    /// room is made for any.
    pub fn with_limit(reader: impl Read + 'a, most: u64) -> Result<GifReader<'a>, RowsError> {
        GifReader::open(Box::new(reader), most)
    }

    fn open(reader: Box<dyn Read + 'a>, most: u64) -> Result<GifReader<'a>, RowsError> {
        let mut bytes = Bytes {
            reader,
            buffer: vec![0; PIECE],
            at: 0,
            end: 0,
            read: 0,
        };
        let head = bytes.exact(13)?;
        if &head[..3] != b"GIF" {
            return fail("not a GIF: bad signature");
        }
        let width = u32::from(u16::from_le_bytes([head[6], head[7]]));
        let height = u32::from(u16::from_le_bytes([head[8], head[9]]));
        let flags = head[10];
        let mut palette = Box::new([BLACK; 256]);
        if flags & 0x80 != 0 {
            read_palette(&mut bytes, flags, &mut palette)?;
        }
        let mut gif = GifReader {
            bytes,
            info: Info {
                width,
                height,
                plays: 1,
                frames: None,
            },
            palette,
            local: Box::new([BLACK; 256]),
            canvas: Canvas::new(1, 1, 1).map_err(std::io::Error::from)?,
            next: None,
            indexes: Vec::new(),
            notes: AnimationNotes::default(),
            has_image: false,
            most: most.min(crate::limits::CANVAS),
            is_ended: false,
        };
        gif.advance()?;
        let Some(first) = &gif.next else {
            return fail("the GIF holds no image");
        };
        // A first image past the screen's edge widens the screen, as
        // browsers and Pillow have it.
        let info = &mut gif.info;
        info.width = info.width.max(first.rect.x + first.rect.width);
        info.height = info.height.max(first.rect.y + first.rect.height);
        if info.width == 0 || info.height == 0 {
            return fail("the GIF's screen has no pixels");
        }
        let Ok(canvas) = Canvas::new(info.width, info.height, most) else {
            return fail(TOO_LARGE);
        };
        gif.canvas = canvas;
        Ok(gif)
    }

    /// The next image: the one read ahead, or the next in the file. (A
    /// frame is handed out before the file is read on, so that a file cut
    /// short after it still gives it.)
    fn take_next(&mut self) -> Result<Option<Descriptor>, RowsError> {
        if self.next.is_none() && !self.is_ended {
            self.advance()?;
            self.is_ended = self.next.is_none();
        }
        Ok(self.next.take())
    }

    /// Reads up to and with the next image's descriptor.
    fn advance(&mut self) -> Result<(), RowsError> {
        let mut control = Control::default();
        loop {
            match self.bytes.next()? {
                Some(0x21) => {
                    let label = self.bytes.exact(1)?[0];
                    match label {
                        0xf9 => control = self.control()?,
                        0xff => self.application()?,
                        0xfe => {
                            self.notes.drop_named("comment");
                            self.bytes.skip_blocks()?;
                        }
                        0x01 => {
                            // Nothing draws these. The control before one
                            // is its own.
                            self.notes.drop_named("plain text");
                            control = Control::default();
                            self.bytes.skip_blocks()?;
                        }
                        _ => self.bytes.skip_blocks()?,
                    }
                }
                Some(0x2c) => {
                    let data = self.bytes.exact(9)?;
                    let side = |at: usize| u32::from(u16::from_le_bytes([data[at], data[at + 1]]));
                    self.next = Some(Descriptor {
                        rect: Rect {
                            x: side(0),
                            y: side(2),
                            width: side(4),
                            height: side(6),
                        },
                        flags: data[8],
                        control,
                    });
                    self.has_image = true;
                    return Ok(());
                }
                Some(0x3b) => return Ok(()),
                None if self.has_image => {
                    self.notes
                        .odd("no-trailer", "the GIF has no trailer: it may be cut short");
                    return Ok(());
                }
                Some(_) if self.has_image => {
                    self.notes.odd(
                        "trailing-data",
                        "what follows the GIF's last whole image is not GIF data and is left out",
                    );
                    return Ok(());
                }
                None => return fail("the GIF is cut short"),
                Some(_) => return fail("not a GIF block where one should start"),
            }
        }
    }

    fn control(&mut self) -> Result<Control, RowsError> {
        let data = self.bytes.block()?;
        let mut control = Control::default();
        if let [flags, low, high, transparent, ..] = data {
            control = Control {
                delay: u16::from_le_bytes([*low, *high]),
                transparent: (flags & 1 != 0).then_some(*transparent),
                disposal: match (flags >> 2) & 7 {
                    2 => Disposal::Background,
                    // Some old writers numbered it 4, and browsers take it.
                    3 | 4 => Disposal::Previous,
                    _ => Disposal::Keep,
                },
            };
        }
        if !data.is_empty() {
            self.bytes.skip_blocks()?;
        }
        Ok(control)
    }

    /// An application extension: how often the animation repeats, or
    /// something of a program's own.
    fn application(&mut self) -> Result<(), RowsError> {
        let name = self.bytes.block()?;
        let is_loop = matches!(name, b"NETSCAPE2.0" | b"ANIMEXTS1.0");
        if name.is_empty() {
            return Ok(());
        }
        if !is_loop {
            let name = if name.starts_with(b"XMP Data") {
                "XMP"
            } else if name.starts_with(b"ICCRGBG1") {
                "ICC profile"
            } else {
                "application data"
            };
            self.notes.drop_named(name);
            return self.bytes.skip_blocks();
        }
        loop {
            match self.bytes.block()? {
                [] => return Ok(()),
                [1, low, high, ..] => {
                    // Browsers play it once and then repeat it so often.
                    self.info.plays = match u16::from_le_bytes([*low, *high]) {
                        0 => 0,
                        repeats => u32::from(repeats) + 1,
                    };
                }
                _ => {}
            }
        }
    }

    /// Decodes the image of `descriptor` onto the canvas; returns what
    /// changed.
    fn draw(&mut self, descriptor: &Descriptor) -> Result<Rect, RowsError> {
        let rect = descriptor.rect;
        let has_own_palette = descriptor.flags & 0x80 != 0;
        if has_own_palette {
            self.local.fill(BLACK);
            read_palette(&mut self.bytes, descriptor.flags, &mut self.local)?;
        }
        let code_size = u32::from(self.bytes.exact(1)?[0]);
        if !(1..=8).contains(&code_size) {
            return fail("the GIF image's code size is not one");
        }
        let shown = rect.clipped(self.canvas.width, self.canvas.height);
        let changed = self
            .canvas
            .begin(shown, descriptor.control.disposal, self.bytes.read)
            .map_err(std::io::Error::from)?;
        // The rows below the canvas are not decoded.
        let width = rect.width as usize;
        let is_interlaced = descriptor.flags & 0x40 != 0;
        let rows = if is_interlaced {
            rect.height
        } else {
            shown.height
        };
        let count = u64::from(rect.width) * u64::from(rows);
        if count > self.most {
            return fail(TOO_LARGE);
        }
        let length = if shown.is_empty() { 0 } else { count as usize };
        if self.indexes.len() < length {
            // Taken fresh rather than grown: nothing of the last image is
            // wanted, and untouched pages of a new one cost nothing.
            self.indexes = Vec::new();
            self.indexes = vec![0; length];
        }
        let indexes = &mut self.indexes[..length];
        let mut decoder = lzw::Decoder::new(code_size);
        decoder.is_done = length == 0;
        let mut filled = 0;
        loop {
            let block = self.bytes.block()?;
            if block.is_empty() {
                break;
            }
            if !decoder.is_done {
                filled = match decoder.feed(block, indexes, filled) {
                    Ok(filled) => filled,
                    Err(lzw::BadCode) => return fail("bad LZW code in a GIF image"),
                };
            }
        }
        if filled < length {
            self.notes.odd(
                "short-image",
                "an image's data ends before its last row: the rest is not drawn",
            );
        }

        let palette = if has_own_palette {
            &self.local
        } else {
            &self.palette
        };
        let transparent = descriptor.control.transparent;
        let place = |row: usize| {
            if is_interlaced {
                interlaced_row(row, rect.height as usize)
            } else {
                row
            }
        };
        for (row, line) in indexes[..filled].chunks(width.max(1)).enumerate() {
            let y = place(row) as u32;
            if y >= shown.height {
                continue;
            }
            let count = shown.width.min(line.len() as u32);
            let span = self.canvas.span(shown.x, shown.y + y, count);
            let pixels = span.chunks_exact_mut(4).zip(line);
            match transparent {
                None => {
                    for (pixel, index) in pixels {
                        pixel.copy_from_slice(&palette[usize::from(*index)]);
                    }
                }
                Some(transparent) => {
                    for (pixel, index) in pixels {
                        if *index != transparent {
                            pixel.copy_from_slice(&palette[usize::from(*index)]);
                        }
                    }
                }
            }
        }
        Ok(changed)
    }
}

/// Reads the palette `flags` gives the size of.
fn read_palette(bytes: &mut Bytes<'_>, flags: u8, palette: &mut Palette) -> Result<(), RowsError> {
    let count = 2usize << (flags & 7);
    let data = bytes.exact(count * 3)?;
    for (color, rgb) in palette.iter_mut().zip(data.chunks_exact(3)) {
        *color = [rgb[0], rgb[1], rgb[2], 255];
    }
    Ok(())
}

/// Where the `row`th row of an interlaced image's data goes: every eighth
/// row, every eighth from the fourth, every fourth from the second, then
/// the odd ones.
fn interlaced_row(row: usize, height: usize) -> usize {
    let mut row = row;
    for (start, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
        let count = height.saturating_sub(start).div_ceil(step);
        if row < count {
            return start + row * step;
        }
        row -= count;
    }
    height
}

impl FrameSource for GifReader<'_> {
    fn info(&self) -> Info {
        self.info
    }

    fn next_frame(&mut self) -> Result<Option<Frame<'_>>, RowsError> {
        let Some(descriptor) = self.take_next()? else {
            return Ok(None);
        };
        let changed = self.draw(&descriptor)?;
        Ok(Some(Frame {
            pixels: self.canvas.pixels(),
            delay: Delay::from_hundredths(u32::from(descriptor.control.delay)),
            changed,
        }))
    }

    fn skip_frame(&mut self) -> Result<Option<Delay>, RowsError> {
        let Some(descriptor) = self.take_next()? else {
            return Ok(None);
        };
        if descriptor.flags & 0x80 != 0 {
            self.bytes.exact(6usize << (descriptor.flags & 7))?;
        }
        self.bytes.exact(1)?;
        self.bytes.skip_blocks()?;
        Ok(Some(Delay::from_hundredths(u32::from(
            descriptor.control.delay,
        ))))
    }

    fn notes(&self) -> &AnimationNotes {
        &self.notes
    }
}

/// Reads a GIF's first frame into `sink`, without an alpha channel when it
/// is opaque, and counts the frames after it.
pub fn read_gif_rows(
    reader: &mut dyn Read,
    sink: &mut dyn RowSink,
) -> Result<(AnimationNotes, u32), RowsError> {
    let mut gif = GifReader::new(reader)?;
    first_frame_rows(&mut gif, sink)
}

/// The first frame of any animation as a still image's rows; the notes and
/// how many frames follow it.
pub(crate) fn first_frame_rows(
    source: &mut dyn FrameSource,
    sink: &mut dyn RowSink,
) -> Result<(AnimationNotes, u32), RowsError> {
    let info = source.info();
    let Some(frame) = source.next_frame()? else {
        return fail("the animation holds no frame");
    };
    let stride = info.width as usize * 4;
    if frame.pixels.chunks_exact(4).all(|pixel| pixel[3] == 255) {
        sink.start(info.width, info.height, ColorType::Rgb)?;
        let mut line = Vec::with_capacity(info.width as usize * 3);
        for row in frame.pixels.chunks_exact(stride) {
            line.clear();
            line.extend(
                row.chunks_exact(4)
                    .flat_map(|pixel| [pixel[0], pixel[1], pixel[2]]),
            );
            sink.row(&line)?;
        }
    } else {
        sink.start(info.width, info.height, ColorType::Rgba)?;
        for row in frame.pixels.chunks_exact(stride) {
            sink.row(row)?;
        }
    }
    let mut others = 0u32;
    while source.skip_frame()?.is_some() {
        others += 1;
    }
    Ok((source.notes().clone(), others))
}
