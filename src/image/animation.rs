//! Animations: pictures shown one after another on one canvas, read and
//! written a frame at a time so that no animation is held whole.
//!
//! A reader (`FrameSource`) hands out each frame composed: the whole canvas
//! as RGBA, as a player would show it, with how long it is shown and which
//! part of it changed. How the file cut the frame, blended it over the last
//! one and disposed of it stays inside the reader (`Canvas`). A writer
//! (`FrameSink`) takes such frames and works out for itself the smallest
//! rectangle to store and what is done with it afterwards (`Planner`).
//! GIF, APNG and WebP all meet here, so any of them turns into any other,
//! and an editor can sit between a source and a sink.

use std::io;

use crate::io::png::RowsError;
use crate::limits::{self, LimitError};

/// How long a frame is shown, in seconds as the file writes it: a fraction,
/// hundredths in a GIF, thousandths in a WebP, any in an APNG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delay {
    pub numerator: u32,
    /// Never zero.
    pub denominator: u32,
}

impl Delay {
    pub const ZERO: Delay = Delay {
        numerator: 0,
        denominator: 100,
    };

    /// `numerator / denominator` seconds; a denominator of zero is 100, as
    /// the APNG specification has it.
    pub fn new(numerator: u32, denominator: u32) -> Delay {
        Delay {
            numerator,
            denominator: if denominator == 0 { 100 } else { denominator },
        }
    }

    pub fn from_hundredths(count: u32) -> Delay {
        Delay::new(count, 100)
    }

    pub fn from_milliseconds(count: u32) -> Delay {
        Delay::new(count, 1000)
    }

    /// The two one after the other: exact where a fraction of 32 bits can
    /// be, else to the microsecond.
    pub fn plus(self, other: Delay) -> Delay {
        let below = u64::from(self.denominator);
        let other_below = u64::from(other.denominator);
        let (mut one, mut rest) = (below, other_below);
        while rest != 0 {
            (one, rest) = (rest, one % rest);
        }
        let common = below / one.max(1) * other_below;
        let above = u64::from(self.numerator) * (common / below.max(1))
            + u64::from(other.numerator) * (common / other_below.max(1));
        if let (Ok(numerator), Ok(denominator)) = (u32::try_from(above), u32::try_from(common)) {
            return Delay::new(numerator, denominator);
        }
        let seconds = (self.milliseconds() + other.milliseconds()) / 1000.0;
        for denominator in [1_000_000, 1000] {
            let numerator = (seconds * f64::from(denominator)).round();
            if numerator <= f64::from(u32::MAX) {
                return Delay::new(numerator as u32, denominator);
            }
        }
        Delay::new(seconds.round() as u32, 1)
    }

    /// The delay the file states, in milliseconds.
    pub fn milliseconds(self) -> f64 {
        f64::from(self.numerator) * 1000.0 / f64::from(self.denominator)
    }

    /// The delay browsers show it for, in milliseconds: one of 10 ms or less
    /// is shown for 100. The readers never apply this: they say what the
    /// file says.
    pub fn shown_milliseconds(self) -> f64 {
        let stated = self.milliseconds();
        if stated <= 10.0 { 100.0 } else { stated }
    }
}

/// Delays in the whole units of a format, rounded so that the frames end
/// when they should: what one frame is rounded by, the next makes up.
#[derive(Debug)]
pub(crate) struct Clock {
    units_a_second: f64,
    /// The fewest units a delay that browsers would show as stated may be
    /// rounded to: fewer, and they would show it for 100 ms.
    least: u32,
    most: u32,
    behind: f64,
    /// Whether any delay came out other than stated.
    pub(crate) is_rounded: bool,
}

impl Clock {
    pub(crate) fn new(units_a_second: u32, most: u32) -> Clock {
        Clock {
            units_a_second: f64::from(units_a_second),
            least: units_a_second / 100 + 1,
            most,
            behind: 0.0,
            is_rounded: false,
        }
    }

