//! A code-block's coefficients, a bit plane at a time from the highest,
//! in three passes each (annex D).

use crate::io::jbig2::arith::{Arithmetic, Context, context};

/// Passes coded in one stretch of data.
pub struct Segment {
    pub passes: usize,
    pub data: Vec<u8>,
}

/// Raw bits in later planes; every pass on its own; contexts anew each
/// pass; no looking into the next stripe; a mark after each plane.
const BYPASS: u8 = 0x01;
const RESET: u8 = 0x02;
const STOPS: u8 = 0x04;
const CAUSAL: u8 = 0x08;
const MARKS: u8 = 0x20;

/// How many passes, after `done` of them, until the coder stops and
/// starts anew.
pub fn until_stop(style: u8, done: usize) -> usize {
    if style & STOPS != 0 {
        return 1;
    }
    if style & BYPASS == 0 {
        return 164;
    }
    // Ten coded passes, then two raw and one coded in turn.
    match done {
        0..=9 => 10 - done,
        _ => match (done - 10) % 3 {
            0 => 2,
            _ => 1,
        },
    }
}

/// Adds data to a block, onto the last stretch when the coder went on.
pub fn append(segments: &mut Vec<Segment>, style: u8, before: usize, passes: usize, data: &[u8]) {
    let goes_on = before > 0 && {
        let last = segments.last().map_or(0, |segment| segment.passes);
        until_stop(style, before - last) > last
    };
    match segments.last_mut() {
        Some(segment) if goes_on => {
            segment.passes += passes;
            segment.data.extend_from_slice(data);
        }
        _ => segments.push(Segment {
            passes,
            data: data.to_vec(),
        }),
    }
}

/// A coefficient: its bits so far, and the plane of the last one.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sample {
    pub magnitude: u32,
    pub plane: u8,
    pub is_negative: bool,
}

/// What is known of a coefficient, for its neighbours.
const SEEN: u8 = 1;
const NEGATIVE: u8 = 2;
const VISITED: u8 = 4;
const REFINED: u8 = 8;

const ZERO: usize = 0;
const SIGN: usize = 9;
const REFINE: usize = 14;
const RUN: usize = 17;
const EVEN: usize = 18;

fn fresh() -> [Context; 19] {
    let mut contexts = [context(0); 19];
    contexts[ZERO] = context(4);
    contexts[RUN] = context(3);
    contexts[EVEN] = context(46);
    contexts
}

/// Bits as they are, a zero after each byte of ones left out.
struct Raw<'a> {
    data: &'a [u8],
    at: usize,
    held: u8,
    left: u32,
}

impl Raw<'_> {
    fn bit(&mut self) -> u8 {
        if self.left == 0 {
            let was_ones = self.held == 0xFF;
            self.held = self.data.get(self.at).copied().unwrap_or(0xFF);
            self.at += 1;
            self.left = if was_ones { 7 } else { 8 };
        }
        self.left -= 1;
        self.held >> self.left & 1
    }
}

