//! RGB to the 4:2:0 samples a lossy WebP holds.

/// Luma, 16 to 235.
#[inline(always)]
pub(super) fn luma(red: i32, green: i32, blue: i32) -> u8 {
    ((16_839 * red + 33_059 * green + 6_420 * blue + (16 << 16) + (1 << 15)) >> 16) as u8
}

const SCALE: u32 = 18;

/// Chroma of four samples' sums.
#[inline(always)]
fn blue_chroma(red: i32, green: i32, blue: i32) -> u8 {
    let sum = -9_719 * red - 19_081 * green + 28_800 * blue;
    ((sum + (128 << SCALE) + (1 << (SCALE - 1))) >> SCALE).clamp(0, 255) as u8
}

#[inline(always)]
fn red_chroma(red: i32, green: i32, blue: i32) -> u8 {
    let sum = 28_800 * red - 24_116 * green - 4_684 * blue;
    ((sum + (128 << SCALE) + (1 << (SCALE - 1))) >> SCALE).clamp(0, 255) as u8
}

/// A row of luma from pixels of `N` bytes, red first.
pub(super) fn luma_row<const N: usize>(pixels: &[u8], out: &mut [u8]) {
    for (out, pixel) in out.iter_mut().zip(pixels.chunks_exact(N)) {
        *out = luma(
            i32::from(pixel[0]),
            i32::from(pixel[1]),
            i32::from(pixel[2]),
        );
    }
}

/// The most a sum of four values of `Light::to` is.
const MOST_LIGHT: usize = 4 * 2047;

/// Samples as light, about, to be averaged as light, and back: the colour
/// of a sharp edge comes out too dark otherwise. The power is 1.5, between
/// what screens have and none, which looked best over all.
pub(super) struct Light {
    to: [u16; 256],
    /// Four times the sample that four times a mean of light is.
    from: Vec<u16>,
}

impl Light {
    pub(super) fn new() -> Light {
        // Square roots are exact on every machine; powers are not.
        let light = |share: f64| share * share.sqrt();
        let mut from = Vec::with_capacity(MOST_LIGHT + 1);
        for sample in 0..=1020u16 {
            // The first sum that is nearer to the next sample.
            let next = light((f64::from(sample) + 0.5) / 1020.0) * MOST_LIGHT as f64;
            from.resize(
                (next as usize + 1).clamp(from.len(), MOST_LIGHT + 1),
                sample,
            );
        }
        Light {
            to: std::array::from_fn(|value| (light(value as f64 / 255.0) * 2047.0 + 0.5) as u16),
            from,
        }
    }

    #[inline(always)]
    fn sum(&self, values: [u8; 4]) -> i32 {
        let sum: usize = values
            .iter()
            .map(|value| usize::from(self.to[usize::from(*value)]))
            .sum();
        i32::from(self.from[sum.min(MOST_LIGHT)])
    }
}

/// A row of chroma from two rows of pixels.
pub(super) fn chroma_row<const N: usize>(
    light: &Light,
    (upper, lower): (&[u8], &[u8]),
    u_out: &mut [u8],
    v_out: &mut [u8],
) {
    let pairs = upper.chunks(2 * N).zip(lower.chunks(2 * N));
    for (((upper, lower), u), v) in pairs.zip(u_out).zip(v_out) {
        let last = upper.len() - N;
        let sum = |channel: usize| {
            light.sum([
                upper[channel],
                upper[last + channel],
                lower[channel],
                lower[last + channel],
            ])
        };
        let (red, green, blue) = (sum(0), sum(1), sum(2));
        *u = blue_chroma(red, green, blue);
        *v = red_chroma(red, green, blue);
    }
}

/// `chroma_row` of RGBA pixels, each counting for as much as it is seen.
pub(super) fn chroma_row_seen(upper: &[u8], lower: &[u8], u_out: &mut [u8], v_out: &mut [u8]) {
    let pairs = upper.chunks(8).zip(lower.chunks(8));
    for (((upper, lower), u), v) in pairs.zip(u_out).zip(v_out) {
        let last = upper.len() - 4;
        let pixels = [&upper[..4], &upper[last..], &lower[..4], &lower[last..]];
        let seen: i32 = pixels.iter().map(|pixel| i32::from(pixel[3])).sum();
        // Four times the mean, as the sum of four.
        let sum = |channel: usize| -> i32 {
            if seen == 0 {
                return pixels.iter().map(|pixel| i32::from(pixel[channel])).sum();
            }
            let sum: i32 = pixels
                .iter()
                .map(|pixel| i32::from(pixel[channel]) * i32::from(pixel[3]))
                .sum();
            (sum * 4 + seen / 2) / seen
        };
        let (red, green, blue) = (sum(0), sum(1), sum(2));
        *u = blue_chroma(red, green, blue);
        *v = red_chroma(red, green, blue);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_area_keeps_its_colour_in_light() {
        let light = Light::new();
        assert_eq!(light.from.len(), MOST_LIGHT + 1);
        for value in 0..=255u8 {
            let sum = light.sum([value; 4]);
            assert!((sum - 4 * i32::from(value)).abs() <= 2, "{value}: {sum}");
        }
        // Light and dark mix brighter than their mean.
        assert!(light.sum([255, 255, 0, 0]) > 600);
    }
}
