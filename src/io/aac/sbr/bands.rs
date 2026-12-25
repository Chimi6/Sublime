//! The frequency band tables of band replication (ISO/IEC 14496-3,
//! 4.6.18.3): the master table a header's start and stop frequencies
//! make, the tables derived from it (high and low resolution, noise
//! floors, limiter bands) and the patches that copy the low band up.
//! Every count read from a header is checked before it sizes anything:
//! a header the standard forbids is an error, and band replication is
//! then off until the next header.

use super::tables::START_OFFSETS;

/// The most bands the master table has.
pub const MAX_MASTER: usize = 48;
/// The most bands the high-resolution table has.
pub const MAX_HIGH: usize = 48;
/// The most noise floor bands (4.6.18.3.6).
pub const MAX_NOISE: usize = 5;
/// The most patches the high band is made of.
pub const MAX_PATCHES: usize = 6;

/// What a header says of the bands. A change of any field rebuilds the
/// tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spectrum {
    pub start: u8,
    pub stop: u8,
    pub crossover: u8,
    pub scale: u8,
    pub alter: u8,
    pub noise_bands: u8,
}

impl Spectrum {
    /// A spectrum no header states: the next header always rebuilds.
    pub const NONE: Spectrum = Spectrum {
        start: u8::MAX,
        stop: u8::MAX,
        crossover: u8::MAX,
        scale: u8::MAX,
        alter: u8::MAX,
        noise_bands: u8::MAX,
    };
}

/// The tables band replication works by.
#[derive(Debug, Clone)]
pub struct Bands {
    /// The first QMF band of the master table, k0: the low bands the
    /// generator's predictors are made for.
    pub k0: usize,
    /// The first band replicated (kx) and how many are (M).
    pub kx: usize,
    pub m: usize,
    /// Band edges at high and low resolution; `high.len() - 1` bands.
    pub high: Vec<usize>,
    pub low: Vec<usize>,
    pub noise: Vec<usize>,
    pub limiter: Vec<usize>,
    /// Each patch's width and the first low band it copies.
    pub patch_widths: Vec<usize>,
    pub patch_starts: Vec<usize>,
}

/// Why the tables could not be made: the header is not one the
/// standard allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid;

/// `lrintf`: to the nearest integer, ties to even.
fn round(value: f32) -> i32 {
    value.round_ties_even() as i32
}

/// The widths of `count` bands spaced evenly in log frequency from
/// `start` to `stop` (4.6.18.3.2, the function behind table 4.83).
fn log_bands(start: i32, stop: i32, count: usize) -> Vec<i32> {
    let mut widths = Vec::with_capacity(count);
    let base = (stop as f32 / start as f32).powf(1.0 / count as f32);
    let mut product = start as f32;
    let mut previous = start;
    for _ in 1..count {
        product *= base;
        let present = round(product);
        widths.push(present - previous);
        previous = present;
    }
    widths.push(stop - previous);
    widths
}

/// The class of start offsets an output rate uses.
fn offset_class(rate: u32) -> Option<usize> {
    let class = match rate {
        16000 => 0,
        22050 => 1,
        24000 => 2,
        32000 => 3,
        44100 | 48000 | 64000 => 4,
        88200 | 96000 | 128000 | 176400 | 192000 => 5,
        _ => return None,
    };
    Some(class)
}

/// Adds up widths into edges from `first`: None when a width is not
/// positive.
fn accumulate(first: i32, widths: &[i32]) -> Option<Vec<i32>> {
    let mut edges = Vec::with_capacity(widths.len() + 1);
    edges.push(first);
    let mut edge = first;
    for width in widths {
        if *width <= 0 {
            return None;
        }
        edge += width;
        edges.push(edge);
    }
    Some(edges)
}

