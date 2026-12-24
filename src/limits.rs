//! Limits on what a hostile file can make a conversion do: how deep it
//! nests, how much it expands, and how large a count or picture it may
//! declare. Every reader takes its guards from here, so one constant
//! decides each limit and every refusal reads the same.
//!
//! The guards hold no global state. A reader keeps a `Depth` or a
//! `Budget` in its own struct, which lives as long as one conversion.

use std::fmt;
use std::io;

/// The deepest nesting a reader follows: arrays in arrays, tables in
/// table cells, block quotes in block quotes. The browser build's stack
/// held about 2,000 levels of the worst parser measured, so this keeps a
/// wide margin; no real document nests anywhere near it.
pub const NESTING: u32 = 256;

/// The stack a conversion runs on (its own thread, and each hop's and
/// batch worker's): what Linux and macOS give the main thread. Windows
/// gives 1 MiB, too little for `NESTING` levels of the debug build.
pub const STACK: usize = 8 << 20;

/// The most bytes a conversion may decode, expand or hold for one input:
/// the hub's guard against a header or a compressed stream that asks for
/// more memory than any real file needs (2 GiB).
pub const BUDGET: u64 = 1 << 31;

/// The longest side of a picture: a row is allocated whole, often twice,
/// before any pixel arrives, so a side is capped beside the total.
/// libpng's default is under a million; no camera or scanner comes near.
pub const SIDE: u32 = 1 << 20;

/// The empty cells a reader may invent to fill out one document's tables
/// (short rows padded, spans covered): cmark-gfm's cap on table
/// autocompletion, so a ragged table cannot grow quadratically.
pub const FILLER_CELLS: u64 = 0x80000;

/// The bytes that showing one part of a document again and again may read
/// or write beyond the first time (a picture put into HTML at each
/// showing, a diagram's text): a hundred bytes can name a part that is
/// megabytes.
pub const SHOWN_AGAIN: u64 = 64 << 20;

/// How deep EBML master elements may nest in what a Matroska reader
/// holds whole. The specification's recursive elements (nested
/// SimpleTags, chapter atoms) stay under ten levels in real files.
pub const EBML_NESTING: u32 = 32;

/// The most bytes of one EBML master element a Matroska reader holds
/// whole (track descriptions, tags, chapters, the seek index): they are
/// kilobytes in real files. Attachments have their own, larger cap
/// (`audio::metadata::MAX_BYTES`).
pub const EBML_HELD: u64 = 64 << 20;

/// The most Ogg logical streams open at once (a multiplexed file holds
/// a handful), and the most links of a chained file.
pub const OGG_STREAMS: usize = 64;

/// The most bytes of one Ogg packet a reader reassembles from pages:
/// packets are frames, and headers with cover art stay well under this.
pub const OGG_PACKET: u64 = 256 << 20;

/// The most bytes of a file read a slice at a time that are held at
/// once (`media::stream::slices::Window`): what one step of a demuxer
/// may ask for, which is one packet (`MAX_PACKET_BYTES`) or one held
/// element (`EBML_HELD`), and the slice read ahead behind it.
pub const SLICE_WINDOW: u64 = 320 << 20;

/// The work one vector drawing may take, in pixels painted (or what
/// costs as much): this much whatever its size, and as much again for
/// every pixel of its canvas. A thousand full layers over a megapixel
/// fit. A canvas as large as the file itself asks for brings no more than
/// the last; one of a size given for it does. Counted, not timed, so a
/// file is refused on every machine or on none.
pub const DRAW_WORK: u64 = 3 << 29;
pub const DRAW_WORK_PER_PIXEL: u64 = 64;
pub const DRAW_WORK_MOST: u64 = 3 << 30;

/// The floats a drawing's nested layers, running filters and kept filter
/// results may hold (224 MB).
pub const DRAW_HELD: usize = 56 << 20;

/// The floats of it one filter may (80 MB), half of that for one inside
/// it, and so on: a larger one is worked out some rows at a time, or at a
/// lower resolution.
pub const DRAW_FILTER: usize = 20 << 20;

/// The work building a drawing's display list may take beyond going once
/// over the file: elements drawn again (`use`, clips, masks, patterns),
/// and the bytes of path data and text read again for them.
pub const DRAW_BUILD: u64 = 48 << 20;

/// The most elements of a drawing read into a tree (each takes about a
/// kilobyte by the time it is drawn).
pub const DRAW_ELEMENTS: usize = 250_000;

