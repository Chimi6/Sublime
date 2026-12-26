//! Netpbm: PBM, PGM, and PPM in their plain (ASCII, P1 to P3) and raw
//! (P4 to P6) forms, and PAM (P7), read into the image hub and written
//! from it. One reader takes every form whatever the extension; each
//! writer writes its own kind. Rows stream both ways.

use crate::io::digits::Digits;
use std::io::{self, Read, Write};

use crate::image::{ColorType, Image, flatten, luma_of};
use crate::io::png::{Collect, PngError, RowSink, RowsError};

/// Input read and output written in pieces this large.
const PIECE: usize = 64 * 1024;

/// Which Netpbm file a writer writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// P4: black and white, one bit a pixel.
    Pbm,
    /// P5: gray.
    Pgm,
    /// P6: color.
    Ppm,
    /// P7: gray or color, with or without alpha.
    Pam,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetpbmError(pub String);

impl std::fmt::Display for NetpbmError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl std::error::Error for NetpbmError {}

/// What reading dropped: samples wider than 8 bits were scaled down, and
/// pictures after the first.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NetpbmNotes {
    pub maxval: u32,
    /// Samples over 8 bits went on at 16 bits (the sink took them).
    pub deep: bool,
    /// Pictures after the first, not read.
    pub others: usize,
}

fn fail<T>(message: &str) -> Result<T, RowsError> {
    Err(RowsError::Png(PngError(message.to_string())))
}

/// The input, read a piece at a time.
struct Source<'a> {
    reader: &'a mut dyn Read,
    buffer: Vec<u8>,
    at: usize,
    end: usize,
}

impl Source<'_> {
    /// The next byte, or `None` at the end of the input.
    fn next(&mut self) -> Result<Option<u8>, RowsError> {
        if self.at == self.end {
            loop {
                match self.reader.read(&mut self.buffer) {
                    Ok(0) => return Ok(None),
                    Ok(count) => {
                        self.at = 0;
                        self.end = count;
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(RowsError::Io(error)),
                }
            }
        }
        let byte = self.buffer[self.at];
        self.at += 1;
        Ok(Some(byte))
    }

    /// Fills `target` from the input: buffered bytes first, the rest read
    /// straight into it.
    fn fill(&mut self, target: &mut [u8]) -> Result<(), RowsError> {
        let held = (self.end - self.at).min(target.len());
        target[..held].copy_from_slice(&self.buffer[self.at..self.at + held]);
        self.at += held;
        if held < target.len() {
            match self.reader.read_exact(&mut target[held..]) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return fail("Netpbm image data cut short");
                }
                Err(error) => return Err(RowsError::Io(error)),
            }
        }
        Ok(())
    }

    /// Passes over `count` bytes; whether they were all there.
    fn skip(&mut self, mut count: u64) -> bool {
        loop {
            let held = (self.end - self.at) as u64;
            let taken = held.min(count);
            self.at += taken as usize;
            count -= taken;
            if count == 0 {
                return true;
            }
            // The buffer is empty: one byte of the next piece.
            if !matches!(self.next(), Ok(Some(_))) {
                return false;
            }
            count -= 1;
        }
    }

    /// The next byte that is not whitespace or inside a `#` comment.
    fn token_start(&mut self) -> Result<Option<u8>, RowsError> {
        loop {
            match self.next()? {
                None => return Ok(None),
                Some(b'#') => loop {
                    match self.next()? {
                        None => return Ok(None),
                        Some(b'\n' | b'\r') => break,
                        Some(_) => {}
                    }
                },
                Some(byte) if byte.is_ascii_whitespace() => {}
                Some(byte) => return Ok(Some(byte)),
            }
        }
    }

    /// A decimal number and the one whitespace byte after it.
    fn number(&mut self) -> Result<u32, RowsError> {
        let Some(first) = self.token_start()? else {
            return fail("Netpbm header cut short");
        };
        if !first.is_ascii_digit() {
            return fail("Netpbm header holds a non-number");
        }
        let mut value = u32::from(first - b'0');
        loop {
            match self.next()? {
                Some(byte) if byte.is_ascii_digit() => {
                    value = value
                        .checked_mul(10)
                        .and_then(|value| value.checked_add(u32::from(byte - b'0')))
                        .ok_or_else(|| {
                            RowsError::Png(PngError("Netpbm number too large".into()))
                        })?;
                }
                Some(byte) if byte.is_ascii_whitespace() => return Ok(value),
                None => return Ok(value),
                Some(b'#') => {
                    // A comment right after a number ends it too.
                    self.at -= 1;
                    return Ok(value);
                }
                Some(_) => return fail("Netpbm header holds a non-number"),
            }
        }
    }

    /// One PAM header line, without its newline; `None` at the input's end.
    fn line(&mut self) -> Result<Option<String>, RowsError> {
        let mut line = Vec::new();
        loop {
            match self.next()? {
                None if line.is_empty() => return Ok(None),
                None | Some(b'\n') => return Ok(Some(String::from_utf8_lossy(&line).into_owned())),
                Some(byte) => line.push(byte),
            }
        }
    }
}

