//! The alpha plane of a lossy picture (the `ALPH` chunk), kept exactly:
//! each row less a prediction, coded as the green of a lossless image.

use super::super::writer::encode_plane;
use super::search::Picture;
use crate::format::Effort;

/// The four filters: none, from the left, from above, and the gradient.
fn filter(plane: &[u8], width: usize, method: u8) -> Vec<u8> {
    let mut out = plane.to_vec();
    if method == 0 {
        return out;
    }
    let mut above: &[u8] = &[];
    for (row, target) in plane.chunks_exact(width).zip(out.chunks_exact_mut(width)) {
        // The first row is predicted from the left, whichever the filter,
        // and the first of a row from the one above it.
        let start = above.first().copied().unwrap_or(0);
        if above.is_empty() || method == 1 {
            target[0] = row[0].wrapping_sub(start);
            for (target, pair) in target[1..].iter_mut().zip(row.windows(2)) {
                *target = pair[1].wrapping_sub(pair[0]);
            }
        } else if method == 2 {
            for ((target, value), above) in target.iter_mut().zip(row).zip(above) {
                *target = value.wrapping_sub(*above);
            }
        } else {
            target[0] = row[0].wrapping_sub(start);
            let inner = target[1..].iter_mut();
            for ((target, pair), above) in inner.zip(row.windows(2)).zip(above.windows(2)) {
                let guess = i16::from(pair[0]) + i16::from(above[1]) - i16::from(above[0]);
                *target = pair[1].wrapping_sub(guess.clamp(0, 255) as u8);
            }
        }
        above = row;
    }
    out
}

/// The chunk's data for a plane of `width` by `height`.
pub(super) fn encode(
    plane: &[u8],
    width: usize,
    height: usize,
    effort: Effort,
    threads: usize,
) -> Vec<u8> {
    let mut seen = [false; 256];
    for value in plane {
        seen[usize::from(*value)] = true;
    }
    let values = seen.iter().filter(|seen| **seen).count();
    // Few values are packed several to a pixel, which a filter would undo.
    let methods: &[u8] = if values <= 16 {
        &[0]
    } else {
        match effort {
            Effort::Fast => &[3],
            _ => &[0, 1, 2, 3],
        }
    };
    let mut best: Option<Vec<u8>> = None;
    for method in methods {
        let filtered = filter(plane, width, *method);
        let mut data = vec![1 | (method << 2)];
        data.extend_from_slice(&encode_plane(
            &filtered,
            width,
            height,
            effort == Effort::Max,
            threads,
        ));
        if best.as_ref().is_none_or(|best| data.len() < best.len()) {
            best = Some(data);
        }
    }
    let mut best = best.unwrap_or_default();
    if best.len() > plane.len() {
        best = vec![0];
        best.extend_from_slice(plane);
    }
    best
}

/// Gives what is fully transparent, which nobody sees, the mean of what is
/// beside it, so that it costs next to nothing.
pub(super) fn flatten(picture: &mut Picture, alpha: &[u8], width: usize, height: usize) {
    let stride = picture.wide * 16;
    let hidden =
        |x: usize, y: usize| -> bool { alpha[y.min(height - 1) * width + x.min(width - 1)] == 0 };
    let fill = |plane: &mut [u8], stride: usize, size: usize, scale: usize| {
        let paint = |lines: &mut [u8], first: usize, covered: u64, value: u8| {
            for at in 0..size * size {
                if (covered >> at) & 1 != 0 {
                    lines[(at / size) * stride + first + at % size] = value;
                }
            }
        };
        for (band, lines) in plane.chunks_exact_mut(stride * size).enumerate() {
            let column = |lines: &[u8], x: usize| -> u8 {
                let samples = lines.iter().skip(x).step_by(stride);
                let sum: u32 = samples.map(|sample| u32::from(*sample)).sum();
                ((sum + size as u32 / 2) / size as u32) as u8
            };
            // What is hidden beside a block goes on in the colour the block
            // ends with, or the loop filter would draw another over the
            // edge.
            let mut last = None;
            for first in (0..stride).step_by(size) {
                let (mut sum, mut count) = (0u32, 0u32);
                let mut covered = 0u64;
                for at in 0..size * size {
                    let (x, y) = (first + at % size, band * size + at / size);
                    let is_hidden = (0..scale * scale)
                        .all(|part| hidden(x * scale + part % scale, y * scale + part / scale));
                    if is_hidden {
                        covered |= 1 << at;
                    } else {
                        sum += u32::from(lines[(at / size) * stride + x]);
                        count += 1;
                    }
                }
                let mean = (sum + count / 2).checked_div(count).map(|mean| mean as u8);
                if last.is_none() {
                    // The hidden ones before the first that is seen.
                    let value = match mean {
                        Some(_) if covered == 0 => column(lines, first),
                        Some(mean) => mean,
                        None => continue,
                    };
                    for first in (0..first).step_by(size) {
                        paint(lines, first, u64::MAX, value);
                    }
                }
                last = if covered == 0 {
                    Some(column(lines, first + size - 1))
                } else {
                    let value = mean.or(last);
                    paint(lines, first, covered, value.unwrap_or(0));
                    value
                };
            }
            if last.is_none() {
                // Nothing is seen in the whole band.
                lines.fill(128);
            }
        }
    };
    fill(&mut picture.y, stride, 8, 1);
    fill(&mut picture.u, stride / 2, 4, 2);
    fill(&mut picture.v, stride / 2, 4, 2);
}
