//! A picture brought to the size it is drawn at as its rows come: each
//! pixel made is the mean of the area it covers, so a scan many times
//! finer than the page is never held whole.

/// Takes rows of `channels` bytes a pixel and keeps them at a smaller (or
/// the same) size.
pub struct Shrink {
    channels: usize,
    source: (usize, usize),
    target: (usize, usize),
    /// Where each source column goes: its first target column, and how
    /// much of it falls there (the rest in the next).
    columns: Vec<(u32, f32)>,
    /// The row being gathered: sums over its area.
    sums: Vec<f32>,
    /// One source row, gathered across.
    across: Vec<f32>,
    /// Source rows taken, and target rows made.
    taken: usize,
    pub pixels: Vec<u8>,
}

impl Shrink {
    /// From `source` to `target`, no side of which is larger.
    pub fn new(source: (usize, usize), target: (usize, usize), channels: usize) -> Shrink {
        let is_same = source == target;
        let step = target.0 as f64 / source.0 as f64;
        let columns = if source.0 == target.0 {
            Vec::new()
        } else {
            (0..source.0)
                .map(|column| {
                    let from = column as f64 * step;
                    let first = (from as usize).min(target.0 - 1);
                    let edge = (first + 1) as f64;
                    let inside = ((edge - from) / step).clamp(0.0, 1.0);
                    let is_last = first + 1 == target.0;
                    (first as u32, if is_last { 1.0 } else { inside as f32 })
                })
                .collect()
        };
        Shrink {
            channels,
            source,
            target,
            columns,
            sums: if is_same {
                Vec::new()
            } else {
                vec![0.0; target.0 * channels]
            },
            across: vec![
                0.0;
                if is_same {
                    0
                } else {
                    (target.0 + 1) * channels
                }
            ],
            taken: 0,
            pixels: Vec::with_capacity(target.0 * target.1 * channels),
        }
    }

    fn made(&self) -> usize {
        self.pixels.len() / (self.target.0 * self.channels)
    }

    pub fn row(&mut self, row: &[u8]) {
        if self.taken >= self.source.1 {
            return;
        }
        let row = &row[..self.source.0 * self.channels];
        if self.source == self.target {
            self.pixels.extend_from_slice(row);
            self.taken += 1;
            return;
        }
        let channels = self.channels;
        // How much of a target column one source column is.
        let share = self.target.0 as f32 / self.source.0 as f32;
        if self.columns.is_empty() {
            for (sum, byte) in self.across.iter_mut().zip(row) {
                *sum = f32::from(*byte);
            }
        } else {
            self.across.fill(0.0);
            match channels {
                1 => {
                    for (byte, (first, inside)) in row.iter().zip(&self.columns) {
                        let value = f32::from(*byte) * share;
                        let at = *first as usize;
                        self.across[at] += value * inside;
                        self.across[at + 1] += value * (1.0 - inside);
                    }
                }
                _ => {
                    for (pixel, (first, inside)) in row.chunks_exact(channels).zip(&self.columns) {
                        let at = *first as usize * channels;
                        let into = &mut self.across[at..at + 2 * channels];
                        for (channel, byte) in pixel.iter().enumerate() {
                            let value = f32::from(*byte) * share;
                            into[channel] += value * inside;
                            into[channel + channels] += value * (1.0 - inside);
                        }
                    }
                }
            }
        }
        // The same down the rows.
        let step = self.target.1 as f64 / self.source.1 as f64;
        let from = self.taken as f64 * step;
        let past = (self.taken + 1) as f64 * step;
        self.taken += 1;
        let edge = (self.made() + 1) as f64;
        let is_last = self.taken == self.source.1;
        let inside = (past.min(edge) - from).max(0.0) as f32;
        for (sum, value) in self.sums.iter_mut().zip(&self.across) {
            *sum += value * inside;
        }
        if past >= edge - 1e-9 || is_last {
            self.pixels
                .extend(self.sums.iter().map(|sum| (sum + 0.5).min(255.0) as u8));
            let over = (past - edge).max(0.0) as f32;
            for (sum, value) in self.sums.iter_mut().zip(&self.across) {
                *sum = value * over;
            }
        }
    }

    /// The pixels, with `missing` for the rows that never came.
    pub fn finish(mut self, missing: u8) -> Vec<u8> {
        let size = self.target.0 * self.target.1 * self.channels;
        self.pixels.resize(size, missing);
        self.pixels
    }
}

/// Pixels made larger, mixed between their neighbours (or repeated).
pub fn enlarge(
    pixels: &[u8],
    source: (usize, usize),
    target: (usize, usize),
    channels: usize,
    smooth: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(target.0 * target.1 * channels);
    let place = |at: usize, from: usize, to: usize| {
        let place = (at as f64 + 0.5) * from as f64 / to as f64;
        if !smooth || from == to {
            let whole = (place as usize).min(from - 1);
            return (whole, whole, 0.0f32);
        }
        let place = (place - 0.5).clamp(0.0, (from - 1) as f64);
        let low = place as usize;
        (low, (low + 1).min(from - 1), (place - low as f64) as f32)
    };
    let columns: Vec<_> = (0..target.0)
        .map(|column| place(column, source.0, target.0))
        .collect();
    let stride = source.0 * channels;
    for row in 0..target.1 {
        let (above, below, down) = place(row, source.1, target.1);
        let (above, below) = (&pixels[above * stride..], &pixels[below * stride..]);
        for (left, right, along) in &columns {
            for channel in 0..channels {
                let mix = |line: &[u8]| {
                    let (a, b) = (
                        line[left * channels + channel],
                        line[right * channels + channel],
                    );
                    f32::from(a) + (f32::from(b) - f32::from(a)) * along
                };
                let (top, bottom) = (mix(above), mix(below));
                out.push((top + (bottom - top) * down + 0.5) as u8);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shrunk_picture_keeps_its_mean() {
        let mut shrink = Shrink::new((5, 5), (2, 2), 1);
        for row in 0..5u8 {
            shrink.row(&[row * 10; 5]);
        }
        let made = shrink.finish(0);
        // Rows 0, 1 and half of 2; half of 2, 3 and 4.
        assert_eq!(made, [8, 8, 32, 32]);
    }

    #[test]
    fn what_never_came_is_filled_in() {
        let mut shrink = Shrink::new((2, 2), (2, 2), 1);
        shrink.row(&[1, 2]);
        assert_eq!(shrink.finish(9), [1, 2, 9, 9]);
    }
}
