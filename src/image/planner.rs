//! What a writer of animations works out for itself (`Planner`): the
//! smallest rectangle to store of each frame and what is done with it
//! afterwards; and what it needs besides, delays in whole units, sets of
//! colours, a survey of all frames, frames resized.

use std::io;

use super::animation::{Delay, Disposal, Frame, FrameSource, Rect, canvas_fits_in};
use crate::io::png::RowsError;
use crate::limits::{self, LimitError};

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