/// The most things a page of a document may paint, and so be held to be
/// drawn (each takes a few hundred bytes). The busiest maps seen have a
/// quarter of a million.
pub const DRAW_ITEMS: u64 = 1_500_000;

/// The most points one shape's outline may have, its curves flattened
/// and its dashes cut.
pub const DRAW_POINTS: usize = 1_500_000;

/// The pixels of all the raster pictures a drawing embeds (200 MB of
/// them: the largest photo of a 48 megapixel camera fits), and of the
/// smaller copies made of those drawn small.
pub const DRAW_PICTURES: u64 = 50_000_000;
pub const DRAW_COPIES: u64 = DRAW_PICTURES / 4;

/// The pixels a drawing's pattern tiles may hold: this many, and as many
/// again for every pixel of the canvas.
pub const DRAW_TILES: u64 = 1 << 22;
pub const DRAW_TILES_PER_PIXEL: u64 = 2;

/// The work the scans of one progressive JPEG (or of one with a scan per
/// component) may take together, in blocks gone over; a refinement's
/// count for more, and so do blocks read past the end of a scan's data.
/// A scan of ten bytes can cover the largest image, so without this a
/// megabyte of them would run for hours. An encoder writes about ten
/// scans, and the largest image a reader takes (2^24 blocks) has room
/// for 128 plain ones.
pub const JPEG_SCANS: u64 = 1 << 31;
/// The most bytes a SQLite database's schema (the names and the SQL of
/// its tables) may take: it is held whole. Real ones are kilobytes.
pub const SQLITE_SCHEMA: u64 = 64 << 20;

/// The most bytes of subtitle cues held at once: a file put into a video
/// (its cues are sorted by time), one in UTF-16, the cues a page adds. A
/// film's are a tenth of a megabyte.
pub const SUBTITLES_HELD: u64 = 256 << 20;

/// The bytes that cues shown at the same time as others may add to an
/// MP4's text track, whose samples each hold all that is shown at once:
/// past them a cue is cut short where the next one starts.
pub const SUBTITLES_REPEATED: u64 = 64 << 20;

/// The most pixels a picture is traced at: a larger one is held at a
/// half, a third and so on of its size (its paths keep the whole one's).
pub const TRACE_PIXELS: u64 = 1 << 24;

/// The most pixels an animation's canvas may have. A canvas is held whole,
/// two or three times over, where a still image streams in rows, so it is
/// kept under the size a picture may have (11,585 pixels square).
pub const CANVAS: u64 = 1 << 27;

/// The pixels an animation's frames may cover in all, cleared, drawn and
/// compared: this many, and as many again for every byte of the file read
/// as the best compression gives. A frame of a few bytes can name the whole
/// canvas, so a small file of thousands of them could ask for hours of work.
pub const FRAME_PIXELS: u64 = 1 << 32;
pub const FRAME_PIXELS_PER_BYTE: u64 = 4096;

/// Why a guard refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitError {
    /// Nesting passed `NESTING`.
    TooDeep,
    /// Decoded or expanded data passed its budget.
    OverBudget,
    /// A count, size or picture from the file is too large to hold.
    TooLarge,
}

impl LimitError {
    pub fn message(self) -> &'static str {
        match self {
            LimitError::TooDeep => "nested more than 256 levels deep",
            LimitError::OverBudget => "expands past the 2 GiB limit",
            LimitError::TooLarge => "declares a size too large to hold",
        }
    }
}

impl fmt::Display for LimitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for LimitError {}

impl From<LimitError> for io::Error {
    fn from(error: LimitError) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, error)
    }
}

/// A nesting counter: `enter` where a container opens, `leave` where it
/// closes. A reader that skips what lies past the limit, instead of
/// failing, must still pair every successful `enter` with a `leave`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Depth(u32);

impl Depth {
    pub fn enter(&mut self) -> Result<(), LimitError> {
        if self.0 >= NESTING {
            return Err(LimitError::TooDeep);
        }
        self.0 += 1;
        Ok(())
    }

    pub fn leave(&mut self) {
        self.0 = self.0.saturating_sub(1);
    }

    pub fn level(&self) -> u32 {
        self.0
    }
}

/// What is left to spend of a cap on decoded or produced units (bytes,
/// unless the owner says otherwise).
#[derive(Debug, Clone, Copy)]
pub struct Budget(u64);

impl Default for Budget {
    fn default() -> Budget {
        Budget(BUDGET)
    }
}

impl Budget {
    pub fn new(units: u64) -> Budget {
        Budget(units)
    }

