//! Adaptive quantization: a QP for each quantization group (the area one
//! QP delta covers) from how busy its luma is. Flat areas, where the eye
//! (and SSIM) sees every step, get a lower QP; textured ones, which hide
//! error, a higher one. A group's detail is the mean of its 8x8 blocks'
//! log energies, so what counts is how much of the group is busy: a group
//! that one edge crosses is still mostly flat and is coded as such, where
//! its summed energy would call it texture. The QP moves by the strength
//! times how far the group sits from the picture's mean, so the picture's
//! overall level stays near the QP asked for.

use super::Settings;
use super::search::Plane;

/// The side of the blocks a group's detail is measured by.
const BLOCK: usize = 8;

/// Added to a block's energy (its squared deviations summed, at 8 bits):
/// below a deviation of about 4 a sample, blocks count as equally flat.
/// Without it the faintest noise sets the scale, and bits go to skies no
/// measure sees improve.
const ENERGY_FLOOR: f64 = 1000.0;

/// How much a group's brightness counts beside its detail, in doublings
/// of energy from black to mid gray: the eye (and SSIMULACRA2's
/// cube-root scale) sees an error of one step better in the dark.
const BRIGHTNESS_WEIGHT: f64 = 0.7;

/// The QPs of a picture's quantization groups.
pub struct QpMap {
    pub qps: Vec<i32>,
    /// A group's size (log2) and the groups across.
    pub log2: u32,
    pub wide: usize,
}

impl QpMap {
    /// The QP of the group at luma (x, y), or for a block larger than a
    /// group (`log2` above the group's), the mean of the groups it covers.
    pub fn at(&self, x: usize, y: usize, log2: u32) -> i32 {
        let (gx, gy) = (x >> self.log2, y >> self.log2);
        if log2 <= self.log2 {
            return self.qps[gy * self.wide + gx];
        }
        let span = 1usize << (log2 - self.log2);
        let high = self.qps.len() / self.wide;
        let (mut sum, mut count) = (0, 0);
        for row in gy..(gy + span).min(high) {
            for column in gx..(gx + span).min(self.wide) {
                sum += self.qps[row * self.wide + column];
                count += 1;
            }
        }
        (sum + count / 2) / count.max(1)
    }
}

/// The QP of each quantization group, in raster order.
pub fn qp_map(settings: &Settings, source: &[Plane; 3]) -> QpMap {
    let log2 = settings.ctb_log2 - settings.qp_delta_depth.unwrap_or(0);
    let size = 1usize << log2;
    let (wide, high) = (
        settings.coded_width.div_ceil(size),
        settings.coded_height.div_ceil(size),
    );
    let strength = settings.aq_strength;
    if strength == 0.0 || settings.qp_delta_depth.is_none() {
        return QpMap {
            qps: vec![settings.qp; wide * high],
            log2,
            wide,
        };
    }
    let luma = &source[0];
    // Energies and sums at 8 bits' scale, whatever the depth.
    let step = f64::from(1u32 << (settings.bit_depth - 8));
    let mut details = Vec::with_capacity(wide * high);
    for group_y in 0..high {
        for group_x in 0..wide {
            let (x, y) = (group_x * size, group_y * size);
            let (mut detail, mut brightness, mut count) = (0.0, 0.0, 0.0);
            for block_y in (y..(y + size).min(luma.height)).step_by(BLOCK) {
                for block_x in (x..(x + size).min(luma.width)).step_by(BLOCK) {
                    let (mean, energy) = block_statistics(luma, block_x, block_y);
                    detail += (energy / (step * step) + ENERGY_FLOOR).log2();
                    brightness += mean / step;
                    count += 1.0;
                }
            }
            details.push((detail + BRIGHTNESS_WEIGHT * brightness / 128.0) / count);
        }
    }
    let mean = details.iter().sum::<f64>() / details.len() as f64;
    let qps = details
        .iter()
        .map(|&detail| {
            let offset = (strength * (detail - mean)).clamp(-12.0, 12.0);
            (f64::from(settings.qp) + offset).round().clamp(0.0, 51.0) as i32
        })
        .collect();
    QpMap { qps, log2, wide }
}

/// The mean of the luma block at (x, y) and the sum of its squared
/// deviations from it (coded sizes are whole blocks).
fn block_statistics(plane: &Plane, x: usize, y: usize) -> (f64, f64) {
    let (mut sum, mut squares) = (0u32, 0u64);
    for row in y..y + BLOCK {
        let start = row * plane.width + x;
        for &sample in &plane.samples[start..start + BLOCK] {
            let value = u32::from(sample);
            sum += value;
            squares += u64::from(value * value);
        }
    }
    let area = (BLOCK * BLOCK) as f64;
    let mean = f64::from(sum) / area;
    (mean, (squares as f64 - mean * mean * area).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The QPs of a 64 by 16 picture of four 16x16 groups, each filled by
    /// `sample(group, x, y)` at `bit_depth`.
    fn qps(bit_depth: u32, sample: impl Fn(usize, usize, usize) -> u16) -> Vec<i32> {
        let settings = Settings::new(64, 16, bit_depth, 30);
        let mut luma = Plane::new(64, 16);
        for y in 0..16 {
            for x in 0..64 {
                luma.samples[y * 64 + x] = sample(x / 16, x % 16, y) << (bit_depth - 8);
            }
        }
        let chroma = || Plane::new(32, 8);
        qp_map(&settings, &[luma, chroma(), chroma()]).qps
    }

    #[test]
    fn busy_groups_get_a_higher_qp_than_an_edge_and_flat_ones_the_lowest() {
        let picture = |group: usize, x: usize, y: usize| match group {
            // Flat; flat with noise under the floor; one edge; texture.
            0 => 100,
            1 => 100 + ((x + y) % 2) as u16,
            2 => 60 + 80 * u16::from(x >= 12),
            _ => 60 + 80 * ((x + y) % 2) as u16,
        };
        let found = qps(8, picture);
        assert_eq!(found[0], found[1], "{found:?}");
        assert!(found[1] < found[2] && found[2] < found[3], "{found:?}");
        // The same picture at 10 bits is quantized the same.
        assert_eq!(found, qps(10, picture));
    }

    #[test]
    fn an_even_picture_keeps_the_qp_asked_for() {
        assert_eq!(qps(8, |_, _, _| 200), [30; 4]);
    }

    #[test]
    fn dark_groups_get_a_lower_qp_than_bright_ones() {
        let found = qps(8, |group, _, _| [10, 90, 170, 250][group]);
        assert!(found[0] < found[3], "{found:?}");
    }
}