    pub(crate) fn units(&mut self, delay: Delay) -> u32 {
        let stated =
            f64::from(delay.numerator) * self.units_a_second / f64::from(delay.denominator);
        let is_shown_as_stated = delay.milliseconds() > 10.0;
        let wanted = if is_shown_as_stated {
            stated + self.behind
        } else {
            stated
        };
        let least = if is_shown_as_stated { self.least } else { 0 };
        let units = (wanted.round().max(0.0) as u32).clamp(least, self.most);
        if is_shown_as_stated {
            // A delay held at the least or the most is not made up for.
            self.behind = (wanted - f64::from(units)).clamp(-0.5, 0.5);
        }
        self.is_rounded |= (f64::from(units) - stated).abs() > 1e-6;
        units
    }
}

/// A part of the canvas, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn whole(width: u32, height: u32) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width,
            height,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    pub fn area(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// The smallest rectangle around both; an empty one adds nothing.
    pub fn union(self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Rect {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }

    /// The part of it on a canvas of `width` by `height`.
    pub fn clipped(self, width: u32, height: u32) -> Rect {
        let x = self.x.min(width);
        let y = self.y.min(height);
        let clipped = Rect {
            x,
            y,
            width: self.width.min(width - x),
            height: self.height.min(height - y),
        };
        if clipped.is_empty() {
            return Rect::default();
        }
        clipped
    }

    /// Whether it lies wholly on a canvas of `width` by `height`.
    pub fn fits(&self, width: u32, height: u32) -> bool {
        u64::from(self.x) + u64::from(self.width) <= u64::from(width)
            && u64::from(self.y) + u64::from(self.height) <= u64::from(height)
    }

    /// The items of a row that lie in it, and the rows it covers, of a
    /// canvas `width` pixels wide with `each` items a pixel.
    pub(crate) fn rows(
        self,
        width: u32,
        each: usize,
    ) -> impl Iterator<Item = std::ops::Range<usize>> {
        let stride = width as usize * each;
        let left = self.x as usize * each;
        let length = self.width as usize * each;
        (self.y as usize..self.y as usize + self.height as usize).map(move |y| {
            let start = y * stride + left;
            start..start + length
        })
    }
}

/// What is done with a frame's rectangle before the next frame is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Disposal {
    /// It stays.
    #[default]
    Keep,
    /// It becomes transparent.
    Background,
    /// What was there before the frame comes back.
    Previous,
}

/// What a file says of its animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub width: u32,
    pub height: u32,
    /// How many times the animation plays; 0 is without end.
    pub plays: u32,
    /// How many frames there are, when the file says so before them (an
    /// APNG does, a GIF does not).
    pub frames: Option<u32>,
}

/// One frame, composed.
#[derive(Debug, Clone, Copy)]
pub struct Frame<'a> {
    /// The whole canvas: RGBA, eight bits a channel, alpha not
    /// premultiplied, rows from the top with nothing between them.
    pub pixels: &'a [u8],
    pub delay: Delay,
    /// Outside this rectangle the canvas is what it was a frame ago.
    pub changed: Rect,
}

/// What a reader found that the frames do not say.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnimationNotes {
    /// Samples of 16 bits reduced to 8.
    pub sixteen_bit: bool,
    /// What the file holds beside its frames, by name, left out.
    pub dropped: Vec<String>,
    /// What was wrong with the file and read past.
    pub oddities: Vec<Oddity>,
}

/// Something wrong with a file that its frames could be read past.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Oddity {
    /// A short name to tell it by: `no-trailer`, `trailing-data` or
    /// `short-image`.
    pub code: &'static str,
    pub message: &'static str,
}

impl AnimationNotes {
    pub(crate) fn drop_named(&mut self, name: &str) {
        if !self.dropped.iter().any(|dropped| dropped == name) {
            self.dropped.push(name.to_string());
        }
    }

    pub(crate) fn odd(&mut self, code: &'static str, message: &'static str) {
        let oddity = Oddity { code, message };
        if !self.oddities.contains(&oddity) {
            self.oddities.push(oddity);
        }
    }
}