    /// Spends `units`, or fails and spends nothing.
    pub fn take(&mut self, units: u64) -> Result<(), LimitError> {
        self.0 = self.0.checked_sub(units).ok_or(LimitError::OverBudget)?;
        Ok(())
    }

    pub fn left(&self) -> u64 {
        self.0
    }
}

/// A count read from a file, cut to `max` (counts past what the format
/// allows are damage, not intent).
pub fn clamp(count: u64, max: usize) -> usize {
    usize::try_from(count).map_or(max, |count| count.min(max))
}

/// A count written in a file as decimal text, cut to `max`; `None` when
/// the text is not a count.
pub fn count(text: &str, max: usize) -> Option<usize> {
    text.trim()
        .parse::<u64>()
        .ok()
        .map(|count| clamp(count, max))
}

/// `count` items of `each` bytes as one allocation's length, when that
/// fits the budget and this machine's `usize` (32 bits in the browser).
pub fn bytes(count: u64, each: u64) -> Result<usize, LimitError> {
    count
        .checked_mul(each)
        .filter(|total| *total <= BUDGET)
        .and_then(|total| usize::try_from(total).ok())
        .ok_or(LimitError::TooLarge)
}

/// A picture's size, checked once so no reader multiplies by hand: no
/// side is zero or past `SIDE`, a row and the whole image fit the budget
/// and `usize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dimensions {
    pub width: u32,
    pub height: u32,
    row: usize,
    total: usize,
}

impl Dimensions {
    /// A picture of `bits` bits per pixel (all channels and samples); a
    /// row is padded to whole bytes.
    pub fn new(width: u32, height: u32, bits: u64) -> Result<Dimensions, LimitError> {
        if width == 0 || height == 0 || bits == 0 || width.max(height) > SIDE {
            return Err(LimitError::TooLarge);
        }
        let row = u64::from(width)
            .checked_mul(bits)
            .map(|bits| bits.div_ceil(8))
            .ok_or(LimitError::TooLarge)?;
        Ok(Dimensions {
            width,
            height,
            row: bytes(row, 1)?,
            total: bytes(row, u64::from(height))?,
        })
    }

    /// The bytes of one row.
    pub fn row_bytes(&self) -> usize {
        self.row
    }

    /// The bytes of every row.
    pub fn total_bytes(&self) -> usize {
        self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_refuses_past_the_limit_and_recovers_on_leave() {
        let mut depth = Depth::default();
        for _ in 0..NESTING {
            depth.enter().unwrap();
        }
        assert_eq!(depth.enter(), Err(LimitError::TooDeep));
        depth.leave();
        assert!(depth.enter().is_ok());
        assert_eq!(depth.level(), NESTING);
    }

    #[test]
    fn budget_spends_until_empty() {
        let mut budget = Budget::new(10);
        budget.take(6).unwrap();
        assert_eq!(budget.take(5), Err(LimitError::OverBudget));
        assert_eq!(budget.left(), 4);
        budget.take(4).unwrap();
        assert_eq!(Budget::default().left(), BUDGET);
    }

    #[test]
    fn counts_clamp_and_sizes_check() {
        assert_eq!(clamp(5, 3), 3);
        assert_eq!(clamp(u64::MAX, 63), 63);
        assert_eq!(clamp(2, 3), 2);
        assert_eq!(count(" 4294967295", 63), Some(63));
        assert_eq!(count("7", 63), Some(7));
        assert_eq!(count("-1", 63), None);
        assert_eq!(bytes(1 << 20, 8), Ok(8 << 20));
        assert_eq!(bytes(u64::MAX, 2), Err(LimitError::TooLarge));
        assert_eq!(bytes(BUDGET, 2), Err(LimitError::TooLarge));
    }

    #[test]
    fn dimensions_count_real_sample_bytes() {
        let rgba16 = Dimensions::new(100, 10, 64).unwrap();
        assert_eq!(rgba16.row_bytes(), 800);
        assert_eq!(rgba16.total_bytes(), 8000);
        let bilevel = Dimensions::new(9, 2, 1).unwrap();
        assert_eq!(bilevel.row_bytes(), 2);
        // 69 bytes of PNG declared 2^29 by 1 at 16-bit RGBA: 4 GiB a row.
        assert!(Dimensions::new(1 << 29, 1, 64).is_err());
        assert!(Dimensions::new(0, 5, 8).is_err());
        assert!(Dimensions::new(u32::MAX, u32::MAX, 32).is_err());
        // 16 bytes of PBM declared 1 by 2,000,000,000.
        assert!(Dimensions::new(1, 2_000_000_000, 1).is_err());
    }
}
