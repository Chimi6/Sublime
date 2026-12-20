//! How a CELT frame's bits are shared among its bands (RFC 6716,
//! section 4.3.3): nothing of it is sent but a few adjustments, so the
//! decoder repeats the encoder's arithmetic to the bit. Everything here
//! counts in eighths of a bit.

use super::{BAND_EDGES, BANDS};
use crate::io::opus::range::RangeDecoder;
use crate::io::opus::tables::{
    CELT_BAND_ALLOCATION, CELT_CACHE_BITS, CELT_CACHE_INDEX, CELT_LOG_N, CELT_LOG2_FRAC,
};

/// Fractional bits of every count here: eighths.
pub const BIT_RESOLUTION: i32 = 3;
/// The most bits of fine energy a band gets.
pub const MAX_FINE_BITS: i32 = 8;
const FINE_OFFSET: i32 = 21;
/// The steps between two rows of the allocation table.
const ALLOCATION_STEPS: i32 = 6;

const ALLOCATION_ROWS: usize = 11;

/// A band's row of the pulse cache at frame size `size_shift` (-1 to
/// 3): its length, then the bits each pulse count costs, less one.
pub fn cache_row(band: usize, size_shift: i32) -> &'static [u8] {
    let row = (size_shift + 1).clamp(0, 4) as usize;
    let start = CELT_CACHE_INDEX[row * BANDS + band].max(0) as usize;
    CELT_CACHE_BITS.get(start..).unwrap_or(&[0])
}

fn cached(cache: &[u8], index: usize) -> i32 {
    i32::from(cache.get(index).copied().unwrap_or(0))
}

/// The pulses a pseudo-count stands for.
pub fn pulses_of(pseudo: i32) -> i32 {
    if pseudo < 8 {
        pseudo
    } else {
        (8 + (pseudo & 7)) << ((pseudo >> 3) - 1)
    }
}

/// The pseudo-count of pulses `bits` pays for in `band`.
pub fn bits_to_pulses(band: usize, size_shift: i32, bits: i32) -> i32 {
    let cache = cache_row(band, size_shift);
    let mut low = 0i32;
    let mut high = cached(cache, 0);
    let bits = bits - 1;
    for _ in 0..6 {
        let middle = (low + high + 1) >> 1;
        if cached(cache, middle as usize) >= bits {
            high = middle;
        } else {
            low = middle;
        }
    }
    let below = if low == 0 {
        -1
    } else {
        cached(cache, low as usize)
    };
    if bits - below <= cached(cache, high as usize) - bits {
        low
    } else {
        high
    }
}

/// The bits a pseudo-count of pulses costs in `band`.
pub fn pulses_to_bits(band: usize, size_shift: i32, pulses: i32) -> i32 {
    if pulses == 0 {
        return 0;
    }
    cached(cache_row(band, size_shift), pulses as usize) + 1
}

/// What the allocation settles for a frame.
pub struct Allocation {
    /// Bits for each band's shape.
    pub pulses: [i32; BANDS],
    /// Whole bits of fine energy for each band and channel.
    pub fine_bits: [i32; BANDS],
    /// Whether a band takes its last fine bit early when bits are left.
    pub fine_priority: [i32; BANDS],
    /// Bands from here up are coded as one channel and a direction.
    pub intensity: i32,
    pub dual_stereo: bool,
    /// Bits left over for the bands to share as they are decoded.
    pub balance: i32,
    /// Bands from here up are not coded at all.
    pub coded_bands: usize,
}

/// What the frame says before its bands are allocated.
pub struct Request<'a> {
    pub start: usize,
    pub end: usize,
    /// Bits each band was boosted by.
    pub offsets: &'a [i32; BANDS],
    /// The most bits each band can use.
    pub caps: &'a [i32; BANDS],
    pub trim: i32,
    pub total: i32,
    pub channels: usize,
    pub size_shift: i32,
}

fn width(band: usize) -> i32 {
    i32::from(BAND_EDGES[band + 1]) - i32::from(BAND_EDGES[band])
}

fn edge(band: usize) -> i32 {
    i32::from(BAND_EDGES[band])
}