/// The raster's layout after the header.
struct Layout {
    width: u32,
    height: u32,
    depth: usize,
    maxval: u32,
    plain: bool,
    bits: bool,
}

impl Layout {
    /// The bytes of a raw raster.
    fn raster_bytes(&self) -> u64 {
        let width = u64::from(self.width);
        let row = match self.maxval {
            _ if self.bits => width.div_ceil(8),
            0..=255 => width * self.depth as u64,
            _ => width * self.depth as u64 * 2,
        };
        row * u64::from(self.height)
    }
}

fn read_header(source: &mut Source<'_>) -> Result<Layout, RowsError> {
    let Some(b'P') = source.next()? else {
        return fail("not a Netpbm file");
    };
    read_header_after_p(source)
}

/// How many pictures follow a raw one: a raw file may hold several, end to
/// end. What follows and is no picture is passed over.
fn count_further(source: &mut Source<'_>) -> usize {
    let mut count = 0;
    while let Ok(Some(b'P')) = source.token_start() {
        let Ok(layout) = read_header_after_p(source) else {
            break;
        };
        count += 1;
        if layout.plain || !source.skip(layout.raster_bytes()) {
            break;
        }
    }
    count
}

fn read_header_after_p(source: &mut Source<'_>) -> Result<Layout, RowsError> {
    let Some(kind) = source.next()? else {
        return fail("not a Netpbm file");
    };
    let layout = match kind {
        b'1'..=b'6' => {
            let width = source.number()?;
            let height = source.number()?;
            let bits = kind == b'1' || kind == b'4';
            let maxval = if bits { 1 } else { source.number()? };
            let depth = if kind == b'3' || kind == b'6' { 3 } else { 1 };
            Layout {
                width,
                height,
                depth,
                maxval,
                plain: kind <= b'3',
                bits,
            }
        }
        b'7' => read_pam_header(source)?,
        _ => return fail("not a Netpbm file"),
    };
    if layout.width == 0 || layout.height == 0 {
        return fail("Netpbm image has no pixels");
    }
    if !Image::dimensions_fit(layout.width, layout.height, 4) {
        return fail("Netpbm image too large");
    }
    if layout.maxval == 0 || layout.maxval > 65_535 {
        return fail("Netpbm maxval is not 1 to 65535");
    }
    Ok(layout)
}