/// An animation read a frame at a time.
pub trait FrameSource {
    fn info(&self) -> Info;

    /// The next frame, composed; `None` after the last. Its pixels are the
    /// reader's own canvas, drawn on again by the next call (which the
    /// borrow rules out): copy them to keep them.
    ///
    /// An error is about what comes next: the frames already given were
    /// whole.
    fn next_frame(&mut self) -> Result<Option<Frame<'_>>, RowsError>;

    /// Passes over the next frame without decoding it and says how long it
    /// is shown; `None` after the last. The frames after it can no longer
    /// be composed, so once one is skipped the rest are too: this is for
    /// counting frames and adding up their time.
    fn skip_frame(&mut self) -> Result<Option<Delay>, RowsError>;

    /// What was found so far.
    fn notes(&self) -> &AnimationNotes;
}

/// Bytes a sink wants written over what it wrote earlier, for a value known
/// only at the end (an APNG's count of frames, a WebP's size).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub offset: u64,
    pub bytes: Vec<u8>,
}

/// An animation written a frame at a time.
pub trait FrameSink {
    /// Shows a frame to the sink before the first `frame`, for a GIF: its
    /// colours count towards one palette for the whole animation. Once any
    /// frame is observed every frame is set in that palette, so all of them
    /// (or a sample) should be. The other formats keep every colour and
    /// ignore it. `pixels` is a canvas as in `Frame`.
    fn observe(&mut self, _pixels: &[u8]) -> io::Result<()> {
        Ok(())
    }

    /// Takes the next frame: a canvas of the size the sink was made for.
    fn frame(&mut self, frame: &Frame<'_>) -> io::Result<()>;

    /// Writes what is held of the last frame and ends the file.
    fn finish(&mut self) -> io::Result<Option<Patch>>;

    /// What the format could not hold of the frames, in words.
    fn losses(&self) -> Vec<String>;
}

pub(crate) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

/// Whether a canvas of this size may be held.
pub(crate) fn canvas_fits(width: u32, height: u32) -> bool {
    canvas_fits_in(width, height, limits::CANVAS)
}

/// Whether it may be held when at most `most` pixels are.
fn canvas_fits_in(width: u32, height: u32, most: u64) -> bool {
    width > 0
        && height > 0
        && width.max(height) <= limits::SIDE
        && u64::from(width) * u64::from(height) <= most.min(limits::CANVAS)
}

/// What a reader says of a canvas past the pixels it may have: refused
/// before room is made for any. `converters::frames` knows it by these words.
pub(crate) const TOO_LARGE: &str = "the animation has more pixels than may be held";

/// That a frame handed to a sink is a canvas of its size.
fn check_frame(frame: &Frame<'_>, width: u32, height: u32) -> io::Result<()> {
    if frame.pixels.len() as u64 != u64::from(width) * u64::from(height) * 4 {
        return Err(invalid("a frame must be width times height RGBA pixels"));
    }
    if !frame.changed.fits(width, height) {
        return Err(invalid("a frame's changed part lies outside its canvas"));
    }
    Ok(())
}

/// The canvas a reader composes frames on: disposes of the last frame's
/// rectangle, keeps what a frame that is taken back again covers, and
/// counts the pixels all of it touches.
pub(crate) struct Canvas {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pixels: Vec<u8>,
    /// What lay under the last frame, when it is to come back.
    saved: Vec<u8>,
    last: Rect,
    disposal: Disposal,
    is_first: bool,
    work: u64,
}

impl Canvas {
    /// A transparent canvas, of at most `most` pixels.
    pub(crate) fn new(width: u32, height: u32, most: u64) -> Result<Canvas, LimitError> {
        if !canvas_fits_in(width, height, most) {
            return Err(LimitError::TooLarge);
        }
        let bytes = limits::bytes(u64::from(width) * u64::from(height), 4)?;
        Ok(Canvas {
            width,
            height,
            pixels: vec![0; bytes],
            saved: Vec::new(),
            last: Rect::default(),
            disposal: Disposal::Keep,
            is_first: true,
            work: 0,
        })
    }