enum Coder<'a> {
    Arithmetic(Arithmetic<'a>),
    Raw(Raw<'a>),
}

struct State {
    width: usize,
    height: usize,
    /// A border of one all around.
    stride: usize,
    flags: Vec<u8>,
    samples: Vec<Sample>,
    contexts: [Context; 19],
    kind: usize,
    is_causal: bool,
}

/// Decodes a block of `width` by `height` with `planes` bit planes.
pub fn decode(
    (width, height): (usize, usize),
    planes: u32,
    kind: usize,
    style: u8,
    segments: &[Segment],
) -> Vec<Sample> {
    let stride = width + 2;
    let mut state = State {
        width,
        height,
        stride,
        flags: vec![0; stride * (height + 2)],
        samples: vec![Sample::default(); width * height],
        contexts: fresh(),
        kind,
        is_causal: style & CAUSAL != 0,
    };
    let mut plane = planes;
    // The first plane has only the last of the three passes.
    let mut pass = 2;
    let mut done = 0;
    for segment in segments {
        let is_raw = style & BYPASS != 0 && done >= 10 && pass != 2;
        let mut coder = if is_raw {
            Coder::Raw(Raw {
                data: &segment.data,
                at: 0,
                held: 0,
                left: 0,
            })
        } else {
            Coder::Arithmetic(Arithmetic::new(&segment.data))
        };
        for _ in 0..segment.passes {
            if plane == 0 {
                return state.samples;
            }
            let shift = plane - 1;
            match pass {
                0 => state.significance(&mut coder, shift),
                1 => state.refinement(&mut coder, shift),
                _ => {
                    if let Coder::Arithmetic(decoder) = &mut coder {
                        state.cleanup(decoder, shift);
                        if style & MARKS != 0 {
                            for _ in 0..4 {
                                decoder.bit(&mut state.contexts[EVEN]);
                            }
                        }
                    }
                }
            }
            if style & RESET != 0 {
                state.contexts = fresh();
            }
            done += 1;
            pass += 1;
            if pass == 3 {
                pass = 0;
                plane -= 1;
            }
        }
    }
    state.samples
}

impl State {
    fn place(&self, x: usize, y: usize) -> usize {
        (y + 1) * self.stride + x + 1
    }

    /// The flags below and beside in the next stripe count as nothing
    /// when stripes stand alone.
    #[inline]
    fn below(&self, at: usize, y: usize) -> [u8; 3] {
        if self.is_causal && y % 4 == 3 {
            return [0; 3];
        }
        let at = at + self.stride;
        [self.flags[at - 1], self.flags[at], self.flags[at + 1]]
    }

    /// The context of whether a coefficient begins to show here.
    #[inline]
    fn zero_context(&self, at: usize, y: usize) -> usize {
        let flags = &self.flags;
        let above = at - self.stride;
        let below = self.below(at, y);
        let across = (flags[at - 1] & SEEN) + (flags[at + 1] & SEEN);
        let down = (flags[above] & SEEN) + (below[1] & SEEN);
        let corners = (flags[above - 1] & SEEN)
            + (flags[above + 1] & SEEN)
            + (below[0] & SEEN)
            + (below[2] & SEEN);
        let (across, down) = if self.kind == 1 {
            (down, across)
        } else {
            (across, down)
        };
        if self.kind == 3 {
            let sides = across + down;
            return match (corners, sides) {
                (3.., _) => 8,
                (2, 1..) => 7,
                (2, 0) => 6,
                (1, 2..) => 5,
                (1, 1) => 4,
                (1, 0) => 3,
                (0, 2..) => 2,
                (0, 1) => 1,
                _ => 0,
            };
        }
        match (across, down, corners) {
            (2, _, _) => 8,
            (1, 1.., _) => 7,
            (1, 0, 1..) => 6,
            (1, 0, 0) => 5,
            (0, 2, _) => 4,
            (0, 1, _) => 3,
            (0, 0, 2..) => 2,
            (0, 0, 1) => 1,
            _ => 0,
        }
    }

    fn sign(&mut self, coder: &mut Coder<'_>, at: usize, y: usize) -> bool {
        let decoder = match coder {
            Coder::Raw(raw) => return raw.bit() == 1,
            Coder::Arithmetic(decoder) => decoder,
        };
        self.coded_sign(decoder, at, y)
    }

    fn coded_sign(&mut self, decoder: &mut Arithmetic<'_>, at: usize, y: usize) -> bool {
        let lean = |flags: u8| match flags & (SEEN | NEGATIVE) {
            SEEN => 1i32,
            3 => -1,
            _ => 0,
        };
        let below = self.below(at, y)[1];
        let across = (lean(self.flags[at - 1]) + lean(self.flags[at + 1])).clamp(-1, 1);
        let down = (lean(self.flags[at - self.stride]) + lean(below)).clamp(-1, 1);
        let (context, flips) = match (across, down) {
            (1, 1) => (13, 0),
            (1, 0) => (12, 0),
            (1, _) => (11, 0),
            (0, 1) => (10, 0),
            (0, 0) => (SIGN, 0),
            (0, _) => (10, 1),
            (_, 1) => (11, 1),
            (_, 0) => (12, 1),
            _ => (13, 1),
        };
        decoder.bit(&mut self.contexts[context]) ^ flips == 1
    }

    fn show(&mut self, x: usize, y: usize, at: usize, shift: u32, is_negative: bool) {
        self.samples[y * self.width + x] = Sample {
            magnitude: 1 << shift,
            plane: shift as u8,
            is_negative,
        };
        self.flags[at] |= SEEN | if is_negative { NEGATIVE } else { 0 };
    }

    /// Those with a neighbour that shows.
    fn significance(&mut self, coder: &mut Coder<'_>, shift: u32) {
        for top in (0..self.height).step_by(4) {
            for x in 0..self.width {
                for y in top..(top + 4).min(self.height) {
                    let at = self.place(x, y);
                    if self.flags[at] & SEEN != 0 {
                        continue;
                    }
                    let context = self.zero_context(at, y);
                    if context == 0 {
                        continue;
                    }
                    let bit = match coder {
                        Coder::Raw(raw) => raw.bit(),
                        Coder::Arithmetic(decoder) => {
                            decoder.bit(&mut self.contexts[ZERO + context])
                        }
                    };
                    if bit == 1 {
                        let is_negative = self.sign(coder, at, y);
                        self.show(x, y, at, shift, is_negative);
                    }
                    self.flags[at] |= VISITED;
                }
            }
        }
    }

    /// The next bit of those that showed before.
    fn refinement(&mut self, coder: &mut Coder<'_>, shift: u32) {
        for top in (0..self.height).step_by(4) {
            for x in 0..self.width {
                for y in top..(top + 4).min(self.height) {
                    let at = self.place(x, y);
                    if self.flags[at] & (SEEN | VISITED) != SEEN {
                        continue;
                    }
                    let bit = match coder {
                        Coder::Raw(raw) => raw.bit(),
                        Coder::Arithmetic(decoder) => {
                            let context = if self.flags[at] & REFINED != 0 {
                                2
                            } else {
                                usize::from(self.zero_context(at, y) != 0)
                            };
                            decoder.bit(&mut self.contexts[REFINE + context])
                        }
                    };
                    let sample = &mut self.samples[y * self.width + x];
                    sample.magnitude |= u32::from(bit) << shift;
                    sample.plane = shift as u8;
                    self.flags[at] |= REFINED;
                }
            }
        }
    }

    /// All that is left, columns of nothing told in one.
    fn cleanup(&mut self, decoder: &mut Arithmetic<'_>, shift: u32) {
        for top in (0..self.height).step_by(4) {
            for x in 0..self.width {
                let mut from = top;
                let mut shows_first = false;
                let is_quiet = top + 4 <= self.height
                    && (top..top + 4).all(|y| {
                        let at = self.place(x, y);
                        self.flags[at] & (SEEN | VISITED) == 0 && self.zero_context(at, y) == 0
                    });
                if is_quiet {
                    if decoder.bit(&mut self.contexts[RUN]) == 0 {
                        continue;
                    }
                    let high = decoder.bit(&mut self.contexts[EVEN]);
                    let low = decoder.bit(&mut self.contexts[EVEN]);
                    from = top + usize::from(high << 1 | low);
                    shows_first = true;
                }
                for y in from..(top + 4).min(self.height) {
                    let at = self.place(x, y);
                    if self.flags[at] & (SEEN | VISITED) == 0 {
                        let shows = std::mem::take(&mut shows_first) || {
                            let context = self.zero_context(at, y);
                            decoder.bit(&mut self.contexts[ZERO + context]) == 1
                        };
                        if shows {
                            let is_negative = self.coded_sign(decoder, at, y);
                            self.show(x, y, at, shift, is_negative);
                        }
                    }
                }
            }
        }
        for flags in &mut self.flags {
            *flags &= !VISITED;
        }
    }
}