fn read_pam_header(source: &mut Source<'_>) -> Result<Layout, RowsError> {
    let (mut width, mut height, mut depth, mut maxval) = (0u32, 0u32, 0u32, 0u32);
    loop {
        let Some(line) = source.line()? else {
            return fail("PAM header has no ENDHDR");
        };
        let mut words = line.split_ascii_whitespace();
        let Some(key) = words.next() else {
            continue;
        };
        if key.starts_with('#') {
            continue;
        }
        if key == "ENDHDR" {
            break;
        }
        let value = || -> Result<u32, RowsError> {
            line.split_ascii_whitespace()
                .nth(1)
                .and_then(|value| value.unsigned())
                .ok_or_else(|| RowsError::Png(PngError(format!("PAM {key} is not a number"))))
        };
        match key {
            "WIDTH" => width = value()?,
            "HEIGHT" => height = value()?,
            "DEPTH" => depth = value()?,
            "MAXVAL" => maxval = value()?,
            // The tuple type only names what the depth already says.
            _ => {}
        }
    }
    if !(1..=4).contains(&depth) {
        return fail("PAM depth is not 1 to 4");
    }
    Ok(Layout {
        width,
        height,
        depth: depth as usize,
        maxval,
        plain: false,
        bits: false,
    })
}

/// Reads any Netpbm file's first picture into `sink` one row at a time.
pub fn read_netpbm_rows(
    reader: &mut dyn Read,
    sink: &mut dyn RowSink,
) -> Result<NetpbmNotes, RowsError> {
    let mut source = Source {
        reader,
        buffer: vec![0; PIECE],
        at: 0,
        end: 0,
    };
    let layout = read_header(&mut source)?;
    let mut notes = read_raster(&mut source, &layout, sink)?;
    if !layout.plain {
        notes.others = count_further(&mut source);
    }
    Ok(notes)
}

fn read_raster(
    source: &mut Source<'_>,
    layout: &Layout,
    sink: &mut dyn RowSink,
) -> Result<NetpbmNotes, RowsError> {
    let color = match layout.depth {
        1 => ColorType::Gray,
        2 => ColorType::GrayAlpha,
        3 => ColorType::Rgb,
        _ => ColorType::Rgba,
    };
    // Samples over 8 bits go on at 16 bits to a sink that holds them.
    let deep = layout.maxval > 255 && !layout.bits && sink.accept_deep(color);
    sink.start(layout.width, layout.height, color)
        .map_err(RowsError::Io)?;
    let samples = layout.width as usize * layout.depth;
    if deep {
        read_deep_rows(source, layout, samples, sink)?;
        return Ok(NetpbmNotes {
            maxval: layout.maxval,
            deep,
            others: 0,
        });
    }
    let mut row = vec![0u8; samples];
    let maxval = layout.maxval;
    // Each 8-bit sample's value, scaled as Netpbm's tools scale.
    let table: Vec<u8> = (0..256u32)
        .map(|value| scale(value.min(maxval), maxval))
        .collect();
    if layout.bits && !layout.plain {
        let mut packed = vec![0u8; (layout.width as usize).div_ceil(8)];
        for _ in 0..layout.height {
            source.fill(&mut packed)?;
            for (x, target) in row.iter_mut().enumerate() {
                let black = packed[x / 8] & (0x80 >> (x % 8)) != 0;
                *target = if black { 0 } else { 255 };
            }
            sink.row(&row).map_err(RowsError::Io)?;
        }
    } else if layout.plain {
        for _ in 0..layout.height {
            for target in row.iter_mut() {
                *target = if layout.bits {
                    // Plain PBM digits need no separators: 1 is black.
                    match source.token_start()? {
                        Some(b'0') => 255,
                        Some(b'1') => 0,
                        Some(_) => return fail("plain PBM holds a digit other than 0 and 1"),
                        None => return fail("Netpbm image data cut short"),
                    }
                } else {
                    let value = source.number().map_err(|_| {
                        RowsError::Png(PngError("Netpbm image data cut short".into()))
                    })?;
                    if value > maxval {
                        return fail("Netpbm sample above maxval");
                    }
                    scale(value, maxval)
                };
            }
            sink.row(&row).map_err(RowsError::Io)?;
        }
    } else if maxval < 256 {
        for _ in 0..layout.height {
            source.fill(&mut row)?;
            if maxval != 255 {
                for sample in row.iter_mut() {
                    *sample = table[usize::from(*sample)];
                }
            }
            sink.row(&row).map_err(RowsError::Io)?;
        }
    } else {
        let mut wide = vec![0u8; samples * 2];
        for _ in 0..layout.height {
            source.fill(&mut wide)?;
            for (target, pair) in row.iter_mut().zip(wide.chunks_exact(2)) {
                let value = u32::from(u16::from_be_bytes([pair[0], pair[1]]));
                *target = scale(value.min(maxval), maxval);
            }
            sink.row(&row).map_err(RowsError::Io)?;
        }
    }
    Ok(NetpbmNotes {
        maxval,
        deep: false,
        others: 0,
    })
}