    pub(crate) fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Disposes of the last frame and makes ready for one that covers
    /// `rect` (on the canvas) and is itself disposed of as `disposal`;
    /// `bytes_read` is how much of the file was read so far. Returns the
    /// part of the canvas that changes.
    pub(crate) fn begin(
        &mut self,
        rect: Rect,
        disposal: Disposal,
        bytes_read: u64,
    ) -> Result<Rect, LimitError> {
        self.work += self.last.area() + 2 * rect.area();
        let most = limits::FRAME_PIXELS
            .saturating_add(bytes_read.saturating_mul(limits::FRAME_PIXELS_PER_BYTE));
        if self.work > most {
            return Err(LimitError::OverBudget);
        }
        let mut changed = rect;
        match self.disposal {
            Disposal::Keep => {}
            Disposal::Background => {
                for row in self.last.rows(self.width, 4) {
                    self.pixels[row].fill(0);
                }
                changed = changed.union(self.last);
            }
            Disposal::Previous => {
                let length = (self.last.width as usize * 4).max(1);
                let kept = self.saved.chunks_exact(length);
                for (row, kept) in self.last.rows(self.width, 4).zip(kept) {
                    self.pixels[row].copy_from_slice(kept);
                }
                changed = changed.union(self.last);
            }
        }
        if disposal == Disposal::Previous {
            self.saved.clear();
            for row in rect.rows(self.width, 4) {
                self.saved.extend_from_slice(&self.pixels[row]);
            }
        }
        self.last = rect;
        self.disposal = disposal;
        if self.is_first {
            self.is_first = false;
            changed = Rect::whole(self.width, self.height);
        }
        Ok(changed)
    }

    /// The pixels of canvas row `y` from column `x` on, `width` of them.
    pub(crate) fn span(&mut self, x: u32, y: u32, width: u32) -> &mut [u8] {
        let start = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels
            .get_mut(start..start + width as usize * 4)
            .unwrap_or_default()
    }
}

/// `source` over `under`, neither premultiplied, rounded to nearest.
pub(crate) fn over(source: [u8; 4], under: [u8; 4]) -> [u8; 4] {
    if source[3] == 255 || under[3] == 0 {
        return source;
    }
    if source[3] == 0 {
        return under;
    }
    let source_share = u32::from(source[3]) * 255;
    let under_share = (255 - u32::from(source[3])) * u32::from(under[3]);
    let total = source_share + under_share;
    let mix = |above: u8, below: u8| {
        ((u32::from(above) * source_share + u32::from(below) * under_share + total / 2) / total)
            as u8
    };
    [
        mix(source[0], under[0]),
        mix(source[1], under[1]),
        mix(source[2], under[2]),
        ((total + 127) / 255) as u8,
    ]
}

/// What a format can do with a frame, for the planner.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rules {
    /// A frame can make an opaque pixel transparent by drawing it (APNG and
    /// WebP, by not blending); in a GIF only disposal does.
    pub(crate) draws_transparent: bool,
    /// There is a disposal that brings back what was there.
    pub(crate) restores: bool,
    /// What a rectangle's left and top are multiples of.
    pub(crate) step: u32,
    /// Pixels are opaque or not there: half and more is opaque.
    pub(crate) binary_alpha: bool,
}

/// A frame as it is to be stored: draw the pixels of `rect` where `before`
/// and `after` differ, then dispose of `rect`.
pub(crate) struct Piece<'a> {
    pub(crate) rect: Rect,
    pub(crate) disposal: Disposal,
    pub(crate) delay: Delay,
    /// The canvases without and with the frame, a pixel a word (RGBA from
    /// its low byte up); a fully transparent pixel is zero.
    pub(crate) before: &'a [u32],
    pub(crate) after: &'a [u32],
    /// The canvas's width.
    pub(crate) width: u32,
    pub(crate) is_first: bool,
}

impl Piece<'_> {
    /// Each row of the rectangle, before and after.
    pub(crate) fn rows(&self) -> impl Iterator<Item = (&[u32], &[u32])> {
        self.rect
            .rows(self.width, 1)
            .map(|row| (&self.before[row.clone()], &self.after[row]))
    }
}

