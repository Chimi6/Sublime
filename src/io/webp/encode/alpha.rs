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
        for (band, lines) in plane.chunks_exact_mut(stride * size).enumerate() {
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
                if covered == 0 {
                    last = None;
                    continue;
                }
                let own = lines[first];
                let mean = (sum + count / 2).checked_div(count);
                let value = mean.map_or(last.unwrap_or(own), |mean| mean as u8);
                last = Some(value);
                for at in 0..size * size {
                    if (covered >> at) & 1 != 0 {
                        lines[(at / size) * stride + first + at % size] = value;
                    }
                }
            }
        }
    };
    fill(&mut picture.y, stride, 8, 1);
    fill(&mut picture.u, stride / 2, 4, 2);
    fill(&mut picture.v, stride / 2, 4, 2);
}
