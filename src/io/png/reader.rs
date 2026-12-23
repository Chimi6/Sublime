//! Decodes a PNG into the image hub: every bit depth and color type,
//! palettes with transparency, transparency keys, interlacing, and IDAT
//! data in any number of chunks. Sixteen-bit samples come down to their
//! high byte; bit depths under eight scale up to eight. Ancillary chunks
//! (gamma, color profiles, text, timing) are skipped. Chunk CRCs are
//! checked, so a damaged file is refused rather than misread.

use std::collections::VecDeque;
use std::io::Read;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use crate::image::{ColorType, Image};
use crate::io::deflate::{InflateError, Inflater, Progress};
use crate::io::orient::Oriented;
use crate::io::zip::crc32::crc32_update;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PngError(pub String);

impl std::fmt::Display for PngError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.0)
    }
}

impl std::error::Error for PngError {}

pub(super) const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

/// What the reader dropped, one note per kind.
#[derive(Debug, Default)]
pub struct PngNotes {
    pub sixteen_bit: bool,
    /// The Exif orientation of an `eXIf` chunk before the image data,
    /// when it gives one from 1 to 8: the rows are turned upright.
    pub orientation: Option<u16>,
    pub dropped_chunks: Vec<[u8; 4]>,
    /// Frames of an animation (`acTL`) that are not the image read.
    pub other_frames: u32,
}

#[derive(Clone)]
pub(super) struct Header {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) depth: u8,
    pub(super) color: u8,
    pub(super) interlaced: bool,
}

impl Header {
    /// Samples per pixel in the file.
    fn samples(&self) -> usize {
        match self.color {
            0 | 3 => 1,
            4 => 2,
            2 => 3,
            _ => 4,
        }
    }

    /// Bytes per complete pixel, at least one (for the filters).
    fn filter_unit(&self) -> usize {
        ((self.samples() * self.depth as usize) / 8).max(1)
    }

    fn row_bytes(&self, width: u32) -> usize {
        (width as usize * self.samples() * self.depth as usize).div_ceil(8)
    }
}

/// Reads a PNG held whole in memory.
pub fn read_png(bytes: &[u8]) -> Result<(Image, PngNotes), PngError> {
    let mut source: &[u8] = bytes;
    read_png_from(&mut source)
}

/// The resolution, when it is one someone chose: not the 72 or 96 per inch
/// that writers put where they know none, nor a broken header's.
#[inline(never)]
pub fn chosen_density(across: f64, down: f64) -> Option<(f64, f64)> {
    let is_plausible = |value: f64| (1.0..=10_000.0).contains(&value);
    let is_screens = [72.0, 96.0]
        .iter()
        .any(|screen| (across - screen).abs() < 1.0 && (down - screen).abs() < 1.0);
    (is_plausible(across) && is_plausible(down) && !is_screens).then_some((across, down))
}

/// Where rows go when a PNG is read row by row: `start` once with the
/// dimensions, then `row` with each row's pixels in the hub layout, top
/// to bottom.
pub trait RowSink {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> std::io::Result<()>;
    fn row(&mut self, pixels: &[u8]) -> std::io::Result<()>;
    /// The resolution the file records, in pixels per inch across and
    /// down, when it records one; readers call it before `start`. A
    /// sink with a physical size (a PDF page) sizes the image by it, and
    /// one whose format records it writes it.
    fn density(&mut self, _across: f64, _down: f64) {}
    /// Whether the sink does something with `density`; when not, a
    /// resolution someone chose is said to be dropped.
    fn keeps_density(&self) -> bool {
        false
    }
    /// The ICC colour profile the image is in, when the file carries
    /// one; readers call it before `start`. Sinks that can embed a
    /// profile (PNG, JPEG) keep it, so the colours stay what they were,
    /// and say so.
    fn icc_profile(&mut self, _profile: &[u8]) -> bool {
        false
    }
    /// The file's Exif metadata as a TIFF structure (from its byte-order
    /// mark on), when it carries one; readers call it before `start`.
    /// True when the sink keeps it.
    fn exif(&mut self, _exif: &[u8]) -> bool {
        false
    }
    /// Whether the format written has no transparency, so that pixels
    /// that have some are laid on white: a loss to report.
    fn lays_on_white(&self) -> bool {
        false
    }
    /// The image's stored pixels are shown turned or mirrored, as Exif
    /// orientation `orientation` (1 to 8) says, and the rows to come are
    /// already upright: `start` names the size as displayed. Readers call
    /// it before `start` when the file says how to turn the image (and
    /// with 1 when it says the image is upright), so a caller can tell the
    /// stored size and the turn apart.
    fn turned(&mut self, _orientation: u16) {}
    /// A reader's offer, before `start`, of 16-bit samples for an image
    /// of `color`, made only when its samples are deeper than 8 bits.
    /// True when the sink takes them: every row then holds big-endian
    /// 16-bit samples, two bytes each. Sinks that cannot hold them say
    /// no and get 8-bit rows.
    fn accept_deep(&mut self, _color: ColorType) -> bool {
        false
    }
    /// A reader's offer, before `start`, of the image as 8-bit YCbCr 4:2:0
    /// in JFIF's terms (BT.601, full range, chroma centred between its
    /// luma samples) instead of RGB rows. True when the sink takes it:
    /// rows then come through `ycbcr_row`, and `start` still names RGB.
    fn accept_ycbcr(&mut self) -> bool {
        false
    }
    /// One luma row, and on even rows the chroma row (Cb, Cr) that covers
    /// it and the row below, each half the width rounded up.
    fn ycbcr_row(&mut self, _luma: &[u8], _chroma: Option<(&[u8], &[u8])>) -> std::io::Result<()> {
        Err(std::io::Error::other("this sink takes RGB rows"))
    }
}

/// A sink that keeps the rows as an image: the whole-image readers
/// (`read_jpeg`, `read_webp`, `read_qoi`) are their row readers into it.
#[derive(Default)]
pub(crate) struct Collect {
    pub(crate) image: Image,
}

impl RowSink for Collect {
    fn start(&mut self, width: u32, height: u32, color: ColorType) -> std::io::Result<()> {
        self.image = Image::new(width, height, color);
        self.image.pixels.clear();
        Ok(())
    }

    fn row(&mut self, pixels: &[u8]) -> std::io::Result<()> {
        self.image.pixels.extend_from_slice(pixels);
        Ok(())
    }
}

/// What can go wrong reading rows into a sink: the file, or the sink.
#[derive(Debug)]
pub enum RowsError {
    Png(PngError),
    Io(std::io::Error),
}

impl From<PngError> for RowsError {
    fn from(error: PngError) -> Self {
        RowsError::Png(error)
    }
}

impl From<std::io::Error> for RowsError {
    fn from(error: std::io::Error) -> Self {
        RowsError::Io(error)
    }
}

/// Reads a PNG from a stream straight into `sink`, one row at a time,
/// without holding the image: each row is unfiltered from the inflater's
/// output and handed over. An interlaced image is decoded whole first
/// (its rows arrive out of order) and then handed over row by row.
///
/// An `eXIf` chunk's orientation, when it comes before the image data
/// (where browsers read it), turns the rows upright on their way.
pub fn read_png_rows(reader: &mut dyn Read, sink: &mut dyn RowSink) -> Result<PngNotes, RowsError> {
    let mut oriented = Oriented::new(sink, None);
    let (image, notes) = read_png_inner(reader, Some(&mut oriented))?;
    if image.height > 0 {
        oriented.start(image.width, image.height, image.color)?;
        for y in 0..image.height {
            oriented.row(image.row(y))?;
        }
    }
    Ok(notes)
}

/// The orienting sink as the plain sink the decoder writes to.
fn as_row_sink<'a>(sink: &'a mut Oriented<'_>) -> &'a mut (dyn RowSink + 'a) {
    sink
}