/// The master table (4.6.18.3.2): k0, k2 and the band edges.
fn master(rate: u32, spectrum: &Spectrum) -> Result<(i32, i32, Vec<i32>), Invalid> {
    let class = offset_class(rate).ok_or(Invalid)?;
    let floor: u32 = if rate < 32000 {
        3000
    } else if rate < 64000 {
        4000
    } else {
        5000
    };
    let start_min = (((floor << 7) + (rate >> 1)) / rate) as i32;
    let stop_min = (((floor << 8) + (rate >> 1)) / rate) as i32;
    let offsets = &START_OFFSETS[class];
    let k0 = start_min + i32::from(offsets[usize::from(spectrum.start & 15)]);
    let mut k2 = match spectrum.stop {
        0..=13 => {
            let mut widths = log_bands(stop_min, 64, 13);
            crate::order::sort(&mut widths);
            stop_min + widths[..usize::from(spectrum.stop)].iter().sum::<i32>()
        }
        14 => 2 * k0,
        15 => 3 * k0,
        _ => return Err(Invalid),
    };
    k2 = k2.min(64);
    let most = if rate <= 32000 {
        48
    } else if rate == 44100 {
        35
    } else {
        32
    };
    if k0 <= 0 || k2 - k0 > most {
        return Err(Invalid);
    }
    let crossover = i32::from(spectrum.crossover);
    let edges = if spectrum.scale == 0 {
        let step = i32::from(spectrum.alter) + 1;
        let count = ((k2 - k0 + (step & 2)) >> step) << 1;
        if count <= 0 || crossover >= count || count as usize > MAX_MASTER {
            return Err(Invalid);
        }
        let mut widths = vec![step; count as usize];
        let left = k2 - k0 - count * step;
        if left < 0 {
            widths[0] -= 1;
            if left < -1 {
                widths[1] -= 1;
            }
        } else if left > 0 {
            widths[count as usize - 1] += 1;
        }
        let mut edges = Vec::with_capacity(widths.len() + 1);
        let mut edge = k0;
        edges.push(edge);
        for width in widths {
            edge += width;
            edges.push(edge);
        }
        edges
    } else {
        let half_bands = 7 - i32::from(spectrum.scale);
        let two_regions = 49 * k2 > 110 * k0;
        let k1 = if two_regions { 2 * k0 } else { k2 };
        let first = round(half_bands as f32 * (k1 as f32 / k0 as f32).log2()) * 2;
        if first <= 0 || first as usize > MAX_MASTER {
            return Err(Invalid);
        }
        let mut low_widths = log_bands(k0, k1, first as usize);
        crate::order::sort(&mut low_widths);
        let widest_low = low_widths.last().copied().unwrap_or(0);
        let mut edges = accumulate(k0, &low_widths).ok_or(Invalid)?;
        if two_regions {
            let warp = if spectrum.alter != 0 {
                0.769_230_769_230_769_2_f64 as f32
            } else {
                1.0
            };
            let second = round(half_bands as f32 * warp * (k2 as f32 / k1 as f32).log2()) * 2;
            if second <= 0 || (first + second) as usize > MAX_MASTER {
                return Err(Invalid);
            }
            let mut high_widths = log_bands(k1, k2, second as usize);
            let narrowest = high_widths.iter().copied().min().unwrap_or(0);
            if narrowest < widest_low {
                crate::order::sort(&mut high_widths);
                let last = high_widths.len() - 1;
                let change =
                    (widest_low - high_widths[0]).min((high_widths[last] - high_widths[0]) >> 1);
                high_widths[0] += change;
                high_widths[last] -= change;
            }
            crate::order::sort(&mut high_widths);
            let high = accumulate(k1, &high_widths).ok_or(Invalid)?;
            edges.extend_from_slice(&high[1..]);
        }
        let count = edges.len() as i32 - 1;
        if count <= 0 || crossover >= count {
            return Err(Invalid);
        }
        edges
    };
    Ok((k0, k2, edges))
}

/// The patches (4.6.18.6.3, figure 4.46): runs of low bands copied up
/// to fill kx to kx + M.
fn patches(
    rate: u32,
    k0: i32,
    kx: i32,
    m: i32,
    master: &[i32],
) -> Result<(Vec<usize>, Vec<usize>), Invalid> {
    let last_master = master.len() as i32 - 1;
    let goal = ((1000 << 11) + (rate as i32 >> 1)) / rate as i32;
    let mut k = if goal < kx + m {
        master
            .iter()
            .position(|edge| *edge >= goal)
            .map_or(last_master, |position| position as i32)
    } else {
        last_master
    };
    let mut widths = Vec::new();
    let mut starts = Vec::new();
    let mut msb = k0;
    let mut usb = kx;
    let mut last_k = -1;
    let mut last_msb = -1;
    let mut turns = 0;
    loop {
        if k == last_k && msb == last_msb {
            return Err(Invalid);
        }
        turns += 1;
        if turns > 64 {
            return Err(Invalid);
        }
        last_k = k;
        last_msb = msb;
        let mut index = k;
        let (sb, odd) = loop {
            let sb = *master.get(index as usize).ok_or(Invalid)?;
            let odd = (sb + k0) & 1;
            if sb <= k0 - 1 + msb - odd {
                break (sb, odd);
            }
            index -= 1;
            if index < 0 {
                return Err(Invalid);
            }
        };
        if widths.len() >= MAX_PATCHES {
            return Err(Invalid);
        }
        let width = (sb - usb).max(0);
        let start = k0 - odd - width;
        if width > 0 {
            if start < 0 || start + width > k0 {
                return Err(Invalid);
            }
            widths.push(width as usize);
            starts.push(start as usize);
            usb = sb;
            msb = sb;
        } else {
            msb = kx;
        }
        let edge = *master.get(k as usize).ok_or(Invalid)?;
        if edge - sb < 3 {
            k = last_master;
        }
        if sb == kx + m {
            break;
        }
    }
    if widths.len() > 1 && widths.last().is_some_and(|width| *width < 3) {
        widths.pop();
        starts.pop();
    }
    Ok((widths, starts))
}