/// What takes the planner's pieces.
pub(crate) type Emit<'a> = dyn FnMut(&Piece<'_>) -> io::Result<()> + 'a;

struct Pending {
    rect: Rect,
    delay: Delay,
    is_first: bool,
}

/// Turns composed frames into the pieces a file stores. A frame waits for
/// the one after it, which decides how it is disposed of: kept, unless
/// clearing it or bringing back what it covered leaves fewer pixels to
/// draw. Two canvases are held: the one before the waiting frame and the
/// one after it.
pub(crate) struct Planner {
    width: u32,
    height: u32,
    rules: Rules,
    before: Vec<u32>,
    after: Vec<u32>,
    pending: Option<Pending>,
    is_partly_transparent: bool,
    /// Whether a frame the same as the one before it is left out, the one
    /// before shown for the time of both.
    pub(crate) merges: bool,
}

/// Where a set of pixels lies and how many they are.
#[derive(Clone, Copy)]
pub(crate) struct Extent {
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
    count: u64,
}

impl Extent {
    pub(crate) const NONE: Extent = Extent {
        left: u32::MAX,
        top: u32::MAX,
        right: 0,
        bottom: 0,
        count: 0,
    };

    #[inline]
    pub(crate) fn add(&mut self, x: u32, y: u32) {
        self.left = self.left.min(x);
        self.right = self.right.max(x + 1);
        self.top = self.top.min(y);
        self.bottom = self.bottom.max(y + 1);
        self.count += 1;
    }

    pub(crate) fn rect(&self) -> Rect {
        if self.count == 0 {
            return Rect::default();
        }
        Rect {
            x: self.left,
            y: self.top,
            width: self.right - self.left,
            height: self.bottom - self.top,
        }
    }

    /// A guess at what storing them takes, to compare disposals by: each
    /// pixel drawn, and a little for each one stepped over.
    fn cost(&self) -> u64 {
        self.count * 16 + self.rect().area()
    }
}

impl Planner {
    pub(crate) fn new(width: u32, height: u32, rules: Rules) -> io::Result<Planner> {
        if !canvas_fits(width, height) {
            return Err(LimitError::TooLarge.into());
        }
        let pixels = limits::bytes(u64::from(width) * u64::from(height), 1)?;
        Ok(Planner {
            width,
            height,
            rules,
            before: vec![0; pixels],
            after: vec![0; pixels],
            pending: None,
            is_partly_transparent: false,
            merges: false,
        })
    }

    /// Whether a frame had pixels between opaque and transparent.
    pub(crate) fn is_partly_transparent(&self) -> bool {
        self.is_partly_transparent
    }

    /// A pixel as the canvases hold it.
    #[inline]
    fn word(pixel: &[u8], is_binary: bool, is_partial: &mut bool) -> u32 {
        let word = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
        match pixel[3] {
            255 => word,
            0 => 0,
            alpha => {
                *is_partial = true;
                if !is_binary {
                    word
                } else if alpha >= 128 {
                    word | 0xff00_0000
                } else {
                    0
                }
            }
        }
    }