/// Shares `request.total` among the bands, reading the few decisions
/// the frame carries (bands skipped, the intensity band, dual stereo).
pub fn allocate(request: &Request<'_>, range: &mut RangeDecoder<'_>) -> Allocation {
    let start = request.start;
    let end = request.end;
    let channels = request.channels as i32;
    let size_shift = request.size_shift;
    let mut total = request.total.max(0);
    let mut skip_start = start;
    // A bit is kept back to say where skipping stops.
    let skip_reserve = if total >= 1 << BIT_RESOLUTION {
        1 << BIT_RESOLUTION
    } else {
        0
    };
    total -= skip_reserve;
    let mut intensity_reserve = 0;
    let mut dual_reserve = 0;
    if channels == 2 {
        intensity_reserve = i32::from(CELT_LOG2_FRAC[(end - start).min(23)]);
        if intensity_reserve > total {
            intensity_reserve = 0;
        } else {
            total -= intensity_reserve;
            dual_reserve = if total >= 1 << BIT_RESOLUTION {
                1 << BIT_RESOLUTION
            } else {
                0
            };
            total -= dual_reserve;
        }
    }
    let mut thresholds = [0i32; BANDS];
    let mut trim_offsets = [0i32; BANDS];
    for band in start..end {
        let band_width = width(band);
        // Below this a band surely gets no pulse.
        let wide = ((3 * band_width) << size_shift << BIT_RESOLUTION) >> 4;
        thresholds[band] = (channels << BIT_RESOLUTION).max(wide);
        // The tilt of the allocation.
        let tilt = channels
            * band_width
            * (request.trim - 5 - size_shift)
            * (end as i32 - band as i32 - 1)
            * (1 << (size_shift + BIT_RESOLUTION));
        trim_offsets[band] = tilt >> 6;
        if band_width << size_shift == 1 {
            trim_offsets[band] -= channels << BIT_RESOLUTION;
        }
    }
    let row_bits = |row: usize, band: usize| -> i32 {
        let per_sample = i32::from(CELT_BAND_ALLOCATION[row * BANDS + band]);
        (channels * width(band) * per_sample) << size_shift >> 2
    };
    // The two rows of the table the total falls between.
    let mut low = 1i32;
    let mut high = ALLOCATION_ROWS as i32 - 1;
    while low <= high {
        let middle = (low + high) >> 1;
        let mut done = false;
        let mut sum = 0;
        for band in (start..end).rev() {
            let mut bits = row_bits(middle as usize, band);
            if bits > 0 {
                bits = (bits + trim_offsets[band]).max(0);
            }
            bits += request.offsets[band];
            if bits >= thresholds[band] || done {
                done = true;
                sum += bits.min(request.caps[band]);
            } else if bits >= channels << BIT_RESOLUTION {
                sum += channels << BIT_RESOLUTION;
            }
        }
        if sum > total {
            high = middle - 1;
        } else {
            low = middle + 1;
        }
    }
    let high_row = low;
    let low_row = low - 1;
    let mut bits1 = [0i32; BANDS];
    let mut bits2 = [0i32; BANDS];
    for band in start..end {
        let mut first = row_bits(low_row.max(0) as usize, band);
        let mut second = if high_row >= ALLOCATION_ROWS as i32 {
            request.caps[band]
        } else {
            row_bits(high_row as usize, band)
        };
        if first > 0 {
            first = (first + trim_offsets[band]).max(0);
        }
        if second > 0 {
            second = (second + trim_offsets[band]).max(0);
        }
        if low_row > 0 {
            first += request.offsets[band];
        }
        second += request.offsets[band];
        if request.offsets[band] > 0 {
            skip_start = band;
        }
        bits1[band] = first;
        bits2[band] = (second - first).max(0);
    }
    interpolate(
        request,
        range,
        Interpolation {
            skip_start,
            bits1,
            bits2,
            thresholds,
            total,
            skip_reserve,
            intensity_reserve,
            dual_reserve,
        },
    )
}

struct Interpolation {
    skip_start: usize,
    bits1: [i32; BANDS],
    bits2: [i32; BANDS],
    thresholds: [i32; BANDS],
    total: i32,
    skip_reserve: i32,
    intensity_reserve: i32,
    dual_reserve: i32,
}