/// Rows of samples over 8 bits, as big-endian 16-bit samples scaled to
/// 65535 (unchanged when maxval is 65535).
fn read_deep_rows(
    source: &mut Source<'_>,
    layout: &Layout,
    samples: usize,
    sink: &mut dyn RowSink,
) -> Result<(), RowsError> {
    let maxval = layout.maxval;
    let widen = |value: u32| -> [u8; 2] {
        let scaled = (u64::from(value) * 65_535 + u64::from(maxval) / 2) / u64::from(maxval);
        (scaled as u16).to_be_bytes()
    };
    let mut row = vec![0u8; samples * 2];
    let mut wide = vec![0u8; samples * 2];
    for _ in 0..layout.height {
        if layout.plain {
            for target in row.chunks_exact_mut(2) {
                let value = source
                    .number()
                    .map_err(|_| RowsError::Png(PngError("Netpbm image data cut short".into())))?;
                if value > maxval {
                    return fail("Netpbm sample above maxval");
                }
                target.copy_from_slice(&widen(value));
            }
        } else {
            source.fill(&mut wide)?;
            if maxval == 65_535 {
                row.copy_from_slice(&wide);
            } else {
                for (target, pair) in row.chunks_exact_mut(2).zip(wide.chunks_exact(2)) {
                    let value = u32::from(u16::from_be_bytes([pair[0], pair[1]]));
                    target.copy_from_slice(&widen(value.min(maxval)));
                }
            }
        }
        sink.row(&row).map_err(RowsError::Io)?;
    }
    Ok(())
}

/// A sample in `0..=maxval` as 8 bits, rounded (Netpbm's own scaling).
#[inline]
fn scale(value: u32, maxval: u32) -> u8 {
    ((value * 255 + maxval / 2) / maxval) as u8
}

/// Reads a whole Netpbm file into an image.
pub fn read_netpbm(bytes: &[u8]) -> Result<Image, NetpbmError> {
    let mut sink = Collect::default();
    match read_netpbm_rows(&mut &bytes[..], &mut sink) {
        Ok(_) => Ok(sink.image),
        Err(RowsError::Png(error)) => Err(NetpbmError(error.0)),
        Err(RowsError::Io(error)) => Err(NetpbmError(format!("row sink failed: {error}"))),
    }
}

/// Writes one Netpbm kind from rows as a `RowSink`. PPM and PGM flatten
/// alpha onto white; PGM and PBM take luma; PBM is black below half.
pub struct NetpbmRows<'a> {
    sink: &'a mut dyn Write,
    kind: Kind,
    color: ColorType,
    rows_left: u32,
    out: Vec<u8>,
    /// 16-bit samples, written as they come (maxval 65535 is big-endian).
    deep: bool,
    /// A pixel's colour, or in a PBM its gray, was more than the file holds.
    is_reduced: bool,
}

impl<'a> NetpbmRows<'a> {
    pub fn new(sink: &'a mut dyn Write, kind: Kind) -> NetpbmRows<'a> {
        NetpbmRows {
            sink,
            kind,
            color: ColorType::Rgb,
            rows_left: 0,
            out: Vec::with_capacity(PIECE + 1024),
            deep: false,
            is_reduced: false,
        }
    }

    /// What the file does not hold of the pixels written.
    pub fn loss(&self) -> Option<&'static str> {
        match self.kind {
            _ if !self.is_reduced => None,
            Kind::Pbm => Some("colors and grays became black or white: PBM has no others"),
            _ => Some("colors became shades of gray: PGM has no others"),
        }
    }