    /// Takes the next frame; the frame that waited is handed to `emit`.
    pub(crate) fn push(&mut self, frame: &Frame<'_>, emit: &mut Emit<'_>) -> io::Result<()> {
        check_frame(frame, self.width, self.height)?;
        let Rules {
            draws_transparent,
            restores,
            binary_alpha,
            ..
        } = self.rules;
        let mut is_partial = false;
        let whole = Rect::whole(self.width, self.height);
        let Some(mut pending) = self.pending.take() else {
            // The first frame covers the canvas: a still viewer, and a
            // decoder that starts from anything but nothing, shows it right.
            for (word, pixel) in self.after.iter_mut().zip(frame.pixels.chunks_exact(4)) {
                *word = Self::word(pixel, binary_alpha, &mut is_partial);
            }
            self.is_partly_transparent |= is_partial;
            self.pending = Some(Pending {
                rect: whole,
                delay: frame.delay,
                is_first: true,
            });
            return Ok(());
        };

        // Outside this the new frame is the waiting one and the one before.
        let region = pending.rect.union(frame.changed);
        let mut kept = Extent::NONE;
        let mut restored = Extent::NONE;
        let mut cleared = Extent::NONE;
        let mut opaque = Extent::NONE;
        let mut can_restore = restores && !pending.is_first;
        let rows = region.rows(self.width, 1).zip(region.rows(self.width, 4));
        for (y, (words, bytes)) in (region.y..).zip(rows) {
            let row = self.before[words.clone()].iter().zip(&self.after[words]);
            let row = row.zip(frame.pixels[bytes].chunks_exact(4));
            for (x, ((before, after), pixel)) in (region.x..).zip(row) {
                let new = Self::word(pixel, binary_alpha, &mut is_partial);
                if new != *after {
                    kept.add(x, y);
                }
                if new != *before {
                    restored.add(x, y);
                }
                if new == 0 {
                    if *after != 0 {
                        cleared.add(x, y);
                    }
                    can_restore &= draws_transparent || *before == 0;
                } else {
                    opaque.add(x, y);
                }
            }
        }
        self.is_partly_transparent |= is_partial;
        if self.merges && kept.count == 0 && cleared.count == 0 {
            pending.delay = pending.delay.plus(frame.delay);
            self.pending = Some(pending);
            return Ok(());
        }

        let mut rect = pending.rect;
        let mut disposal = Disposal::Keep;
        let mut least = if cleared.count > 0 && !draws_transparent {
            u64::MAX
        } else {
            kept.cost()
        };
        if can_restore && restored.cost() < least {
            disposal = Disposal::Previous;
            least = restored.cost();
        }
        if cleared.count > 0 && opaque.cost() < least {
            disposal = Disposal::Background;
            rect = self.stepped(rect.union(cleared.rect()));
        }
        emit(&Piece {
            rect,
            disposal,
            delay: pending.delay,
            before: &self.before,
            after: &self.after,
            width: self.width,
            is_first: pending.is_first,
        })?;

        // The canvas the new frame is drawn over, and then with it.
        match disposal {
            Disposal::Previous => {}
            Disposal::Keep => {
                for row in rect.rows(self.width, 1) {
                    self.before[row.clone()].copy_from_slice(&self.after[row]);
                }
            }
            Disposal::Background => {
                for row in rect.rows(self.width, 1) {
                    self.before[row].fill(0);
                }
            }
        }
        // A step may have widened the cleared rectangle past the region.
        let region = region.union(rect);
        let mut drawn = Extent::NONE;
        let rows = region.rows(self.width, 1).zip(region.rows(self.width, 4));
        for (y, (words, bytes)) in (region.y..).zip(rows) {
            let row = self.before[words.clone()]
                .iter()
                .zip(&mut self.after[words]);
            let row = row.zip(frame.pixels[bytes].chunks_exact(4));
            for (x, ((before, after), pixel)) in (region.x..).zip(row) {
                let new = Self::word(pixel, binary_alpha, &mut is_partial);
                *after = new;
                if new != *before {
                    drawn.add(x, y);
                }
            }
        }
        self.pending = Some(Pending {
            rect: self.stepped(drawn.rect()),
            delay: frame.delay,
            is_first: false,
        });
        Ok(())
    }

    /// Hands on the last frame.
    pub(crate) fn finish(&mut self, emit: &mut Emit<'_>) -> io::Result<()> {
        let Some(pending) = self.pending.take() else {
            return Err(invalid("an animation needs a frame"));
        };
        emit(&Piece {
            rect: pending.rect,
            disposal: Disposal::Keep,
            delay: pending.delay,
            before: &self.before,
            after: &self.after,
            width: self.width,
            is_first: pending.is_first,
        })
    }