fn interpolate(
    request: &Request<'_>,
    range: &mut RangeDecoder<'_>,
    given: Interpolation,
) -> Allocation {
    let start = request.start;
    let end = request.end;
    let channels = request.channels as i32;
    let size_shift = request.size_shift;
    let caps = request.caps;
    let Interpolation {
        skip_start,
        bits1,
        bits2,
        thresholds,
        mut total,
        skip_reserve,
        mut intensity_reserve,
        mut dual_reserve,
    } = given;
    let floor = channels << BIT_RESOLUTION;
    let stereo = i32::from(channels > 1);
    let log_blocks = size_shift << BIT_RESOLUTION;
    let mut bits = [0i32; BANDS];
    let mut fine_bits = [0i32; BANDS];
    let mut fine_priority = [0i32; BANDS];
    let mut low = 0i32;
    let mut high = 1 << ALLOCATION_STEPS;
    for _ in 0..ALLOCATION_STEPS {
        let middle = (low + high) >> 1;
        let mut sum = 0;
        let mut done = false;
        for band in (start..end).rev() {
            let wanted = bits1[band] + ((middle * bits2[band]) >> ALLOCATION_STEPS);
            if wanted >= thresholds[band] || done {
                done = true;
                sum += wanted.min(caps[band]);
            } else if wanted >= floor {
                sum += floor;
            }
        }
        if sum > total {
            high = middle;
        } else {
            low = middle;
        }
    }
    let mut sum = 0;
    let mut done = false;
    for band in (start..end).rev() {
        let mut wanted = bits1[band] + ((low * bits2[band]) >> ALLOCATION_STEPS);
        if wanted < thresholds[band] && !done {
            wanted = if wanted >= floor { floor } else { 0 };
        } else {
            done = true;
        }
        wanted = wanted.min(caps[band]);
        bits[band] = wanted;
        sum += wanted;
    }
    // Which bands to skip, from the top down.
    let mut coded_bands = end;
    loop {
        let band = coded_bands - 1;
        if band <= skip_start {
            // The bit kept to end the skipping is given back.
            total += skip_reserve;
            break;
        }
        let mut left = total - sum;
        let span = (edge(coded_bands) - edge(start)).max(1);
        let per_coefficient = left / span;
        left -= span * per_coefficient;
        let remainder = (left - (edge(band) - edge(start))).max(0);
        let band_width = edge(coded_bands) - edge(band);
        let mut band_bits = bits[band] + per_coefficient * band_width + remainder;
        if band_bits >= thresholds[band].max(floor + (1 << BIT_RESOLUTION)) {
            if range.bit_logp(1) {
                break;
            }
            sum += 1 << BIT_RESOLUTION;
            band_bits -= 1 << BIT_RESOLUTION;
        }
        sum -= bits[band] + intensity_reserve;
        if intensity_reserve > 0 {
            intensity_reserve = i32::from(CELT_LOG2_FRAC[(band - start).min(23)]);
        }
        sum += intensity_reserve;
        if band_bits >= floor {
            sum += floor;
            bits[band] = floor;
        } else {
            bits[band] = 0;
        }
        coded_bands -= 1;
    }
    let mut intensity = 0i32;
    let mut dual_stereo = false;
    if intensity_reserve > 0 {
        let choices = (coded_bands + 1 - start) as u32;
        intensity = start as i32 + range.uint(choices) as i32;
    }
    if intensity <= start as i32 {
        total += dual_reserve;
        dual_reserve = 0;
    }
    if dual_reserve > 0 {
        dual_stereo = range.bit_logp(1);
    }
    // What is left goes to the coded bands, by width.
    let mut left = total - sum;
    let span = (edge(coded_bands) - edge(start)).max(1);
    let per_coefficient = left / span;
    left -= span * per_coefficient;
    for (band, value) in bits.iter_mut().enumerate().take(coded_bands).skip(start) {
        *value += per_coefficient * width(band);
    }
    for (band, value) in bits.iter_mut().enumerate().take(coded_bands).skip(start) {
        let extra = left.min(width(band));
        *value += extra;
        left -= extra;
    }
    let mut balance = 0;
    for band in start..coded_bands {
        let band_width = width(band);
        let samples = band_width << size_shift;
        let mut excess;
        bits[band] += balance;
        if samples > 1 {
            excess = (bits[band] - caps[band]).max(0);
            bits[band] -= excess;
            // The extra degree of freedom of a stereo band.
            let coupled = channels == 2 && samples > 2 && !dual_stereo && (band as i32) < intensity;
            let freedom = channels * samples + i32::from(coupled);
            let log_freedom = freedom * (i32::from(CELT_LOG_N[band]) + log_blocks);
            let mut offset = (log_freedom >> 1) - freedom * FINE_OFFSET;
            if samples == 2 {
                offset += (freedom << BIT_RESOLUTION) >> 2;
            }
            if bits[band] + offset < (freedom * 2) << BIT_RESOLUTION {
                offset += log_freedom >> 2;
            } else if bits[band] + offset < (freedom * 3) << BIT_RESOLUTION {
                offset += log_freedom >> 3;
            }
            let rounded = bits[band] + offset + (freedom << (BIT_RESOLUTION - 1));
            fine_bits[band] = (rounded / (freedom << BIT_RESOLUTION)).max(0);
            if channels * fine_bits[band] > (bits[band] >> BIT_RESOLUTION) {
                fine_bits[band] = bits[band] >> stereo >> BIT_RESOLUTION;
            }
            fine_bits[band] = fine_bits[band].min(MAX_FINE_BITS);
            let covered = fine_bits[band] * (freedom << BIT_RESOLUTION) >= bits[band] + offset;
            fine_priority[band] = i32::from(covered);
            bits[band] -= (channels * fine_bits[band]) << BIT_RESOLUTION;
        } else {
            // One sample: all goes to fine energy but a sign.
            excess = (bits[band] - (channels << BIT_RESOLUTION)).max(0);
            bits[band] -= excess;
            fine_bits[band] = 0;
            fine_priority[band] = 1;
        }
        if excess > 0 {
            let room = MAX_FINE_BITS - fine_bits[band];
            let extra_fine = (excess >> (stereo + BIT_RESOLUTION)).min(room);
            fine_bits[band] += extra_fine;
            let extra_bits = (extra_fine * channels) << BIT_RESOLUTION;
            fine_priority[band] = i32::from(extra_bits >= excess - balance);
            excess -= extra_bits;
        }
        balance = excess;
    }
    // A skipped band spends all it has on fine energy.
    for band in coded_bands..end {
        fine_bits[band] = bits[band] >> stereo >> BIT_RESOLUTION;
        bits[band] = 0;
        fine_priority[band] = i32::from(fine_bits[band] < 1);
    }
    Allocation {
        pulses: bits,
        fine_bits,
        fine_priority,
        intensity,
        dual_stereo,
        balance,
        coded_bands,
    }
}