/// Input is read in pieces of this size.
const PIECE: usize = 256 * 1024;
/// How much decoded data the inflater is asked for at a time; rows are
/// taken out of it as soon as they are complete, so this (plus the
/// inflater's history window) is all the raw data ever held.
const OUTPUT_STEP: usize = 256 * 1024;
/// The longest chunk read whole (IHDR, PLTE, tRNS); IDAT and ancillary
/// chunks stream through the piece buffer.
pub(super) const MAX_WHOLE_CHUNK: usize = PIECE;

/// Reads a PNG from a stream: chunks are pulled in pieces, the image
/// data is inflated as it arrives, and each row is unfiltered into the
/// image the moment it is complete. Memory is the image plus a few
/// hundred kilobytes, whatever the file's size.
pub fn read_png_from(reader: &mut dyn Read) -> Result<(Image, PngNotes), PngError> {
    let failed = |error: std::io::Error| PngError(format!("row sink failed: {error}"));
    let (image, notes) = match read_png_inner(reader, None) {
        Ok(result) => result,
        Err(RowsError::Png(error)) => return Err(error),
        Err(RowsError::Io(error)) => return Err(failed(error)),
    };
    let Some(orientation) = notes.orientation.filter(|&orientation| orientation != 1) else {
        return Ok((image, notes));
    };
    // The image comes back whole (8 bits a sample): it is turned whole.
    let mut upright = Collect::default();
    let mut oriented = Oriented::new(&mut upright, Some(orientation));
    oriented
        .start(image.width, image.height, image.color)
        .map_err(failed)?;
    for y in 0..image.height {
        oriented.row(image.row(y)).map_err(failed)?;
    }
    Ok((upright.image, notes))
}

/// The reader behind both entry points. With a sink, a non-interlaced
/// image streams to it and the returned image is empty; an interlaced
/// one comes back whole for the caller to hand over.
fn read_png_inner(
    reader: &mut dyn Read,
    mut sink: Option<&mut Oriented<'_>>,
) -> Result<(Image, PngNotes), RowsError> {
    let mut source = Source::new(Box::new(reader));
    if source.exact(SIGNATURE.len())? != SIGNATURE {
        return Err(PngError("not a PNG: bad signature".to_string()).into());
    }
    let mut header: Option<Header> = None;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut transparency: Vec<u8> = Vec::new();
    let mut notes = PngNotes::default();
    let mut decoder: Option<Decoder> = None;
    let mut deep_rows = false;
    // An animation's frames, and whether the image read is the first.
    let mut frames = 0u32;
    let mut is_frame = false;
    let mut chunks = || -> Result<(), RowsError> {
        loop {
            let head = source.exact(8)?;
            let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
            let kind: [u8; 4] = [head[4], head[5], head[6], head[7]];
            if !kind.iter().all(u8::is_ascii_alphabetic) {
                return Err(PngError("bad chunk type".to_string()).into());
            }
            let mut crc = crc32_update(0, &kind);
            match &kind {
                b"IHDR" => {
                    if header.is_some() {
                        return Err(PngError("two IHDR chunks".to_string()).into());
                    }
                    let data = source.whole_chunk(length, &kind)?;
                    crc = crc32_update(crc, data);
                    header = Some(parse_header(data)?);
                }
                b"PLTE" => {
                    let data = source.whole_chunk(length, &kind)?;
                    crc = crc32_update(crc, data);
                    if data.len() % 3 != 0 || data.is_empty() || data.len() > 768 {
                        return Err(PngError("bad palette length".to_string()).into());
                    }
                    palette = data.chunks(3).map(|rgb| [rgb[0], rgb[1], rgb[2]]).collect();
                }
                b"tRNS" => {
                    let data = source.whole_chunk(length, &kind)?;
                    crc = crc32_update(crc, data);
                    transparency = data.to_vec();
                }
                // Pixels per metre across and down, when the unit is metres.
                b"pHYs" => {
                    let data = source.whole_chunk(length, &kind)?;
                    crc = crc32_update(crc, data);
                    if let (Some(sink), 9, Some(1)) = (sink.as_deref_mut(), data.len(), data.get(8))
                    {
                        let across = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                        let down = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                        if across > 0 && down > 0 {
                            sink.density(f64::from(across) * 0.0254, f64::from(down) * 0.0254);
                        }
                    }
                }
                b"IDAT" => {
                    let decoder = match decoder.as_mut() {
                        Some(decoder) => decoder,
                        None => {
                            let header = header
                                .as_ref()
                                .ok_or_else(|| PngError("IDAT before IHDR".to_string()))?;
                            if header.color == 3 && palette.is_empty() {
                                return Err(PngError(
                                    "a palette image without a PLTE chunk".to_string(),
                                )
                                .into());
                            }
                            let streams = sink.is_some() && !header.interlaced;
                            let mut deep = false;
                            if streams {
                                let color = output_color(header, &transparency);
                                if let Some(sink) = sink.as_deref_mut() {
                                    // A 16-bit row with no palette or key colour
                                    // unfilters to big-endian samples as they are.
                                    deep = header.depth == 16
                                        && header.color != 3
                                        && transparency.is_empty()
                                        && sink.accept_deep(color);
                                    sink.start(header.width, header.height, color)?;
                                }
                            }
                            deep_rows = deep;
                            decoder.insert(Decoder::new(
                                header,
                                &palette,
                                &transparency,
                                streams,
                                deep,
                            ))
                        }
                    };
                    let mut remaining = length;
                    while remaining > 0 {
                        let piece = source.take(remaining)?;
                        if piece.is_empty() {
                            return Err(PngError("chunk cut short".to_string()).into());
                        }
                        crc = crc32_update(crc, piece);
                        remaining -= piece.len();
                        decoder.feed(piece, sink.as_deref_mut().map(as_row_sink))?;
                    }
                }
                // Exif before the image data says how the image is shown
                // (browsers read it there and nowhere else); it is not
                // carried.
                b"eXIf" if decoder.is_none() && length <= MAX_WHOLE_CHUNK => {
                    let data = source.whole_chunk(length, &kind)?;
                    crc = crc32_update(crc, data);
                    if notes.orientation.is_none() {
                        notes.orientation = crate::io::orient::exif_chunk_orientation(data)
                            .filter(|orientation| (1..=8).contains(orientation));
                        if let (Some(sink), Some(orientation)) =
                            (sink.as_deref_mut(), notes.orientation)
                        {
                            sink.set_orientation(orientation);
                        }
                    }
                    if !notes.dropped_chunks.contains(&kind) {
                        notes.dropped_chunks.push(kind);
                    }
                }
                b"acTL" if decoder.is_none() && length == 8 => {
                    let data = source.whole_chunk(length, &kind)?;
                    crc = crc32_update(crc, data);
                    frames = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                }
                b"IEND" => {
                    if length != 0 {
                        return Err(PngError("IEND chunk with data".to_string()).into());
                    }
                    source.check_crc(crc, &kind)?;
                    break;
                }
                other => {
                    if other[0].is_ascii_uppercase() {
                        return Err(PngError(format!(
                            "unknown critical chunk {}",
                            String::from_utf8_lossy(other)
                        ))
                        .into());
                    }
                    is_frame |= other == b"fcTL" && decoder.is_none();
                    let is_animation = matches!(other, b"acTL" | b"fcTL" | b"fdAT");
                    if !is_animation && !notes.dropped_chunks.contains(other) {
                        notes.dropped_chunks.push(*other);
                    }
                    let mut remaining = length;
                    while remaining > 0 {
                        let piece = source.take(remaining)?;
                        if piece.is_empty() {
                            return Err(PngError("chunk cut short".to_string()).into());
                        }
                        crc = crc32_update(crc, piece);
                        remaining -= piece.len();
                    }
                }
            }
            source.check_crc(crc, &kind)?;
        }
        Ok(())
    };
    let read = chunks();
    // Image data still on its way through the inflating thread comes
    // before whatever stopped the chunks: its rows are delivered, and an
    // error in it is the earlier one.
    if let Some(decoder) = decoder.as_mut() {
        decoder.settle(sink.map(as_row_sink))?;
    }
    read?;
    let header = header.ok_or_else(|| PngError("no IHDR chunk".to_string()))?;
    let decoder = decoder.ok_or_else(|| PngError("no IDAT chunk".to_string()))?;
    let image = decoder.finish()?;
    notes.sixteen_bit = header.depth == 16 && !deep_rows;
    notes.other_frames = frames.saturating_sub(u32::from(is_frame));
    Ok((image, notes))
}

