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

use super::ColorType;
use crate::io::png::RowsError;
use crate::limits::{self, LimitError};

#[cfg(any(feature = "animation", not(feature = "trimmed")))]
pub use super::planner::{FrameSink, Patch};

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

/// Whether a canvas of this size may be held when at most `most` pixels are.
pub(super) fn canvas_fits_in(width: u32, height: u32, most: u64) -> bool {
    width > 0
        && height > 0
        && width.max(height) <= limits::SIDE
        && u64::from(width) * u64::from(height) <= most.min(limits::CANVAS)
}

/// What a reader says of a canvas past the pixels it may have: refused
/// before room is made for any. `converters::frames` knows it by these words.
pub(crate) const TOO_LARGE: &str = "the animation has more pixels than may be held";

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