impl Bands {
    /// The tables a header's spectrum makes at the output rate `rate`.
    pub fn new(rate: u32, spectrum: &Spectrum, limiter_bands: u8) -> Result<Bands, Invalid> {
        let (k0, k2, master) = master(rate, spectrum)?;
        let crossover = usize::from(spectrum.crossover);
        let high: Vec<i32> = master.get(crossover..).ok_or(Invalid)?.to_vec();
        let high_count = high.len() - 1;
        if high_count == 0 || high_count > MAX_HIGH {
            return Err(Invalid);
        }
        let kx = high[0];
        let m = high[high_count] - kx;
        if kx + m > 64 || kx > 32 || m <= 0 {
            return Err(Invalid);
        }
        let low_count = high_count.div_ceil(2);
        let odd = high_count & 1;
        let mut low = Vec::with_capacity(low_count + 1);
        low.push(high[0]);
        for band in 1..=low_count {
            low.push(high[2 * band - odd]);
        }
        let ratio = (k2 as f32 / kx as f32).log2();
        let noise_count = round(f32::from(spectrum.noise_bands) * ratio).max(1) as usize;
        if noise_count > MAX_NOISE {
            return Err(Invalid);
        }
        let mut noise = Vec::with_capacity(noise_count + 1);
        noise.push(low[0]);
        let mut at = 0usize;
        for band in 1..=noise_count {
            at += (low_count - at) / (noise_count + 1 - band);
            noise.push(*low.get(at).ok_or(Invalid)?);
        }
        let (patch_widths, patch_starts) = patches(rate, k0, kx, m, &master)?;
        let to_usize = |edges: &[i32]| -> Vec<usize> {
            edges.iter().map(|edge| (*edge).max(0) as usize).collect()
        };
        let mut bands = Bands {
            k0: k0 as usize,
            kx: kx as usize,
            m: m as usize,
            high: to_usize(&high),
            low: to_usize(&low),
            noise: to_usize(&noise),
            limiter: Vec::new(),
            patch_widths,
            patch_starts,
        };
        bands.make_limiter(limiter_bands);
        Ok(bands)
    }

    /// The bands at low (0) or high (1) resolution.
    pub fn table(&self, high: bool) -> &[usize] {
        if high { &self.high } else { &self.low }
    }

    /// The count of bands at a resolution.
    pub fn count(&self, high: bool) -> usize {
        self.table(high).len() - 1
    }

    pub fn noise_count(&self) -> usize {
        self.noise.len() - 1
    }

    /// The limiter band table (4.6.18.3.5) for `limiter_bands` bands an
    /// octave (0: one band over everything).
    pub fn make_limiter(&mut self, limiter_bands: u8) {
        let low_count = self.low.len() - 1;
        if limiter_bands == 0 {
            self.limiter = vec![self.low[0], self.low[low_count]];
            return;
        }
        const WARPS: [f32; 3] = [1.327_151_7, 1.185_092_8, 1.119_871_6];
        let warp = WARPS[usize::from(limiter_bands.min(3)) - 1];
        let patch_count = self.patch_widths.len();
        let mut borders = Vec::with_capacity(patch_count + 1);
        borders.push(self.kx);
        for width in &self.patch_widths {
            let last = borders.last().copied().unwrap_or(0);
            borders.push(last + width);
        }
        let mut table: Vec<usize> = self.low.clone();
        if patch_count > 1 {
            table.extend_from_slice(&borders[1..patch_count]);
        }
        table.sort_unstable();
        let is_border = |value: usize| borders.contains(&value);
        let mut count = (low_count + patch_count).saturating_sub(1);
        let mut input = 1usize;
        let mut output = 0usize;
        while output < count {
            let (Some(next), Some(current)) =
                (table.get(input).copied(), table.get(output).copied())
            else {
                break;
            };
            if next as f32 >= current as f32 * warp {
                output += 1;
                table[output] = next;
                input += 1;
            } else if next == current || !is_border(next) {
                input += 1;
                count -= 1;
            } else if !is_border(current) {
                table[output] = next;
                input += 1;
                count -= 1;
            } else {
                output += 1;
                table[output] = next;
                input += 1;
            }
        }
        table.truncate(count + 1);
        self.limiter = table;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_common_header_makes_tables() {
        // libfdk_aac at 44.1 kHz: start 5, stop 9, crossover 0, the
        // default scale.
        let spectrum = Spectrum {
            start: 5,
            stop: 9,
            crossover: 0,
            scale: 2,
            alter: 1,
            noise_bands: 2,
        };
        let bands = Bands::new(44100, &spectrum, 2).unwrap();
        assert!(bands.k0 <= bands.kx);
        assert_eq!(bands.kx + bands.m, *bands.high.last().unwrap());
        assert!(bands.high.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(bands.low[0], bands.kx);
        let patched: usize = bands.patch_widths.iter().sum();
        assert_eq!(bands.kx + patched, bands.kx + bands.m);
        assert!(bands.limiter.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn a_header_out_of_range_is_refused() {
        let spectrum = Spectrum {
            start: 15,
            stop: 0,
            crossover: 7,
            scale: 0,
            alter: 0,
            noise_bands: 3,
        };
        assert!(Bands::new(48000, &spectrum, 2).is_err());
        assert!(Bands::new(14700, &spectrum, 2).is_err());
    }
}