    /// `rect` with its left and top on the format's steps, and a pixel large
    /// when it is empty: a frame that changes nothing still has its time.
    fn stepped(&self, rect: Rect) -> Rect {
        let step = self.rules.step.max(1);
        let x = rect.x - rect.x % step;
        let y = rect.y - rect.y % step;
        Rect {
            x,
            y,
            width: (rect.x + rect.width - x).max(1),
            height: (rect.y + rect.height - y).max(1),
        }
    }
}

const COLOR_SLOTS: usize = 1024;

/// Up to 256 colours, each with the index it was added at. A colour is a
/// pixel as the planner's canvases hold it; zero, the transparent one, is
/// not among them.
#[derive(Debug, Clone)]
pub(crate) struct ColorSet {
    /// Zero is an empty slot.
    keys: Vec<u32>,
    indexes: Vec<u8>,
    pub(crate) colors: Vec<u32>,
}

impl ColorSet {
    pub(crate) fn new() -> ColorSet {
        ColorSet {
            keys: vec![0; COLOR_SLOTS],
            indexes: vec![0; COLOR_SLOTS],
            colors: Vec::new(),
        }
    }

    #[inline]
    fn slot(&self, color: u32) -> usize {
        let mut slot = (color.wrapping_mul(0x9e37_79b1) >> 22) as usize;
        loop {
            let key = self.keys[slot % COLOR_SLOTS];
            if key == color || key == 0 {
                return slot % COLOR_SLOTS;
            }
            slot += 1;
        }
    }

    #[inline]
    pub(crate) fn index(&self, color: u32) -> Option<u8> {
        let slot = self.slot(color);
        (color != 0 && self.keys[slot] == color).then(|| self.indexes[slot])
    }

    /// Puts a colour at an index of the caller's, unless it has one.
    pub(crate) fn place(&mut self, color: u32, index: u8) {
        let slot = self.slot(color);
        if color != 0 && self.keys[slot] == 0 {
            self.keys[slot] = color;
            self.indexes[slot] = index;
        }
    }

    /// Adds a colour; false when it is one more than `most` (256 at most).
    #[inline]
    pub(crate) fn add(&mut self, color: u32, most: usize) -> bool {
        let slot = self.slot(color);
        if self.keys[slot] == color {
            return true;
        }
        if self.colors.len() >= most.min(256) {
            return false;
        }
        self.keys[slot] = color;
        self.indexes[slot] = self.colors.len() as u8;
        self.colors.push(color);
        true
    }
}

/// What an animation's frames have between them, found by going through
/// them once: what a writer can use to choose how it stores all of them.
#[derive(Debug, Clone)]
pub(crate) struct Survey {
    pub(crate) frames: u32,
    /// Every pixel of every frame is opaque.
    pub(crate) opaque: bool,
    /// The colours but for the fully transparent one, when they are 256 or
    /// fewer (and were asked for).
    pub(crate) colors: Option<Vec<u32>>,
    pub(crate) has_transparent: bool,
    /// Of the pixels in what changes from frame to frame, a quarter or more
    /// stay as they were (while every pixel was opaque).
    pub(crate) leaves_much: bool,
}