    /// Whether a row has a pixel its kind of file cannot hold: one with a
    /// colour, or for black and white one that is neither.
    fn reduces(&self, pixels: &[u8]) -> bool {
        let is_black_and_white = self.kind == Kind::Pbm;
        match (self.kind, self.color) {
            (Kind::Ppm | Kind::Pam, _) | (Kind::Pgm, ColorType::Gray | ColorType::GrayAlpha) => {
                false
            }
            (_, ColorType::Gray) => has_shade(pixels),
            (_, ColorType::GrayAlpha) => any_bits(pixels, |[gray, alpha]: [u8; 2]| {
                shade(u32::from(gray)) * u32::from(alpha)
            }),
            (_, ColorType::Rgb) => has_color(pixels) || (is_black_and_white && has_shade(pixels)),
            (_, ColorType::Rgba) => any_bits(pixels, |pixel: [u8; 4]| {
                let word = u32::from_le_bytes(pixel);
                let color = (word ^ (word >> 8)) & 0xffff;
                let shade = if is_black_and_white {
                    shade(word & 255)
                } else {
                    0
                };
                if word >> 24 == 0 { 0 } else { color | shade }
            }),
        }
    }
}

/// Not zero for a level that is neither black nor white.
#[inline(always)]
fn shade(level: u32) -> u32 {
    (level + 1) & 0xfe
}

/// Whether `bits` gives any for a pixel. A piece at a time, its answers
/// folded together, so that the loop is vector code and ends early.
fn any_bits<const N: usize>(pixels: &[u8], bits: impl Fn([u8; N]) -> u32) -> bool {
    pixels.chunks(N * 1024).any(|piece| {
        let found = piece.chunks_exact(N).fold(0, |found, cell| {
            let mut pixel = [0u8; N];
            pixel.copy_from_slice(cell);
            found | bits(pixel)
        });
        found != 0
    })
}

/// Whether a sample is neither 0 nor 255.
fn has_shade(samples: &[u8]) -> bool {
    samples.chunks(4096).any(|piece| {
        let found = piece
            .iter()
            .fold(0, |found, sample| found | (sample.wrapping_add(1) & 0xfe));
        found != 0
    })
}

/// Whether an RGB pixel's samples differ. Every byte is held against the
/// next, and what crosses into the next pixel is masked away: whole vectors,
/// where taking pixels apart is a byte at a time.
fn has_color(pixels: &[u8]) -> bool {
    const BLOCK: usize = 48;
    const WITHIN: [u8; BLOCK] = {
        let mut mask = [255u8; BLOCK];
        let mut at = 2;
        while at < BLOCK {
            mask[at] = 0;
            at += 3;
        }
        mask
    };
    let differ = |left: &[u8], right: &[u8]| {
        let pairs = left.iter().zip(right).zip(&WITHIN);
        pairs.fold(0, |found, ((one, next), mask)| {
            found | ((one ^ next) & mask)
        })
    };
    let next = pixels.get(1..).unwrap_or_default();
    let (left, right) = (pixels.chunks_exact(BLOCK), next.chunks_exact(BLOCK));
    let whole = right.len();
    if left
        .zip(right)
        .any(|(left, right)| differ(left, right) != 0)
    {
        return true;
    }
    let rest = &pixels[whole * BLOCK..];
    rest.chunks_exact(3)
        .any(|pixel| pixel[0] != pixel[1] || pixel[1] != pixel[2])
}