/// Buffered input read in pieces; chunk headers and small chunks come
/// out whole, long chunks come out piece by piece.
pub(super) struct Source<'a> {
    reader: Box<dyn Read + 'a>,
    buffer: Vec<u8>,
    start: usize,
    end: usize,
    /// How much was read of the input.
    pub(super) read: u64,
}

impl<'a> Source<'a> {
    pub(super) fn new(reader: Box<dyn Read + 'a>) -> Source<'a> {
        Source {
            reader,
            buffer: vec![0; PIECE],
            start: 0,
            end: 0,
            read: 0,
        }
    }

    /// Reads more input behind what is buffered; false at the end.
    fn fill(&mut self) -> Result<bool, PngError> {
        if self.start > 0 {
            self.buffer.copy_within(self.start..self.end, 0);
            self.end -= self.start;
            self.start = 0;
        }
        loop {
            match self.reader.read(&mut self.buffer[self.end..]) {
                Ok(0) => return Ok(false),
                Ok(count) => {
                    self.end += count;
                    self.read += count as u64;
                    return Ok(true);
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(PngError(format!("read failed: {error}"))),
            }
        }
    }

    /// Exactly `count` bytes, which must fit the buffer.
    pub(super) fn exact(&mut self, count: usize) -> Result<&[u8], PngError> {
        while self.end - self.start < count {
            if !self.fill()? {
                return Err(PngError("chunk cut short".to_string()));
            }
        }
        let slice = &self.buffer[self.start..self.start + count];
        self.start += count;
        Ok(slice)
    }

    /// Up to `max` bytes, at least one unless the input has ended.
    pub(super) fn take(&mut self, max: usize) -> Result<&[u8], PngError> {
        if self.start == self.end && !self.fill()? {
            return Ok(&[]);
        }
        let count = (self.end - self.start).min(max);
        let slice = &self.buffer[self.start..self.start + count];
        self.start += count;
        Ok(slice)
    }

    pub(super) fn whole_chunk(&mut self, length: usize, kind: &[u8; 4]) -> Result<&[u8], PngError> {
        if length > MAX_WHOLE_CHUNK {
            return Err(PngError(format!(
                "{} chunk too long",
                String::from_utf8_lossy(kind)
            )));
        }
        self.exact(length)
    }

    pub(super) fn check_crc(&mut self, computed: u32, kind: &[u8; 4]) -> Result<(), PngError> {
        let stored = self.exact(4)?;
        let stored = u32::from_be_bytes([stored[0], stored[1], stored[2], stored[3]]);
        if stored != computed {
            return Err(PngError(format!(
                "bad CRC in chunk {}",
                String::from_utf8_lossy(kind)
            )));
        }
        Ok(())
    }
}

/// Image data of at least this many bytes inflated is inflated on a
/// thread of its own, where there are threads: below it the thread's
/// start costs what it saves.
const THREAD_FROM: usize = 2 << 20;
/// Pieces of input and of output waiting between the two threads at
/// most, each about 256 KiB.
const WAITING: usize = 2;
/// No threads in a WebAssembly module: every use of the inflating thread
/// is behind this, so none of it is built there.
const THREADS: bool = crate::threads::AVAILABLE;

/// The image data path: zlib header, the inflater, rows, the trailer.
/// A large image's inflater runs on a thread of its own, fed the pieces
/// as they are read and handing back what they inflate to, so reading,
/// checking, unfiltering, and the sink run beside it instead of after.
pub(super) struct Decoder {
    zlib_header: Vec<u8>,
    inflater: Inflater,
    rows: Rows,
    trailer: Vec<u8>,
    worker: Option<Worker>,
    /// The inflating thread saw the stream's end: what follows is the
    /// trailer, which nobody reads.
    ended: bool,
    /// The start of a row whose rest is in the next piece of output.
    carry: Vec<u8>,
}

/// The inflating thread and what it shares with the reader.
struct Worker {
    shared: Arc<Shared>,
    thread: JoinHandle<Result<(), InflateError>>,
}

/// What waits between the reader and the inflating thread, under one
/// lock with one signal for any change: each side waits for whichever
/// change lets it go on, so neither waits for the other's wait.
#[derive(Default)]
struct Shared {
    between: Mutex<Between>,
    changed: Condvar,
}

#[derive(Default)]
struct Between {
    /// Pieces of the stream to inflate, and what earlier ones became.
    pieces: VecDeque<Vec<u8>>,
    inflated: VecDeque<Vec<u8>>,
    /// The reader has no more pieces to give.
    closed: bool,
    /// The reader wants nothing more: the thread stops where it is.
    abandoned: bool,
    /// The thread is done: the stream ended, failed, or was closed.
    ended: bool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Between> {
        self.between
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Waits for the other side to change something.
    fn wait<'a>(&self, guard: MutexGuard<'a, Between>) -> MutexGuard<'a, Between> {
        self.changed
            .wait(guard)
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// The inflating thread: every piece pushed as the reader would push
/// it, all of its output handed on. It ends with the stream, at an
/// error, or when the reader closes or abandons it.
fn inflate_pieces(mut inflater: Inflater, shared: &Shared) -> Result<(), InflateError> {
    loop {
        let piece = {
            let mut between = shared.lock();
            loop {
                if between.abandoned {
                    return Ok(());
                }
                if let Some(piece) = between.pieces.pop_front() {
                    break piece;
                }
                if between.closed {
                    return Ok(());
                }
                between = shared.wait(between);
            }
        };
        shared.changed.notify_all();
        let mut rest = piece.as_slice();
        loop {
            let (consumed, progress) = inflater.push(rest, OUTPUT_STEP)?;
            rest = &rest[consumed..];
            let inflated = inflater.output();
            if !inflated.is_empty() {
                let held = inflated.len();
                let inflated = inflated.to_vec();
                let mut between = shared.lock();
                while between.inflated.len() >= WAITING && !between.abandoned {
                    between = shared.wait(between);
                }
                if between.abandoned {
                    return Ok(());
                }
                between.inflated.push_back(inflated);
                drop(between);
                shared.changed.notify_all();
                inflater.drain(held);
            }
            match progress {
                Progress::Done => return Ok(()),
                Progress::OutputFull => {}
                Progress::NeedInput => {
                    if rest.is_empty() {
                        break;
                    }
                }
            }
        }
    }
}

impl Decoder {
    pub(super) fn new(
        header: &Header,
        palette: &[[u8; 3]],
        transparency: &[u8],
        streams: bool,
        deep: bool,
    ) -> Decoder {
        let inflated = header
            .row_bytes(header.width)
            .saturating_mul(header.height as usize);
        // A thread to inflate on, where there is more than one to be had.
        let threads =
            crate::threads::AVAILABLE && inflated >= THREAD_FROM && crate::threads::several!();
        #[cfg(test)]
        let threads = tests::THREADS.get().unwrap_or(threads);
        let mut decoder = Decoder {
            zlib_header: Vec::with_capacity(2),
            inflater: Inflater::new(),
            rows: Rows::new(header, palette, transparency, streams, deep),
            trailer: Vec::with_capacity(4),
            worker: None,
            ended: false,
            carry: Vec::new(),
        };
        if THREADS && threads {
            let shared = Arc::new(Shared::default());
            let inflater = std::mem::take(&mut decoder.inflater);
            let theirs = Arc::clone(&shared);
            let spawned = std::thread::Builder::new().spawn(move || {
                let outcome = inflate_pieces(inflater, &theirs);
                theirs.lock().ended = true;
                theirs.changed.notify_all();
                outcome
            });
            // No thread to be had: the inflater it took is replaced and
            // the image decodes here.
            if let Ok(thread) = spawned {
                decoder.worker = Some(Worker { shared, thread });
            }
        }
        decoder
    }

    pub(super) fn feed(
        &mut self,
        mut piece: &[u8],
        mut sink: Option<&mut (dyn RowSink + '_)>,
    ) -> Result<(), RowsError> {
        while self.zlib_header.len() < 2 && !piece.is_empty() {
            self.zlib_header.push(piece[0]);
            piece = &piece[1..];
            if self.zlib_header.len() == 2 {
                let (cmf, flg) = (self.zlib_header[0], self.zlib_header[1]);
                let check = (u16::from(cmf) << 8) | u16::from(flg);
                if cmf & 0x0f != 8 || check % 31 != 0 || flg & 0x20 != 0 {
                    return Err(PngError("bad zlib header".to_string()).into());
                }
            }
        }
        if THREADS && self.ended {
            return Ok(());
        }
        if THREADS && self.worker.is_some() {
            return self.feed_worker(piece, sink);
        }
        let want = OUTPUT_STEP.max(self.rows.row_len());
        loop {
            if self.inflater.is_done() {
                let room = 4 - self.trailer.len();
                self.trailer
                    .extend_from_slice(&piece[..room.min(piece.len())]);
                return Ok(());
            }
            let (consumed, progress) = self
                .inflater
                .push(piece, want)
                .map_err(|error| PngError(format!("bad deflate data: {error}")))?;
            piece = &piece[consumed..];
            self.deliver(sink.as_deref_mut())?;
            match progress {
                Progress::Done => {
                    let leftover = self.inflater.leftover();
                    self.trailer
                        .extend_from_slice(&leftover[..leftover.len().min(4)]);
                }
                // The inflater may hold input it has not decoded yet (a
                // small chunk that inflates far past `want`): keep going
                // even when this piece is used up.
                Progress::OutputFull => {}
                Progress::NeedInput => {
                    if piece.is_empty() {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Hands a piece to the inflating thread and takes the output that
    /// is ready, waiting only while the thread has pieces enough and
    /// nothing to hand back.
    fn feed_worker(
        &mut self,
        piece: &[u8],
        mut sink: Option<&mut (dyn RowSink + '_)>,
    ) -> Result<(), RowsError> {
        if piece.is_empty() {
            return Ok(());
        }
        let mut waiting = Some(piece.to_vec());
        loop {
            let Some(worker) = self.worker.as_ref() else {
                return Ok(());
            };
            let shared = Arc::clone(&worker.shared);
            let mut between = shared.lock();
            if let Some(inflated) = between.inflated.pop_front() {
                drop(between);
                shared.changed.notify_all();
                if let Err(error) = self.rows_from(&inflated, sink.as_deref_mut()) {
                    // Nothing after an error is delivered.
                    let _ = self.hang_up();
                    return Err(error);
                }
                continue;
            }
            let Some(piece) = waiting.take() else {
                return Ok(());
            };
            if between.ended {
                // The stream has ended, with the trailer still to come,
                // or it has failed: either way the thread is done.
                drop(between);
                return self.settle(sink);
            }
            if between.pieces.len() < WAITING {
                between.pieces.push_back(piece);
                drop(between);
                shared.changed.notify_all();
                continue;
            }
            waiting = Some(piece);
            drop(shared.wait(between));
        }
    }

    /// Waits for the inflating thread to finish what it was given and
    /// takes its rows; nothing to do for an image decoded here.
    pub(super) fn settle(
        &mut self,
        mut sink: Option<&mut (dyn RowSink + '_)>,
    ) -> Result<(), RowsError> {
        if !THREADS {
            return Ok(());
        }
        let Some(worker) = self.worker.as_ref() else {
            return Ok(());
        };
        let shared = Arc::clone(&worker.shared);
        shared.lock().closed = true;
        shared.changed.notify_all();
        loop {
            let mut between = shared.lock();
            if let Some(inflated) = between.inflated.pop_front() {
                drop(between);
                shared.changed.notify_all();
                if let Err(error) = self.rows_from(&inflated, sink.as_deref_mut()) {
                    let _ = self.hang_up();
                    return Err(error);
                }
                continue;
            }
            if between.ended {
                break;
            }
            drop(shared.wait(between));
        }
        self.ended = true;
        self.hang_up()
            .map_err(|error| PngError(format!("bad deflate data: {error}")).into())
    }

    /// Ends the inflating thread without taking what it still holds;
    /// returns how it ended.
    fn hang_up(&mut self) -> Result<(), InflateError> {
        let Some(worker) = self.worker.take() else {
            return Ok(());
        };
        worker.shared.lock().abandoned = true;
        worker.shared.changed.notify_all();
        // A thread that died did not reach the stream's end.
        worker.thread.join().unwrap_or(Err(InflateError::Truncated))
    }

    /// Takes the rows out of a piece of inflated data from the thread;
    /// a row cut by the piece's end waits in `carry` for its rest.
    fn rows_from(
        &mut self,
        mut data: &[u8],
        mut sink: Option<&mut (dyn RowSink + '_)>,
    ) -> Result<(), RowsError> {
        let surplus =
            || RowsError::from(PngError("more image data than the image holds".to_string()));
        if !self.carry.is_empty() {
            let missing = self.rows.row_len().saturating_sub(self.carry.len());
            let taken = missing.min(data.len());
            self.carry.extend_from_slice(&data[..taken]);
            data = &data[taken..];
            let used = self.rows.feed(&self.carry, sink.as_deref_mut())?;
            if used == 0 {
                // Still short of a row.
                return Ok(());
            }
            self.carry.clear();
        }
        let used = self.rows.feed(data, sink)?;
        if self.rows.done && used < data.len() {
            return Err(surplus());
        }
        self.carry.extend_from_slice(&data[used..]);
        Ok(())
    }

    /// Moves every complete row out of the inflater into the image.
    fn deliver(&mut self, sink: Option<&mut (dyn RowSink + '_)>) -> Result<(), RowsError> {
        let output = self.inflater.output();
        let used = self.rows.feed(output, sink)?;
        if self.rows.done && used < output.len() {
            return Err(PngError("more image data than the image holds".to_string()).into());
        }
        self.inflater.drain(used);
        Ok(())
    }

    pub(super) fn finish(mut self) -> Result<Image, PngError> {
        if !self.rows.done {
            return Err(PngError("image data cut short".to_string()));
        }
        // The zlib Adler-32 trailer is not checked: each IDAT chunk's
        // CRC-32 already covers the compressed bytes, and a second sum
        // over the pixels only rechecks our inflater (7% of a large
        // decode; the png crate's reader skips it by default too).
        Ok(std::mem::take(&mut self.rows.image))
    }
}

impl Drop for Decoder {
    /// However the reader is left, the inflating thread is told and
    /// waited for: it never outlives the decoder.
    fn drop(&mut self) {
        if THREADS {
            let _ = self.hang_up();
        }
    }
}

/// Where the next row lands: pass by pass for interlaced files, one pass
/// for the rest. Eight-bit gray, gray+alpha, RGB, and RGBA rows that need
/// no expansion unfilter straight into the image buffer.
struct Rows {
    header: Header,
    palette: Vec<[u8; 3]>,
    transparency: Vec<u8>,
    image: Image,
    unit: usize,
    direct: bool,
    pass: usize,
    row: u32,
    pass_width: u32,
    pass_height: u32,
    row_bytes: usize,
    previous: Vec<u8>,
    current: Vec<u8>,
    expanded: Vec<u8>,
    /// Rows go to a sink as they complete instead of into `image`.
    streams: bool,
    done: bool,
}

impl Rows {
    /// `deep`: 16-bit rows go to the sink as they unfilter.
    fn new(
        header: &Header,
        palette: &[[u8; 3]],
        transparency: &[u8],
        streams: bool,
        deep: bool,
    ) -> Rows {
        let color = output_color(header, transparency);
        let held_height = if streams { 0 } else { header.height };
        let image = Image::new(header.width, held_height, color);
        let direct = deep
            || (header.depth == 8
                && header.color != 3
                && transparency.is_empty()
                && !header.interlaced);
        let mut rows = Rows {
            header: header.clone(),
            palette: palette.to_vec(),
            transparency: transparency.to_vec(),
            image,
            unit: header.filter_unit(),
            direct,
            pass: 0,
            row: 0,
            pass_width: 0,
            pass_height: 0,
            row_bytes: 0,
            previous: Vec::new(),
            current: Vec::new(),
            expanded: Vec::new(),
            streams,
            done: false,
        };
        if header.interlaced {
            rows.start_pass(0);
        } else {
            rows.pass = 7;
            rows.pass_width = header.width;
            rows.pass_height = header.height;
            rows.row_bytes = header.row_bytes(header.width);
            rows.prepare_row_buffers();
        }
        rows
    }

    /// Filter byte plus the row's data.
    fn row_len(&self) -> usize {
        self.row_bytes + 1
    }

    /// Enters the first non-empty pass from `pass` on, or finishes.
    fn start_pass(&mut self, mut pass: usize) {
        while pass < 7 {
            let (width, height) = pass_size(&self.header, pass);
            if width > 0 && height > 0 {
                self.pass = pass;
                self.row = 0;
                self.pass_width = width;
                self.pass_height = height;
                self.row_bytes = self.header.row_bytes(width);
                self.prepare_row_buffers();
                return;
            }
            pass += 1;
        }
        self.done = true;
    }

    fn prepare_row_buffers(&mut self) {
        if self.direct && !self.streams {
            return;
        }
        self.previous.clear();
        self.previous.resize(self.row_bytes, 0);
        self.current.clear();
        self.current.resize(self.row_bytes, 0);
        if self.header.interlaced || self.streams {
            let channels = self.image.color.channels();
            self.expanded.clear();
            self.expanded.resize(self.pass_width as usize * channels, 0);
        }
    }

    /// Takes every complete row from `data`; returns the bytes used.
    fn feed(
        &mut self,
        data: &[u8],
        mut sink: Option<&mut (dyn RowSink + '_)>,
    ) -> Result<usize, RowsError> {
        let mut used = 0;
        // The row length changes between interlace passes.
        while !self.done && data.len() - used >= self.row_len() {
            let row_len = self.row_len();
            let line = &data[used..used + row_len];
            self.row(line[0], &line[1..], sink.as_deref_mut())?;
            used += row_len;
        }
        Ok(used)
    }

    fn row(
        &mut self,
        filter: u8,
        source: &[u8],
        sink: Option<&mut (dyn RowSink + '_)>,
    ) -> Result<(), RowsError> {
        if self.streams {
            // Straight to the sink: an 8-bit row in the hub's own layout
            // unfilters in place and goes; any other expands first.
            let previous: &[u8] = if self.row == 0 { &[] } else { &self.previous };
            unfilter_row(filter, source, previous, self.unit, &mut self.current)?;
            let pixels: &[u8] = if self.direct {
                &self.current
            } else {
                expand_row(
                    &self.header,
                    &self.current,
                    self.pass_width,
                    &self.palette,
                    &self.transparency,
                    &mut self.expanded,
                );
                &self.expanded
            };
            if let Some(sink) = sink {
                sink.row(pixels)?;
            }
            std::mem::swap(&mut self.previous, &mut self.current);
        } else if self.direct {
            let stride = self.image.stride();
            let y = self.row as usize;
            let (before, rest) = self.image.pixels.split_at_mut(y * stride);
            let current = &mut rest[..stride];
            let previous: &[u8] = if y == 0 {
                &[]
            } else {
                &before[(y - 1) * stride..]
            };
            unfilter_row(filter, source, previous, self.unit, current)?;
        } else {
            let previous: &[u8] = if self.row == 0 { &[] } else { &self.previous };
            unfilter_row(filter, source, previous, self.unit, &mut self.current)?;
            if self.header.interlaced {
                expand_row(
                    &self.header,
                    &self.current,
                    self.pass_width,
                    &self.palette,
                    &self.transparency,
                    &mut self.expanded,
                );
                self.scatter();
            } else {
                let target = row_mut(&mut self.image, self.row);
                expand_row(
                    &self.header,
                    &self.current,
                    self.pass_width,
                    &self.palette,
                    &self.transparency,
                    target,
                );
            }
            std::mem::swap(&mut self.previous, &mut self.current);
        }
        self.row += 1;
        if self.row == self.pass_height {
            if self.header.interlaced {
                self.start_pass(self.pass + 1);
            } else {
                self.done = true;
            }
        }
        Ok(())
    }

    /// Places one expanded interlace row into its pixels of the image.
    fn scatter(&mut self) {
        let channels = self.image.color.channels();
        let stride = self.image.stride();
        let y = PASS_START_Y[self.pass] + self.row * PASS_STEP_Y[self.pass];
        let row_start = y as usize * stride;
        for column in 0..self.pass_width as usize {
            let x = PASS_START_X[self.pass] as usize + column * PASS_STEP_X[self.pass] as usize;
            let start = row_start + x * channels;
            self.image.pixels[start..start + channels]
                .copy_from_slice(&self.expanded[column * channels..(column + 1) * channels]);
        }
    }
}

impl From<InflateError> for PngError {
    fn from(error: InflateError) -> Self {
        PngError(format!("bad deflate data: {error}"))
    }
}

pub(super) fn parse_header(data: &[u8]) -> Result<Header, PngError> {
    if data.len() != 13 {
        return Err(PngError("bad IHDR length".to_string()));
    }
    let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
    let depth = data[8];
    let color = data[9];
    let (compression, filter, interlace) = (data[10], data[11], data[12]);
    let depth_ok = match color {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(depth, 8 | 16),
        _ => return Err(PngError(format!("bad color type {color}"))),
    };
    if !depth_ok {
        return Err(PngError(format!(
            "bad bit depth {depth} for color type {color}"
        )));
    }
    if compression != 0 || filter != 0 || interlace > 1 {
        return Err(PngError(
            "unknown compression, filter, or interlace method".to_string(),
        ));
    }
    if !Image::dimensions_fit(width, height, 4) {
        return Err(PngError(
            "image dimensions are zero or too large".to_string(),
        ));
    }
    Ok(Header {
        width,
        height,
        depth,
        color,
        interlaced: interlace == 1,
    })
}

/// One row; `previous` is the row above, empty for the first. The
/// filters that look left run one lane per byte of the pixel, so each
/// lane is its own dependency chain and the bounds checks happen once
/// per pixel rather than once per byte.
pub(crate) fn unfilter_row(
    filter: u8,
    source: &[u8],
    previous: &[u8],
    unit: usize,
    current: &mut [u8],
) -> Result<(), PngError> {
    match filter {
        0 => current.copy_from_slice(source),
        2 => {
            if previous.is_empty() {
                current.copy_from_slice(source);
            } else {
                for ((target, byte), above) in current.iter_mut().zip(source).zip(previous) {
                    *target = byte.wrapping_add(*above);
                }
            }
        }
        1 => match unit {
            1 => unfilter_sub::<1>(source, current),
            2 => unfilter_sub::<2>(source, current),
            3 => unfilter_sub::<3>(source, current),
            4 => unfilter_sub::<4>(source, current),
            6 => unfilter_sub::<6>(source, current),
            _ => unfilter_sub::<8>(source, current),
        },
        3 | 4 => match unit {
            1 => unfilter_lanes::<1>(filter, source, previous, current),
            2 => unfilter_lanes::<2>(filter, source, previous, current),
            3 => unfilter_lanes::<3>(filter, source, previous, current),
            4 => unfilter_lanes::<4>(filter, source, previous, current),
            6 => unfilter_lanes::<6>(filter, source, previous, current),
            _ => unfilter_lanes::<8>(filter, source, previous, current),
        },
        other => return Err(PngError(format!("bad filter type {other}"))),
    }
    Ok(())
}

/// Sub over pixels of `N` bytes: each pixel is an array added to the
/// one before it, which the compiler turns into one vector add per
/// pixel. Eight bytes go as one word instead, its lanes added without
/// carries between them (the array form compiles three times larger
/// there).
fn unfilter_sub<const N: usize>(source: &[u8], current: &mut [u8]) {
    let whole = (current.len() / N) * N;
    let pixels = current[..whole]
        .chunks_exact_mut(N)
        .zip(source[..whole].chunks_exact(N));
    if N == 8 {
        const LOW: u64 = 0x7f7f_7f7f_7f7f_7f7f;
        let mut left: u64 = 0;
        for (target, bytes) in pixels {
            let mut padded = [0u8; 8];
            padded[..N].copy_from_slice(bytes);
            let word = u64::from_le_bytes(padded);
            let sum = ((word & LOW) + (left & LOW)) ^ ((word ^ left) & !LOW);
            target.copy_from_slice(&sum.to_le_bytes()[..N]);
            left = sum;
        }
    } else {
        let mut left = [0u8; N];
        for (target, bytes) in pixels {
            let mut pixel = [0u8; N];
            for lane in 0..N {
                pixel[lane] = bytes[lane].wrapping_add(left[lane]);
            }
            target.copy_from_slice(&pixel);
            left = pixel;
        }
    }
    // A row whose length is not a whole number of pixels only happens
    // below eight bits per pixel, where the unit is one byte.
    current[whole..].copy_from_slice(&source[whole..]);
}

/// Average and Paeth over pixels of `N` bytes. A missing row above
/// counts as zeros, as the specification says: Paeth then predicts the
/// pixel to the left (Sub) and Average half of it.
///
/// With a row above, the three rows are walked as zipped iterators,
/// so no bounds check or missing-row test is left inside the loop.
/// Average has its loop in two shapes that walk the same pixels: the
/// rows above and to decode read as chunks, or as windows stepped a
/// pixel at a time. Which one the compiler turns into vector code
/// differs with the pixel size, so each size takes the shape that
/// measured shorter (rustc 1.100, x86-64). Each loop is its own
/// function, cut to whole pixels inside it, so that its caller does not
/// change what it compiles to.
fn unfilter_lanes<const N: usize>(filter: u8, source: &[u8], previous: &[u8], current: &mut [u8]) {
    let whole = (current.len() / N) * N;
    current[whole..].copy_from_slice(&source[whole..]);
    if previous.len() < whole {
        if filter == 4 {
            return unfilter_sub::<N>(source, current);
        }
        let mut left = [0u8; N];
        let pixels = current[..whole]
            .chunks_exact_mut(N)
            .zip(source[..whole].chunks_exact(N));
        for (target, bytes) in pixels {
            let mut pixel = [0u8; N];
            for lane in 0..N {
                pixel[lane] = bytes[lane].wrapping_add(left[lane] / 2);
            }
            target.copy_from_slice(&pixel);
            left = pixel;
        }
        return;
    }
    if filter == 3 {
        if N == 4 || N == 8 {
            average_stepped::<N>(source, previous, current);
        } else {
            average_chunked::<N>(source, previous, current);
        }
    } else if !PAETH_WIDE || N == 2 {
        paeth_bytes::<N>(source, previous, current);
    } else {
        paeth_wide_chunked::<N>(source, previous, current);
    }
}

#[inline(always)]
fn average_pixel<const N: usize>(
    left: &mut [u8; N],
    bytes: &[u8],
    above: &[u8],
    target: &mut [u8],
) {
    let mut pixel = [0u8; N];
    for lane in 0..N {
        let mean = (u16::from(left[lane]) + u16::from(above[lane])) / 2;
        pixel[lane] = bytes[lane].wrapping_add(mean as u8);
    }
    target.copy_from_slice(&pixel);
    *left = pixel;
}

#[inline(never)]
fn average_chunked<const N: usize>(source: &[u8], previous: &[u8], current: &mut [u8]) {
    let whole = (current.len() / N) * N;
    let (source, previous, current) = (&source[..whole], &previous[..whole], &mut current[..whole]);
    let mut left = [0u8; N];
    let rows = source.chunks_exact(N).zip(previous.chunks_exact(N));
    for (target, (bytes, above)) in current.chunks_exact_mut(N).zip(rows) {
        average_pixel(&mut left, bytes, above, target);
    }
}

#[inline(never)]
fn average_stepped<const N: usize>(source: &[u8], previous: &[u8], current: &mut [u8]) {
    let whole = (current.len() / N) * N;
    let (source, previous, current) = (&source[..whole], &previous[..whole], &mut current[..whole]);
    let mut left = [0u8; N];
    let rows = source
        .windows(N)
        .step_by(N)
        .zip(previous.windows(N).step_by(N));
    for (target, (bytes, above)) in current.chunks_exact_mut(N).zip(rows) {
        average_pixel(&mut left, bytes, above, target);
    }
}

/// Whether Paeth keeps its neighbours as sixteen-bit lanes. On x86-64
/// that form becomes vector code at four and eight bytes a pixel and
/// is shorter at the other sizes, except two bytes, where it timed
/// slower. Elsewhere the byte form stays: the wide form timed 1.6 times
/// slower on Apple silicon (2026-09-27).
const PAETH_WIDE: bool = cfg!(target_arch = "x86_64");

/// One Paeth pixel with the pixel to the left and the one above it
/// kept widened from one pixel to the next, so the widening is off the
/// chain.
#[inline(always)]
fn paeth_wide_pixel<const N: usize>(
    left: &mut [i16; N],
    above_left: &mut [i16; N],
    bytes: &[u8],
    above: &[u8],
    target: &mut [u8],
) {
    let mut up = [0i16; N];
    let mut pixel = [0u8; N];
    for lane in 0..N {
        up[lane] = i16::from(above[lane]);
        let predicted = paeth_wide(left[lane], up[lane], above_left[lane]);
        pixel[lane] = bytes[lane].wrapping_add(predicted);
    }
    target.copy_from_slice(&pixel);
    for lane in 0..N {
        left[lane] = i16::from(pixel[lane]);
    }
    *above_left = up;
}

#[inline(never)]
fn paeth_wide_chunked<const N: usize>(source: &[u8], previous: &[u8], current: &mut [u8]) {
    let whole = (current.len() / N) * N;
    let (source, previous, current) = (&source[..whole], &previous[..whole], &mut current[..whole]);
    let mut left = [0i16; N];
    let mut above_left = [0i16; N];
    let rows = source.chunks_exact(N).zip(previous.chunks_exact(N));
    for (target, (bytes, above)) in current.chunks_exact_mut(N).zip(rows) {
        paeth_wide_pixel(&mut left, &mut above_left, bytes, above, target);
    }
}

/// Paeth a byte at a time, each lane its own chain.
#[inline(never)]
fn paeth_bytes<const N: usize>(source: &[u8], previous: &[u8], current: &mut [u8]) {
    let whole = (current.len() / N) * N;
    let (source, previous, current) = (&source[..whole], &previous[..whole], &mut current[..whole]);
    let mut left = [0u8; N];
    let mut above_left = [0u8; N];
    let rows = source.chunks_exact(N).zip(previous.chunks_exact(N));
    for (target, (bytes, above)) in current.chunks_exact_mut(N).zip(rows) {
        let mut up = [0u8; N];
        up.copy_from_slice(above);
        let mut pixel = [0u8; N];
        for lane in 0..N {
            let predicted = paeth(left[lane], up[lane], above_left[lane]);
            pixel[lane] = bytes[lane].wrapping_add(predicted);
        }
        target.copy_from_slice(&pixel);
        left = pixel;
        above_left = up;
    }
}

/// `paeth` over samples already widened to sixteen bits.
#[inline(always)]
fn paeth_wide(left: i16, up: i16, up_left: i16) -> u8 {
    let threshold = up_left * 3 - (left + up);
    let low = left.min(up);
    let high = left.max(up);
    let first = if high <= threshold { low } else { up_left };
    let second = if threshold <= low { high } else { first };
    second as u8
}

fn paeth(left: u8, up: u8, up_left: u8) -> u8 {
    // stb_image's formulation of the predictor: the same choice as the
    // specification's, written as a threshold against three times the
    // corner and two selects, which the compiler makes branch-free (a
    // noisy row mispredicts the textbook form once per pixel).
    paeth_wide(i16::from(left), i16::from(up), i16::from(up_left))
}

/// The hub color type the file's pixels become.
pub(super) fn output_color(header: &Header, transparency: &[u8]) -> ColorType {
    let keyed = !transparency.is_empty();
    match header.color {
        0 => {
            if keyed {
                ColorType::GrayAlpha
            } else {
                ColorType::Gray
            }
        }
        2 => {
            if keyed {
                ColorType::Rgba
            } else {
                ColorType::Rgb
            }
        }
        3 => {
            if keyed {
                ColorType::Rgba
            } else {
                ColorType::Rgb
            }
        }
        4 => ColorType::GrayAlpha,
        _ => ColorType::Rgba,
    }
}

fn row_mut(image: &mut Image, y: u32) -> &mut [u8] {
    let stride = image.stride();
    let start = y as usize * stride;
    &mut image.pixels[start..start + stride]
}

/// Turns one unfiltered file row of `width` pixels into hub pixels.
fn expand_row(
    header: &Header,
    source: &[u8],
    width: u32,
    palette: &[[u8; 3]],
    transparency: &[u8],
    target: &mut [u8],
) {
    let channels = target.len() / width as usize;
    match header.color {
        3 => {
            for x in 0..width as usize {
                let index = sample_bits(source, x, header.depth) as usize;
                let rgb = palette.get(index).copied().unwrap_or([0, 0, 0]);
                let cell = &mut target[x * channels..(x + 1) * channels];
                cell[..3].copy_from_slice(&rgb);
                if channels == 4 {
                    cell[3] = transparency.get(index).copied().unwrap_or(255);
                }
            }
        }
        0 => {
            let key = key_value(transparency, 0);
            for x in 0..width as usize {
                let raw = sample_bits(source, x, header.depth);
                let cell = &mut target[x * channels..(x + 1) * channels];
                cell[0] = scale_to_byte(raw, header.depth);
                if channels == 2 {
                    cell[1] = if Some(raw) == key { 0 } else { 255 };
                }
            }
        }
        2 => {
            let keys = [
                key_value(transparency, 0),
                key_value(transparency, 2),
                key_value(transparency, 4),
            ];
            for x in 0..width as usize {
                let cell = &mut target[x * channels..(x + 1) * channels];
                let mut raw = [0u16; 3];
                for (channel, value) in raw.iter_mut().enumerate() {
                    *value = sample_bits(source, x * 3 + channel, header.depth);
                    cell[channel] = scale_to_byte(*value, header.depth);
                }
                if channels == 4 {
                    let is_key = keys[0] == Some(raw[0])
                        && keys[1] == Some(raw[1])
                        && keys[2] == Some(raw[2]);
                    cell[3] = if is_key { 0 } else { 255 };
                }
            }
        }
        4 => {
            for x in 0..width as usize {
                let cell = &mut target[x * 2..(x + 1) * 2];
                cell[0] = scale_to_byte(sample_bits(source, x * 2, header.depth), header.depth);
                cell[1] = scale_to_byte(sample_bits(source, x * 2 + 1, header.depth), header.depth);
            }
        }
        _ => {
            for x in 0..width as usize {
                let cell = &mut target[x * 4..(x + 1) * 4];
                for (channel, value) in cell.iter_mut().enumerate() {
                    *value = scale_to_byte(
                        sample_bits(source, x * 4 + channel, header.depth),
                        header.depth,
                    );
                }
            }
        }
    }
}

/// The `index`th sample of a row at the file's bit depth.
fn sample_bits(row: &[u8], index: usize, depth: u8) -> u16 {
    match depth {
        8 => u16::from(row[index]),
        16 => u16::from_be_bytes([row[index * 2], row[index * 2 + 1]]),
        1 | 2 | 4 => {
            let per_byte = 8 / depth as usize;
            let byte = row[index / per_byte];
            let shift = 8 - depth as usize * (index % per_byte + 1);
            u16::from((byte >> shift) & ((1u8 << depth) - 1))
        }
        _ => 0,
    }
}

fn scale_to_byte(sample: u16, depth: u8) -> u8 {
    match depth {
        1 => (sample as u8) * 255,
        2 => (sample as u8) * 85,
        4 => (sample as u8) * 17,
        8 => sample as u8,
        _ => (sample >> 8) as u8,
    }
}

/// A tRNS key sample at `offset` (big-endian 16-bit), if present.
fn key_value(transparency: &[u8], offset: usize) -> Option<u16> {
    if transparency.len() >= offset + 2 {
        Some(u16::from_be_bytes([
            transparency[offset],
            transparency[offset + 1],
        ]))
    } else {
        None
    }
}

// ---- Adam7 ----

const PASS_START_X: [u32; 7] = [0, 4, 0, 2, 0, 1, 0];
const PASS_START_Y: [u32; 7] = [0, 0, 4, 0, 2, 0, 1];
const PASS_STEP_X: [u32; 7] = [8, 8, 4, 4, 2, 2, 1];
const PASS_STEP_Y: [u32; 7] = [8, 8, 8, 4, 4, 2, 2];

fn pass_size(header: &Header, pass: usize) -> (u32, u32) {
    let w = (header.width + PASS_STEP_X[pass] - 1 - PASS_START_X[pass]) / PASS_STEP_X[pass];
    let h = (header.height + PASS_STEP_Y[pass] - 1 - PASS_START_Y[pass]) / PASS_STEP_Y[pass];
    (w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// Whether the image data inflates on a thread of its own, for a
        /// test that wants one answer whatever the image's size.
        pub(super) static THREADS: std::cell::Cell<Option<bool>> =
            const { std::cell::Cell::new(None) };
    }

    /// A reader that hands out a few bytes at a time, never the same
    /// count twice running.
    struct Dribble<'a> {
        bytes: &'a [u8],
        step: usize,
    }

    impl Read for Dribble<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.step = self.step % 7919 + 613;
            let count = self.step.min(buffer.len()).min(self.bytes.len());
            buffer[..count].copy_from_slice(&self.bytes[..count]);
            self.bytes = &self.bytes[count..];
            Ok(count)
        }
    }

    /// The image and notes, or the error's text, with the inflater here
    /// or on a thread; rows go through a sink when `rows` is set.
    fn decode(bytes: &[u8], threads: bool, rows: bool) -> Result<(Vec<u8>, u32, u32), String> {
        THREADS.set(Some(threads));
        let mut reader = Dribble { bytes, step: 1 };
        let outcome = if rows {
            let mut sink = Collect::default();
            match read_png_rows(&mut reader, &mut sink) {
                Ok(_) => Ok(sink.image),
                Err(RowsError::Png(error)) => Err(error.0),
                Err(RowsError::Io(error)) => Err(error.to_string()),
            }
        } else {
            read_png_from(&mut reader)
                .map(|(image, _)| image)
                .map_err(|error| error.0)
        };
        THREADS.set(None);
        outcome.map(|image| (image.pixels, image.width, image.height))
    }

    fn both_ways(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), String> {
        let here = decode(bytes, false, false);
        assert_eq!(decode(bytes, true, false), here);
        let rows_here = decode(bytes, false, true);
        assert_eq!(decode(bytes, true, true), rows_here);
        here
    }

    #[test]
    fn the_inflating_thread_decodes_every_suite_file_as_this_thread_does() {
        let mut files = 0;
        for folder in ["png", "hostile"] {
            let path = format!("{}/tests/fixtures/{folder}", env!("CARGO_MANIFEST_DIR"));
            for entry in std::fs::read_dir(path).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_some_and(|extension| extension == "png") {
                    let _ = both_ways(&std::fs::read(&path).unwrap());
                    files += 1;
                }
            }
        }
        assert!(files > 100);
    }

    #[test]
    fn the_inflating_thread_reports_what_this_thread_reports() {
        // An image of several pieces of input and of output, its rows
        // unlike each other so that the stream is long.
        let (width, height) = (700u32, 600u32);
        let mut image = Image::new(width, height, ColorType::Rgb);
        let mut state = 7u32;
        for (index, byte) in image.pixels.iter_mut().enumerate() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (index / 5) as u8 ^ (state >> 25) as u8;
        }
        let mut png = Vec::new();
        crate::io::png::write_png(&image, &mut png).unwrap();
        assert!(png.len() > 3 * PIECE);
        let whole = both_ways(&png).unwrap();
        assert_eq!(whole.0, image.pixels);
        // Cut short anywhere: inside the header, a chunk, the trailer.
        for cut in [
            0,
            7,
            20,
            40,
            100,
            PIECE - 1,
            PIECE + 5,
            png.len() / 2,
            png.len() - 13,
            png.len() - 1,
        ] {
            assert!(both_ways(&png[..cut]).is_err());
        }
        // A byte changed anywhere: the chunk's CRC, or the data before it.
        for at in [
            36,
            60,
            5000,
            PIECE,
            2 * PIECE + 17,
            png.len() - 30,
            png.len() - 14,
            png.len() - 6,
        ] {
            let mut damaged = png.clone();
            damaged[at] ^= 0x40;
            assert!(both_ways(&damaged).is_err());
        }
        // The same image data in a file that says it is one row shorter,
        // and one row taller.
        for rows in [height - 1, height + 1] {
            let mut resized = png.clone();
            resized[20..24].copy_from_slice(&rows.to_be_bytes());
            let crc = crc32_update(0, &resized[12..29]);
            resized[29..33].copy_from_slice(&crc.to_be_bytes());
            assert!(both_ways(&resized).is_err());
        }
    }

    #[test]
    fn samples_unpack_at_every_depth() {
        assert_eq!(sample_bits(&[0b1010_0000], 0, 1), 1);
        assert_eq!(sample_bits(&[0b1010_0000], 1, 1), 0);
        assert_eq!(sample_bits(&[0b1110_0100], 1, 2), 2);
        assert_eq!(sample_bits(&[0xAB], 1, 4), 0xB);
        assert_eq!(sample_bits(&[0x12, 0x34], 0, 16), 0x1234);
        assert_eq!(scale_to_byte(3, 2), 255);
        assert_eq!(scale_to_byte(0x1234, 16), 0x12);
    }

    #[test]
    fn paeth_picks_the_nearest_predictor() {
        assert_eq!(paeth(10, 20, 10), 20);
        assert_eq!(paeth(10, 20, 20), 10);
        assert_eq!(paeth(0, 0, 0), 0);
    }

    /// The specification's predictor, byte by byte.
    fn reference_unfilter(filter: u8, source: &[u8], previous: &[u8], unit: usize) -> Vec<u8> {
        let mut row = vec![0u8; source.len()];
        for index in 0..source.len() {
            let left = if index >= unit { row[index - unit] } else { 0 };
            let up = previous.get(index).copied().unwrap_or(0);
            let up_left = if index >= unit {
                previous.get(index - unit).copied().unwrap_or(0)
            } else {
                0
            };
            let predicted = match filter {
                0 => 0,
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                _ => {
                    let estimate = i32::from(left) + i32::from(up) - i32::from(up_left);
                    let from_left = (estimate - i32::from(left)).abs();
                    let from_up = (estimate - i32::from(up)).abs();
                    let from_corner = (estimate - i32::from(up_left)).abs();
                    if from_left <= from_up && from_left <= from_corner {
                        left
                    } else if from_up <= from_corner {
                        up
                    } else {
                        up_left
                    }
                }
            };
            row[index] = source[index].wrapping_add(predicted);
        }
        row
    }

    /// Every filter at every pixel size, on a first row (nothing above)
    /// and on a later one, at lengths that leave the vector paths a
    /// remainder, against the specification's byte-by-byte form.
    #[test]
    fn unfilter_matches_the_specification_at_every_pixel_size() {
        let mut state = 0x2545_F491u32;
        let mut noise = |length: usize| -> Vec<u8> {
            let mut bytes = Vec::with_capacity(length);
            for _ in 0..length {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                // Small steps as well as wild ones, so every Paeth
                // branch is taken.
                let byte = (state >> 24) as u8;
                bytes.push(if state & 0x300 == 0 { byte } else { byte & 7 });
            }
            bytes
        };
        for unit in [1usize, 2, 3, 4, 6, 8] {
            for pixels in [1usize, 2, 3, 5, 16, 17, 67] {
                let length = unit * pixels;
                let source = noise(length);
                let above = noise(length);
                for filter in 0..=4u8 {
                    for previous in [&[][..], &above[..]] {
                        let mut current = vec![0xAAu8; length];
                        unfilter_row(filter, &source, previous, unit, &mut current).unwrap();
                        let expected = reference_unfilter(filter, &source, previous, unit);
                        assert_eq!(
                            current,
                            expected,
                            "filter {filter}, unit {unit}, {pixels} pixels, above {}",
                            previous.len()
                        );
                    }
                }
            }
        }
        let mut current = [0u8; 4];
        // Every form of every loop at every size, whichever this
        // target and size take.
        fn both_forms<const N: usize>(source: &[u8], above: &[u8]) {
            let expected = reference_unfilter(4, source, above, N);
            let mut wide = vec![0u8; source.len()];
            paeth_wide_chunked::<N>(source, above, &mut wide);
            assert_eq!(wide, expected, "wide form, unit {N}");
            let mut bytes = vec![0u8; source.len()];
            paeth_bytes::<N>(source, above, &mut bytes);
            assert_eq!(bytes, expected, "byte form, unit {N}");
            average_chunked::<N>(source, above, &mut bytes);
            let expected = reference_unfilter(3, source, above, N);
            assert_eq!(bytes, expected, "average, unit {N}");
            average_stepped::<N>(source, above, &mut bytes);
            assert_eq!(bytes, expected, "average stepped, unit {N}");
        }
        for pixels in [1usize, 2, 9, 40] {
            let source = noise(pixels * 24);
            let above = noise(pixels * 24);
            both_forms::<1>(&source, &above);
            both_forms::<2>(&source, &above);
            both_forms::<3>(&source, &above);
            both_forms::<4>(&source, &above);
            both_forms::<6>(&source, &above);
            both_forms::<8>(&source, &above);
        }
        assert!(unfilter_row(5, &[0; 4], &[], 1, &mut current).is_err());
    }
}