impl Survey {
    /// Goes through `source`; `counts_colors` asks for the colours. Frames
    /// that can tell nothing more are not decoded.
    pub(crate) fn of(
        source: &mut dyn FrameSource,
        counts_colors: bool,
    ) -> Result<Survey, RowsError> {
        let stride = source.info().width as usize * 4;
        let mut colors = counts_colors.then(ColorSet::new);
        let mut survey = Survey {
            frames: 0,
            opaque: true,
            colors: None,
            has_transparent: false,
            leaves_much: false,
        };
        let (mut left_alone, mut looked_at) = (0u64, 0u64);
        let mut before: Vec<u8> = Vec::new();
        while colors.is_some() || survey.opaque {
            let Some(frame) = source.next_frame()? else {
                survey.leaves_much = looked_at > 0 && left_alone >= looked_at / 4;
                survey.colors = colors.map(|colors| colors.colors);
                return Ok(survey);
            };
            survey.frames += 1;
            let left = frame.changed.x as usize * 4;
            let right = left + frame.changed.width as usize * 4;
            let rows = frame.pixels.chunks_exact(stride);
            let rows = rows.skip(frame.changed.y as usize);
            if survey.opaque {
                let top = frame.changed.y as usize * stride;
                let held = before.chunks_exact(stride);
                let held = held.skip(frame.changed.y as usize);
                for (row, held) in rows.clone().take(frame.changed.height as usize).zip(held) {
                    let pixels = row[left..right].chunks_exact(4);
                    let same = pixels.zip(held[left..right].chunks_exact(4));
                    left_alone += same.filter(|(new, old)| new == old).count() as u64;
                    looked_at += u64::from(frame.changed.width);
                }
                let length = frame.changed.height as usize * stride;
                before.resize(frame.pixels.len(), 0);
                before[top..top + length].copy_from_slice(&frame.pixels[top..top + length]);
            }
            let mut last = 0;
            for row in rows.take(frame.changed.height as usize) {
                for pixel in row.get(left..right).unwrap_or_default().chunks_exact(4) {
                    if pixel[3] != 255 {
                        survey.opaque = false;
                        if pixel[3] == 0 {
                            survey.has_transparent = true;
                            continue;
                        }
                    }
                    let color = u32::from_le_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]);
                    if color != last {
                        last = color;
                        if colors
                            .as_mut()
                            .is_some_and(|colors| !colors.add(color, 256))
                        {
                            colors = None;
                        }
                    }
                }
            }
        }
        while source.skip_frame()?.is_some() {
            survey.frames += 1;
        }
        Ok(survey)
    }
}

/// Frames resized on their way: each is resampled whole.
pub(crate) struct FrameResizer {
    width: u32,
    height: u32,
    pub(crate) geometry: super::size::Geometry,
    pixels: Vec<u8>,
    budget: limits::Budget,
}

impl FrameResizer {
    /// From frames of `width` by `height`, of a file of `bytes`.
    pub(crate) fn new(
        width: u32,
        height: u32,
        geometry: super::size::Geometry,
        bytes: u64,
    ) -> io::Result<FrameResizer> {
        if !canvas_fits(geometry.width, geometry.height) {
            return Err(LimitError::TooLarge.into());
        }
        let work = bytes.saturating_mul(limits::FRAME_PIXELS_PER_BYTE);
        Ok(FrameResizer {
            width,
            height,
            geometry,
            pixels: Vec::new(),
            budget: limits::Budget::new(limits::FRAME_PIXELS.saturating_add(work)),
        })
    }

    pub(crate) fn frame(&mut self, frame: &Frame<'_>) -> io::Result<Frame<'_>> {
        let target = Rect::whole(self.geometry.width, self.geometry.height);
        let source = Rect::whole(self.width, self.height);
        self.budget.take(target.area() + source.area())?;
        let mut resampler = super::resample::Resampler::new(
            self.width,
            self.height,
            super::ColorType::Rgba,
            false,
            &self.geometry,
        )?;
        self.pixels.clear();
        for row in frame.pixels.chunks_exact(self.width as usize * 4) {
            resampler.row(row, &mut |row| {
                self.pixels.extend_from_slice(row);
                Ok(())
            })?;
        }
        Ok(Frame {
            pixels: &self.pixels,
            delay: frame.delay,
            changed: target,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn color(red: u8, green: u8, blue: u8) -> u32 {
        u32::from_le_bytes([red, green, blue, 255])
    }

    #[test]
    fn exact_colours_keep_their_index_up_to_the_most() {
        let mut exact = ColorSet::new();
        for value in 0..=255u8 {
            assert!(exact.add(color(value, value ^ 0x55, 3), 256));
        }
        assert!(exact.add(color(9, 9 ^ 0x55, 3), 256));
        assert!(!exact.add(color(1, 2, 200), 256));
        for value in 0..=255u8 {
            assert_eq!(exact.index(color(value, value ^ 0x55, 3)), Some(value));
        }
        assert_eq!(exact.index(color(1, 2, 200)), None);
    }
}