/// Appends a row of bits, the first pixel's highest, set where a pixel is
/// black.
fn pack<const N: usize>(out: &mut Vec<u8>, pixels: &[u8], is_black: impl Fn(&[u8; N]) -> bool) {
    let start = out.len();
    out.resize(start + (pixels.len() / N).div_ceil(8), 0);
    for (target, eight) in out[start..].iter_mut().zip(pixels.chunks(8 * N)) {
        for (at, cell) in eight.chunks_exact(N).enumerate() {
            let mut pixel = [0u8; N];
            pixel.copy_from_slice(cell);
            *target |= u8::from(is_black(&pixel)) << (7 - at);
        }
    }
}

/// Appends `convert` of every pixel of a row. The row's room is made
/// once and both pixel widths are constants, so the loop is loads,
/// arithmetic, and stores (a push for each pixel checked the vector's
/// room every time, and a width read from the color was a call to copy).
fn each_pixel<const FROM: usize, const TO: usize>(
    out: &mut Vec<u8>,
    pixels: &[u8],
    convert: impl Fn(&[u8; FROM]) -> [u8; TO],
) {
    let start = out.len();
    out.resize(start + pixels.len() / FROM * TO, 0);
    for (target, cell) in out[start..]
        .chunks_exact_mut(TO)
        .zip(pixels.chunks_exact(FROM))
    {
        let mut pixel = [0u8; FROM];
        pixel.copy_from_slice(cell);
        target.copy_from_slice(&convert(&pixel));
    }
}

impl RowSink for NetpbmRows<'_> {
    fn lays_on_white(&self) -> bool {
        !matches!(self.kind, Kind::Pam)
    }

    fn start(&mut self, width: u32, height: u32, color: ColorType) -> io::Result<()> {
        self.color = color;
        self.rows_left = height;
        let maxval = if self.deep { 65_535 } else { 255 };
        let header = match self.kind {
            Kind::Pbm => format!("P4\n{width} {height}\n"),
            Kind::Pgm => format!("P5\n{width} {height}\n{maxval}\n"),
            Kind::Ppm => format!("P6\n{width} {height}\n{maxval}\n"),
            Kind::Pam => {
                let (depth, tuple_type) = match color {
                    ColorType::Gray => (1, "GRAYSCALE"),
                    ColorType::GrayAlpha => (2, "GRAYSCALE_ALPHA"),
                    ColorType::Rgb => (3, "RGB"),
                    ColorType::Rgba => (4, "RGB_ALPHA"),
                };
                format!(
                    "P7\nWIDTH {width}\nHEIGHT {height}\nDEPTH {depth}\nMAXVAL {maxval}\nTUPLTYPE {tuple_type}\nENDHDR\n"
                )
            }
        };
        self.out.extend_from_slice(header.as_bytes());
        Ok(())
    }

    /// Deep rows go straight through where the format holds the color as
    /// it is: PAM always, PPM for RGB, PGM for gray.
    fn accept_deep(&mut self, color: ColorType) -> bool {
        self.deep = matches!(
            (self.kind, color),
            (Kind::Pam, _) | (Kind::Ppm, ColorType::Rgb) | (Kind::Pgm, ColorType::Gray)
        );
        self.deep
    }

    fn row(&mut self, pixels: &[u8]) -> io::Result<()> {
        if self.deep {
            self.out.extend_from_slice(pixels);
            self.rows_left = self.rows_left.saturating_sub(1);
            if self.out.len() >= PIECE || self.rows_left == 0 {
                self.sink.write_all(&self.out)?;
                self.out.clear();
            }
            if self.rows_left == 0 {
                self.sink.flush()?;
            }
            return Ok(());
        }
        if !self.is_reduced {
            self.is_reduced = self.reduces(pixels);
        }
        match self.kind {
            Kind::Pam => self.out.extend_from_slice(pixels),
            Kind::Ppm => match self.color {
                ColorType::Rgb => self.out.extend_from_slice(pixels),
                // Pushed a pixel at a time: filled in place like the
                // others, this loop became vector code that is slower
                // than the pushes (8% of an RGBA image's conversion).
                ColorType::Rgba => {
                    for cell in pixels.chunks_exact(4) {
                        self.out.extend_from_slice(&[
                            flatten(cell[0], cell[3]),
                            flatten(cell[1], cell[3]),
                            flatten(cell[2], cell[3]),
                        ]);
                    }
                }
                ColorType::Gray => each_pixel(&mut self.out, pixels, |cell: &[u8; 1]| [cell[0]; 3]),
                ColorType::GrayAlpha => each_pixel(&mut self.out, pixels, |cell: &[u8; 2]| {
                    [flatten(cell[0], cell[1]); 3]
                }),
            },
            Kind::Pgm => match self.color {
                ColorType::Gray => self.out.extend_from_slice(pixels),
                ColorType::GrayAlpha => each_pixel(&mut self.out, pixels, |cell: &[u8; 2]| {
                    [flatten(cell[0], cell[1])]
                }),
                // The luma of a gray is that gray.
                ColorType::Rgb if !self.is_reduced => {
                    each_pixel(&mut self.out, pixels, |cell: &[u8; 3]| [cell[0]])
                }
                ColorType::Rgb => each_pixel(&mut self.out, pixels, |cell: &[u8; 3]| {
                    [luma_of(cell[0], cell[1], cell[2])]
                }),
                ColorType::Rgba => each_pixel(&mut self.out, pixels, |cell: &[u8; 4]| {
                    [luma_of(
                        flatten(cell[0], cell[3]),
                        flatten(cell[1], cell[3]),
                        flatten(cell[2], cell[3]),
                    )]
                }),
            },
            Kind::Pbm => match self.color {
                // Black and white so far: any sample says which.
                ColorType::Rgb if !self.is_reduced => {
                    pack(&mut self.out, pixels, |cell: &[u8; 3]| cell[0] == 0)
                }
                ColorType::Gray => pack(&mut self.out, pixels, |cell: &[u8; 1]| cell[0] < 128),
                ColorType::GrayAlpha => pack(&mut self.out, pixels, |cell: &[u8; 2]| {
                    flatten(cell[0], cell[1]) < 128
                }),
                ColorType::Rgb => pack(&mut self.out, pixels, |cell: &[u8; 3]| {
                    luma_of(cell[0], cell[1], cell[2]) < 128
                }),
                ColorType::Rgba => pack(&mut self.out, pixels, |cell: &[u8; 4]| {
                    luma_of(
                        flatten(cell[0], cell[3]),
                        flatten(cell[1], cell[3]),
                        flatten(cell[2], cell[3]),
                    ) < 128
                }),
            },
        }
        self.rows_left -= 1;
        if self.out.len() >= PIECE || self.rows_left == 0 {
            self.sink.write_all(&self.out)?;
            self.out.clear();
        }
        if self.rows_left == 0 {
            self.sink.flush()?;
        }
        Ok(())
    }
}

/// Writes a whole image as one Netpbm kind.
pub fn write_netpbm(image: &Image, sink: &mut dyn Write, kind: Kind) -> io::Result<()> {
    let mut rows = NetpbmRows::new(sink, kind);
    rows.start(image.width, image.height, image.color)?;
    for y in 0..image.height {
        rows.row(image.row(y))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_luma_of_a_gray_is_that_gray() {
        for level in 0..=255 {
            assert_eq!(luma_of(level, level, level), level);
        }
    }

    #[test]
    fn a_color_is_found_wherever_it_is() {
        for width in [1usize, 2, 15, 16, 17, 40] {
            let grays: Vec<u8> = (0..width).flat_map(|x| [x as u8 * 5; 3]).collect();
            assert!(!has_color(&grays), "{width}");
            for at in 0..grays.len() {
                let mut colored = grays.clone();
                colored[at] ^= 1;
                assert!(has_color(&colored), "{width} {at}");
            }
        }
        assert!(!has_shade(&[0, 255, 255, 0]));
        for level in 1..255 {
            assert!(has_shade(&[0, 255, level]), "{level}");
        }
    }
}
