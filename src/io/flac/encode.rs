//! Encoding FLAC frames. A frame is coded on its own: each channel (and,
//! for stereo, the mid and side of the pair) is tried as a constant, a
//! fixed predictor, and linear predictors fitted under one or more
//! windows; the cheapest is kept, and the cheapest pairing of the four
//! stereo candidates. What an effort level buys is how much is tried.
//! The streams are subset streams: any decoder plays them.

use super::bits::BitWriter;
use super::crc::{crc8, crc16};
use super::lpc::{self, Covariance, MAX_ORDER, Predictors, Quantized, Window};
use super::rice::{self, RicePlan, RiceSearch, fold, rough_bits};
use crate::format::Effort;
use std::sync::{Arc, Mutex};

/// What an encoder tries.
#[derive(Debug, Clone, PartialEq)]
pub struct Params {
    /// Samples a frame.
    pub block_size: usize,
    /// The longest linear predictor tried; zero for fixed predictors
    /// only.
    pub max_order: usize,
    /// The windows a predictor is fitted under: each costs one more
    /// analysis of the block.
    pub windows: Vec<Window>,
    /// Further fits made from the windows' at no cost: the
    /// autocorrelation under the first window of a pair less that under
    /// the second, which is nearly that of the block with the second
    /// window's part cut out.
    pub differences: Vec<(usize, usize)>,
    /// How many predictors are run and coded to be compared, of those
    /// the fits offer: the ones expected cheapest.
    pub orders_tried: usize,
    /// The finest Rice partitioning tried.
    pub max_partition_order: u32,
    /// Whether every stereo pairing is compared by its coded size (all
    /// four channels coded with one fit, then the two of the cheapest
    /// pairing thoroughly); otherwise the pairing is picked from a cheap
    /// estimate and only its two channels are coded.
    pub full_stereo: bool,
    /// Where the pairing is estimated: how near the second cheapest
    /// pairing's estimate may be to the cheapest's, in 1024ths of it,
    /// for the estimate not to be trusted; the channels of both are
    /// then coded and the sizes compared. Zero trusts it always.
    pub close_pairings: u64,
}

impl Params {
    /// The parameters for an effort level and a stream. Blocks and
    /// predictors stay within the subset: 4608 samples and order 12 up
    /// to 48 kHz, 16384 and 32 above.
    pub fn new(effort: Effort, sample_rate: u32) -> Params {
        let high_rate = sample_rate > 48_000;
        let tukey = Window::Tukey(0.5);
        let halves = [
            Window::Partial {
                start: 0.0,
                end: 0.5,
                taper: 0.5,
            },
            Window::Partial {
                start: 0.5,
                end: 1.0,
                taper: 0.5,
            },
        ];
        let third = 1.0 / 3.0;
        let thirds = [
            Window::Partial {
                start: 0.0,
                end: third,
                taper: 0.5,
            },
            Window::Partial {
                start: third,
                end: 2.0 * third,
                taper: 0.5,
            },
            Window::Partial {
                start: 2.0 * third,
                end: 1.0,
                taper: 0.5,
            },
        ];
        match effort {
            Effort::Fast => Params {
                block_size: if high_rate { 4608 } else { 2304 },
                max_order: 0,
                windows: Vec::new(),
                differences: Vec::new(),
                orders_tried: 1,
                max_partition_order: 4,
                full_stereo: false,
                close_pairings: 0,
            },
            Effort::Balanced => Params {
                block_size: if high_rate { 8192 } else { 4096 },
                max_order: 12,
                windows: vec![tukey],
                differences: Vec::new(),
                orders_tried: 1,
                max_partition_order: 6,
                full_stereo: false,
                close_pairings: 64,
            },
            Effort::Max => {
                // The whole block, each half, each third, and the block
                // with each third cut out: nine fits, of which the three
                // expected cheapest are run.
                let mut windows = vec![tukey];
                windows.extend(halves);
                windows.extend(thirds);
                for part in 0..3 {
                    windows.push(Window::Punchout {
                        start: f64::from(part) * third,
                        end: f64::from(part + 1) * third,
                        taper: 0.1,
                    });
                }
                Params {
                    block_size: if high_rate { 8192 } else { 4096 },
                    // Past 48 kHz the subset allows predictors of up to
                    // 32 coefficients, and sixteen make the two 96 kHz
                    // recordings tried 0.13% and 0.05% smaller, for a
                    // fifth more time, which is the margin over
                    // `flac -8` there: twelve at every rate.
                    max_order: 12,
                    windows,
                    differences: Vec::new(),
                    orders_tried: 3,
                    max_partition_order: 6,
                    full_stereo: true,
                    close_pairings: 0,
                }
            }
        }
    }
}

/// How a channel's samples are coded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Constant,
    Verbatim,
    Fixed(usize),
    Linear(Quantized),
}

/// The cheapest coding found for one channel of a frame.
struct Choice {
    kind: Kind,
    /// Zero bits every sample ends in, shifted out before coding.
    wasted: u32,
    /// The subframe's whole size.
    bits: u64,
    plan: RicePlan,
    folded: Vec<u32>,
}

impl Choice {
    fn new() -> Choice {
        Choice {
            kind: Kind::Verbatim,
            wasted: 0,
            bits: u64::MAX,
            plan: RicePlan::new(),
            folded: Vec::new(),
        }
    }
}

/// One channel's samples as the encoder works on them, and its choice.
struct Plane {
    samples: Vec<i32>,
    /// The wasted bits `samples` have been shifted down by.
    shifted: u32,
    choice: Choice,
}

/// The windows for one block length.
struct Weights {
    length: usize,
    tables: Vec<Vec<f64>>,
}

/// The window tables of a stream's block lengths, made once and shared
/// by every encoder of the stream: with nine windows they are most of
/// what an encoder holds, and each thread has an encoder.
#[derive(Clone, Default)]
pub struct WindowCache {
    made: Arc<Mutex<Vec<Arc<Weights>>>>,
}

impl WindowCache {
    /// The most block lengths kept: a stream's own and its last, shorter
    /// block, with room to spare.
    const KEPT: usize = 4;

    fn get(&self, length: usize, windows: &[Window]) -> Arc<Weights> {
        let make = || {
            let tables = windows
                .iter()
                .map(|window| window.weights(length))
                .collect();
            Arc::new(Weights { length, tables })
        };
        // A lock another thread died holding: the tables are made here
        // and not shared.
        let Ok(mut made) = self.made.lock() else {
            return make();
        };
        if let Some(found) = made.iter().find(|weights| weights.length == length) {
            return Arc::clone(found);
        }
        let weights = make();
        if made.len() >= WindowCache::KEPT {
            made.remove(1);
        }
        made.push(Arc::clone(&weights));
        weights
    }
}

/// Encodes the frames of one stream; holds every buffer a frame needs,
/// so a thread keeps one and allocates nothing per frame.
pub struct FrameEncoder {
    params: Params,
    channels: usize,
    bits: u32,
    sample_rate: u32,
    /// The stream's channels, then (for stereo) mid and side.
    planes: Vec<Plane>,
    weights: Vec<Arc<Weights>>,
    cache: WindowCache,
    windowed: Vec<f64>,
    /// Each window's autocorrelation of the plane being chosen for.
    lags: Vec<[f64; MAX_ORDER + 1]>,
    /// The cheapest rough cost of a candidate for that plane.
    screen: u64,
    /// Each fit's best order and its expected cost, cheapest first.
    ranked: Vec<(f64, usize, usize)>,
    covariance: Covariance,
    predictors: Predictors,
    residual: Vec<i32>,
    trial_folded: Vec<u32>,
    trial_plan: RicePlan,
    search: RiceSearch,
    writer: BitWriter,
}

/// The precision coefficients are quantised to: libFLAC's rule, which
/// keeps 16-bit streams decodable in 32-bit arithmetic.
fn precision_for(bits: u32, block_size: usize, order: usize) -> u32 {
    let wanted = if bits < 16 {
        (2 + bits / 2).max(5)
    } else if bits == 16 || bits == 17 {
        match block_size {
            0..=192 => 7,
            193..=384 => 8,
            385..=576 => 9,
            577..=1152 => 10,
            1153..=2304 => 11,
            2305..=4608 => 12,
            _ => 13,
        }
    } else {
        match block_size {
            0..=384 => 13,
            385..=1152 => 14,
            _ => 15,
        }
    };
    if bits <= 17 {
        let room = 32 - bits - order.max(1).ilog2();
        return wanted.min(room).max(5);
    }
    wanted
}

/// The sums of the absolute residuals the fixed predictors of orders 0
/// to 4 leave over `samples[4..]`. Samples of at most 27 bits leave
/// residuals that fit 32, so the arithmetic is 32-bit and in vector
/// lanes, summed in runs short enough that a lane's sum fits 32 bits
/// too; wider samples take the 64-bit path.
fn fixed_sums(samples: &[i32], bits: u32) -> [u64; 5] {
    let mut sums = [0u64; 5];
    if samples.len() < 5 {
        return sums;
    }
    let length = samples.len();
    if bits <= 27 {
        // A residual is under 2^(bits + 4).
        let run = 1usize << (28 - bits).min(10);
        let current = samples[4..].chunks(run);
        let first = samples[3..length - 1].chunks(run);
        let second = samples[2..length - 2].chunks(run);
        let third = samples[1..length - 3].chunks(run);
        let fourth = samples[..length - 4].chunks(run);
        let runs = current.zip(first).zip(second).zip(third).zip(fourth);
        for ((((current, first), second), third), fourth) in runs {
            let mut part = [0u32; 5];
            let together = current.iter().zip(first).zip(second).zip(third).zip(fourth);
            for ((((current, first), second), third), fourth) in together {
                let one = current - first;
                let before_one = first - second;
                let two = one - before_one;
                let before_two = before_one - (second - third);
                let three = two - before_two;
                let before_three = before_two - ((second - third) - (third - fourth));
                let four = three - before_three;
                part[0] += current.unsigned_abs();
                part[1] += one.unsigned_abs();
                part[2] += two.unsigned_abs();
                part[3] += three.unsigned_abs();
                part[4] += four.unsigned_abs();
            }
            for (sum, part) in sums.iter_mut().zip(part) {
                *sum += u64::from(part);
            }
        }
        return sums;
    }
    let current = &samples[4..];
    let first = &samples[3..length - 1];
    let second = &samples[2..length - 2];
    let third = &samples[1..length - 3];
    let fourth = &samples[..length - 4];
    let together = current.iter().zip(first).zip(second).zip(third).zip(fourth);
    for ((((current, first), second), third), fourth) in together {
        let [current, first, second, third, fourth] =
            [*current, *first, *second, *third, *fourth].map(i64::from);
        let one = current - first;
        let two = one - (first - second);
        let three = two - (first - 2 * second + third);
        let four = three - (first - 3 * second + 3 * third - fourth);
        sums[0] += current.unsigned_abs();
        sums[1] += one.unsigned_abs();
        sums[2] += two.unsigned_abs();
        sums[3] += three.unsigned_abs();
        sums[4] += four.unsigned_abs();
    }
    sums
}

/// The residual of a fixed predictor of `order`, into `residual[order..]`.
/// False when a residual does not fit 32 bits (never for samples of at
/// most 27 bits, which take the 32-bit path).
fn fixed_residual(samples: &[i32], order: usize, bits: u32, residual: &mut [i32]) -> bool {
    if bits <= 27 {
        let length = samples.len();
        let target = &mut residual[order..length];
        let back = |steps: usize| &samples[order - steps..length - steps];
        match order {
            0 => target.copy_from_slice(samples),
            1 => {
                for ((slot, current), first) in target.iter_mut().zip(back(0)).zip(back(1)) {
                    *slot = current - first;
                }
            }
            2 => {
                let history = back(0).iter().zip(back(1)).zip(back(2));
                for (slot, ((current, first), second)) in target.iter_mut().zip(history) {
                    *slot = current - 2 * first + second;
                }
            }
            3 => {
                let history = back(0).iter().zip(back(1)).zip(back(2)).zip(back(3));
                for (slot, (((current, first), second), third)) in target.iter_mut().zip(history) {
                    *slot = current - 3 * (first - second) - third;
                }
            }
            _ => {
                let history = back(0)
                    .iter()
                    .zip(back(1))
                    .zip(back(2))
                    .zip(back(3))
                    .zip(back(4));
                for (slot, ((((current, first), second), third), fourth)) in
                    target.iter_mut().zip(history)
                {
                    *slot = current - 4 * (first + third) + 6 * second + fourth;
                }
            }
        }
        return true;
    }
    let mut fits = true;
    for index in order..samples.len() {
        let at = |back: usize| i64::from(samples[index - back]);
        let value = match order {
            0 => at(0),
            1 => at(0) - at(1),
            2 => at(0) - 2 * at(1) + at(2),
            3 => at(0) - 3 * at(1) + 3 * at(2) - at(3),
            _ => at(0) - 4 * at(1) + 6 * at(2) - 4 * at(3) + at(4),
        };
        fits &= value > i64::from(i32::MIN) && value <= i64::from(i32::MAX);
        residual[index] = value as i32;
    }
    fits
}

/// The most bytes a frame of `block` samples takes: its header, every
/// channel verbatim (a side channel has one bit more), its checksum.
pub fn frame_room(block: usize, channels: usize, bits: u32) -> usize {
    let subframe = (block * (bits as usize + 1)).div_ceil(8) + 8;
    16 + channels * subframe + 2
}

/// The cheapest and the second cheapest of the four stereo pairings,
/// each a cost and the pairing's code in a frame header.
fn rank(pairings: [(u64, u32); 4]) -> [(u64, u32); 2] {
    let mut best = pairings[0];
    let mut second = (u64::MAX, pairings[0].1);
    for pairing in &pairings[1..] {
        if pairing.0 < best.0 {
            second = best;
            best = *pairing;
        } else if pairing.0 < second.0 {
            second = *pairing;
        }
    }
    [best, second]
}

impl FrameEncoder {
    pub fn new(params: Params, channels: usize, bits: u32, sample_rate: u32) -> FrameEncoder {
        // A 32-bit stream's side channel would need 33 bits.
        let stereo = channels == 2 && bits < 32;
        // Every buffer is given its full size here, once: nothing grows
        // while frames are encoded, so nothing is copied to a larger
        // place and the memory an encoder holds is what it uses. (A
        // buffer no frame needs is never touched, and costs nothing.)
        let block = params.block_size;
        let planes = (0..channels + if stereo { 2 } else { 0 })
            .map(|_| Plane {
                samples: Vec::with_capacity(block),
                shifted: 0,
                choice: Choice {
                    folded: Vec::with_capacity(block),
                    ..Choice::new()
                },
            })
            .collect();
        let windowed = if params.max_order > 0 { block } else { 0 };
        let room = frame_room(block, channels, bits);
        FrameEncoder {
            params,
            channels,
            bits,
            sample_rate,
            planes,
            weights: Vec::new(),
            cache: WindowCache::default(),
            windowed: Vec::with_capacity(windowed),
            lags: Vec::new(),
            screen: u64::MAX,
            ranked: Vec::new(),
            covariance: Covariance::new(),
            predictors: Predictors::new(),
            residual: Vec::with_capacity(block),
            trial_folded: Vec::with_capacity(block),
            trial_plan: RicePlan::new(),
            search: RiceSearch::default(),
            writer: BitWriter::with_room(room),
        }
    }

    pub fn block_size(&self) -> usize {
        self.params.block_size
    }

    /// Takes its window tables from `cache`, shared with the stream's
    /// other encoders.
    pub fn sharing(mut self, cache: &WindowCache) -> FrameEncoder {
        self.cache = cache.clone();
        self
    }

    /// The index of the window tables for blocks of `length` samples.
    fn weights_for(&mut self, length: usize) -> usize {
        if let Some(index) = self.weights.iter().position(|set| set.length == length) {
            return index;
        }
        let weights = self.cache.get(length, &self.params.windows);
        // The stream's block length and its last, shorter block.
        if self.weights.len() >= 2 {
            self.weights.remove(1);
        }
        self.weights.push(weights);
        self.weights.len() - 1
    }

    /// Codes `self.residual[order..]` and keeps the result as `plane`'s
    /// choice when it is the cheapest so far; true when it was kept. A
    /// candidate whose residual is, by its sum alone, clearly larger than
    /// the best seen for the plane is dropped before the search for its
    /// partitions, which is most of a candidate's cost.
    fn consider(&mut self, plane: usize, kind: Kind, order: usize, header_bits: u64) -> bool {
        let block_size = self.planes[plane].samples.len();
        let bound = fold(&self.residual[order..block_size], &mut self.trial_folded);
        let sum = rice::sum(&self.trial_folded, bound);
        let rough = header_bits + rough_bits(sum, self.trial_folded.len() as u64);
        if rough > self.screen.saturating_add(self.screen / 64) {
            return false;
        }
        self.screen = self.screen.min(rough);
        self.search.plan(
            &self.trial_folded,
            bound,
            block_size,
            order,
            self.params.max_partition_order,
            &mut self.trial_plan,
        );
        let bits = header_bits + self.trial_plan.bits;
        let choice = &mut self.planes[plane].choice;
        if bits >= choice.bits {
            return false;
        }
        choice.bits = bits;
        choice.kind = kind;
        std::mem::swap(&mut choice.plan, &mut self.trial_plan);
        std::mem::swap(&mut choice.folded, &mut self.trial_folded);
        true
    }

    /// Finds the cheapest coding of plane `plane`, whose samples are
    /// `bits` wide.
    ///
    /// `thorough` tries everything the effort allows; otherwise one fit
    /// of the linear predictor is tried, which is enough to tell
    /// whether the plane belongs in the frame's stereo pairing. A plane
    /// may be chosen for again, thoroughly.
    fn choose(&mut self, plane: usize, bits: u32, thorough: bool) {
        let block_size = self.planes[plane].samples.len();
        let Plane {
            samples,
            shifted,
            choice,
        } = &mut self.planes[plane];
        if *shifted > 0 {
            for sample in samples.iter_mut() {
                *sample <<= *shifted;
            }
            *shifted = 0;
        }
        let first = samples[0];
        let mut union = 0i32;
        let mut varies = false;
        for sample in samples.iter() {
            union |= *sample;
            varies |= *sample != first;
        }
        choice.wasted = 0;
        if !varies {
            choice.kind = Kind::Constant;
            choice.bits = 8 + u64::from(bits);
            return;
        }
        let wasted = union.trailing_zeros();
        let mut bits = bits;
        if wasted > 0 {
            for sample in samples.iter_mut() {
                *sample >>= wasted;
            }
            bits -= wasted;
            choice.wasted = wasted;
            *shifted = wasted;
        }
        let head = 8 + u64::from(wasted);
        choice.kind = Kind::Verbatim;
        choice.bits = head + block_size as u64 * u64::from(bits);
        self.residual.clear();
        self.residual.resize(block_size, 0);
        if block_size <= 4 {
            return;
        }
        self.screen = u64::MAX;
        self.choose_linear(plane, bits, head, thorough);
        // The fixed predictor whose residual is smallest: tried last, so
        // that where a linear predictor is clearly better (most music)
        // it costs one pass and no search.
        let sums = fixed_sums(&self.planes[plane].samples, bits);
        let mut order = 0;
        for candidate in 1..5 {
            if sums[candidate] < sums[order] {
                order = candidate;
            }
        }
        if fixed_residual(&self.planes[plane].samples, order, bits, &mut self.residual) {
            let header = head + order as u64 * u64::from(bits);
            self.consider(plane, Kind::Fixed(order), order, header);
        }
    }

    /// Tries linear predictors for plane `plane`: under each window the
    /// order expected to be cheapest, then the orders around the best of
    /// those.
    fn choose_linear(&mut self, plane: usize, bits: u32, head: u64, thorough: bool) {
        let block_size = self.planes[plane].samples.len();
        let max_order = self.params.max_order.min(block_size - 1).min(MAX_ORDER);
        if max_order == 0 || block_size < 32 {
            return;
        }
        let weights = self.weights_for(block_size);
        self.lags.clear();
        let fits = if thorough {
            self.params.windows.len()
        } else {
            self.params.windows.len().min(1)
        };
        for window in 0..fits {
            // Only the part of the block the window covers is weighted
            // and summed: a window over a third costs a third.
            let (start, end) = self.params.windows[window].span(block_size);
            let table = &self.weights[weights].tables[window][start..end];
            let samples = &self.planes[plane].samples[start..end];
            self.windowed.clear();
            self.windowed.extend(
                samples
                    .iter()
                    .zip(table)
                    .map(|(sample, weight)| f64::from(*sample) * weight),
            );
            let mut lags = [0.0f64; MAX_ORDER + 1];
            lpc::autocorrelate(&self.windowed, end - start, max_order, &mut lags);
            self.lags.push(lags);
        }
        let differences = if thorough {
            self.params.differences.len()
        } else {
            0
        };
        for index in 0..differences {
            let (whole, part) = self.params.differences[index];
            let mut lags = self.lags[whole];
            for (lag, less) in lags.iter_mut().zip(&self.lags[part]) {
                *lag -= less;
            }
            self.lags.push(lags);
        }
        let overhead = f64::from(bits + precision_for(bits, block_size, max_order));
        if self.lags.len() == 1 {
            // One fit: its own error says which order to code.
            let lags = self.lags[0];
            if lags[0] <= 0.0 {
                return;
            }
            self.predictors.solve(&lags, max_order);
            if self.predictors.orders > 0 {
                let (expected, _) = self.predictors.best_order(block_size, overhead);
                self.try_linear(plane, bits, head, expected);
            }
            return;
        }
        // Several fits: each fit's error is measured under its own
        // window, so they cannot be compared with one another. What can
        // is the energy each predictor leaves over the whole block, which
        // the block's covariance gives exactly for a few hundred
        // multiplications a predictor, without running it. Every order
        // of every fit is ranked by that, and only the best few are
        // run and coded.
        let samples = &self.planes[plane].samples;
        self.windowed.clear();
        self.windowed
            .extend(samples.iter().map(|sample| f64::from(*sample)));
        self.covariance.measure(&self.windowed, max_order);
        self.ranked.clear();
        for fit in 0..self.lags.len() {
            let lags = self.lags[fit];
            if lags[0] <= 0.0 {
                continue;
            }
            self.predictors.solve(&lags, max_order);
            let mut best = (f64::MAX, 0);
            let orders = self.predictors.orders;
            // Every other order, and the longest.
            for order in 1..=orders {
                let real = &self.predictors.coefficients[order - 1][..order];
                let cost = self.covariance.expected_bits(real) + order as f64 * overhead;
                if cost < best.0 {
                    best = (cost, order);
                }
            }
            if best.1 > 0 {
                self.ranked.push((best.0, fit, best.1));
            }
        }
        for rank in 0..self.ranked.len().min(self.params.orders_tried) {
            let mut cheapest = rank;
            for later in rank + 1..self.ranked.len() {
                if self.ranked[later].0 < self.ranked[cheapest].0 {
                    cheapest = later;
                }
            }
            self.ranked.swap(rank, cheapest);
            let (_, fit, order) = self.ranked[rank];
            let lags = self.lags[fit];
            self.predictors.solve(&lags, max_order);
            if order <= self.predictors.orders {
                self.try_linear(plane, bits, head, order);
            }
        }
    }

    /// Quantises the predictor of `order`, codes its residual, and
    /// keeps it when it is the cheapest so far; true when it was kept.
    fn try_linear(&mut self, plane: usize, bits: u32, head: u64, order: usize) -> bool {
        let block_size = self.planes[plane].samples.len();
        let precision = precision_for(bits, block_size, order);
        let real = &self.predictors.coefficients[order - 1][..order];
        let Some(predictor) = lpc::quantize(real, precision) else {
            return false;
        };
        let samples = &self.planes[plane].samples;
        // Every sum of products, and the prediction taken from the
        // sample, must fit 32 bits for the narrow path to be exact.
        let reach = predictor.reach() << (bits - 1);
        let narrow = bits + precision + order.ilog2() <= 32
            && reach < 1 << 31
            && (reach >> predictor.shift) + (1 << (bits - 1)) < 1 << 31;
        if narrow {
            lpc::residual_narrow(samples, &predictor, &mut self.residual);
        } else if !lpc::residual_wide(samples, &predictor, &mut self.residual) {
            return false;
        }
        let header =
            head + order as u64 * u64::from(bits) + 4 + 5 + order as u64 * u64::from(precision);
        self.consider(plane, Kind::Linear(predictor), order, header)
    }

    /// Writes plane `plane`'s chosen subframe.
    fn write_subframe(&mut self, plane: usize, bits: u32) {
        let Plane {
            samples, choice, ..
        } = &self.planes[plane];
        let writer = &mut self.writer;
        let bits = bits - choice.wasted;
        let (code, order) = match &choice.kind {
            Kind::Constant => (0, 0),
            Kind::Verbatim => (1, 0),
            Kind::Fixed(order) => (8 + *order as u32, *order),
            Kind::Linear(predictor) => (31 + predictor.order as u32, predictor.order),
        };
        writer.write((code << 1) | u32::from(choice.wasted > 0), 8);
        if choice.wasted > 0 {
            writer.write_unary(choice.wasted - 1);
        }
        match &choice.kind {
            Kind::Constant => {
                writer.write_signed(i64::from(samples[0]), bits);
                return;
            }
            Kind::Verbatim => {
                for sample in samples {
                    writer.write_signed(i64::from(*sample), bits);
                }
                return;
            }
            _ => {}
        }
        for sample in &samples[..order] {
            writer.write_signed(i64::from(*sample), bits);
        }
        if let Kind::Linear(predictor) = &choice.kind {
            writer.write(predictor.precision - 1, 4);
            writer.write(predictor.shift, 5);
            for coefficient in &predictor.coefficients[..order] {
                writer.write(*coefficient as u32, predictor.precision);
            }
        }
        let plan = &choice.plan;
        let wide = plan.is_wide();
        writer.write(u32::from(wide), 2);
        writer.write(plan.partition_order, 4);
        let size = samples.len() >> plan.partition_order;
        let parameter_bits = if wide { 5 } else { 4 };
        writer.write_partitions(
            &choice.folded,
            &plan.parameters,
            parameter_bits,
            size,
            order,
            plan.bits,
        );
    }

    /// Encodes one frame: `interleaved` holds its samples, at most a
    /// block of whole frames. The frame's bytes are added to `output`.
    pub fn encode(&mut self, interleaved: &[i32], number: u64, output: &mut Vec<u8>) {
        let channels = self.channels;
        let block_size = interleaved.len() / channels;
        for plane in &mut self.planes {
            plane.shifted = 0;
        }
        if let ([left, right], true) = (&mut self.planes[..channels.min(2)], channels == 2) {
            left.samples.clear();
            right.samples.clear();
            let frames = interleaved.chunks_exact(2);
            left.samples.extend(frames.clone().map(|frame| frame[0]));
            right.samples.extend(frames.map(|frame| frame[1]));
        } else {
            for (channel, plane) in self.planes[..channels].iter_mut().enumerate() {
                plane.samples.clear();
                let frames = interleaved.chunks_exact(channels);
                plane.samples.extend(frames.map(|frame| frame[channel]));
            }
        }
        let stereo = self.planes.len() == channels + 2;
        let mut assignment = (channels - 1) as u32;
        if stereo {
            let in_pairing = |pairing: u32, plane: usize| match pairing {
                8 => plane == 0 || plane == 3,
                9 => plane == 3 || plane == 1,
                10 => plane == 2 || plane == 3,
                _ => plane < 2,
            };
            // The pairings, cheapest first, by what their channels cost
            // coded with one fit each (every pairing on an equal
            // footing), or by a cheap estimate that makes none of them.
            let [best, second] = if self.params.full_stereo {
                self.derive(true, true);
                for plane in 0..4 {
                    let extra = u32::from(plane == 3);
                    self.choose(plane, self.bits + extra, false);
                }
                rank(self.pairing_costs())
            } else {
                self.estimate_assignment()
            };
            assignment = best.1;
            let margin = best.0 / 1024 * self.params.close_pairings;
            let close = self.params.close_pairings > 0 && second.0 - best.0 <= margin;
            // Too close to call: the channels of both pairings are coded
            // thoroughly and the sizes compared. Otherwise only the
            // cheapest's are (and, where estimated, made).
            let wanted =
                |plane: usize| in_pairing(best.1, plane) || (close && in_pairing(second.1, plane));
            if !self.params.full_stereo {
                self.derive(wanted(2), wanted(3));
            }
            for plane in 0..4 {
                if wanted(plane) {
                    let extra = u32::from(plane == 3);
                    self.choose(plane, self.bits + extra, true);
                }
            }
            if close {
                let cost = |pairing: u32| {
                    (0..4)
                        .filter(|plane| in_pairing(pairing, *plane))
                        .map(|plane| self.planes[plane].choice.bits)
                        .sum::<u64>()
                };
                if cost(second.1) < cost(best.1) {
                    assignment = second.1;
                }
            }
        } else {
            for plane in 0..channels {
                self.choose(plane, self.bits, true);
            }
        }
        self.writer.clear();
        self.write_header(block_size, assignment, number);
        match assignment {
            8 => {
                self.write_subframe(0, self.bits);
                self.write_subframe(3, self.bits + 1);
            }
            9 => {
                self.write_subframe(3, self.bits + 1);
                self.write_subframe(1, self.bits);
            }
            10 => {
                self.write_subframe(2, self.bits);
                self.write_subframe(3, self.bits + 1);
            }
            _ => {
                for plane in 0..channels {
                    self.write_subframe(plane, self.bits);
                }
            }
        }
        self.writer.align();
        let checksum = crc16(&self.writer.bytes);
        self.writer.bytes.extend_from_slice(&checksum.to_be_bytes());
        output.extend_from_slice(&self.writer.bytes);
    }

    /// What each stereo pairing's two chosen subframes cost, and the
    /// pairing's code in a frame header.
    fn pairing_costs(&self) -> [(u64, u32); 4] {
        let cost = |plane: usize| self.planes[plane].choice.bits;
        [
            (cost(0) + cost(1), 1),
            (cost(0) + cost(3), 8),
            (cost(3) + cost(1), 9),
            (cost(2) + cost(3), 10),
        ]
    }

    /// Makes the mid and the side of a stereo pair, each if asked.
    fn derive(&mut self, mid: bool, side: bool) {
        let (pair, derived) = self.planes.split_at_mut(2);
        let [left, right] = pair else {
            return;
        };
        let [mid_plane, side_plane] = derived else {
            return;
        };
        let pairs = || left.samples.iter().zip(&right.samples);
        if mid {
            mid_plane.samples.clear();
            if self.bits <= 30 {
                let means = pairs().map(|(left, right)| (left + right) >> 1);
                mid_plane.samples.extend(means);
            } else {
                let means = pairs()
                    .map(|(left, right)| ((i64::from(*left) + i64::from(*right)) >> 1) as i32);
                mid_plane.samples.extend(means);
            }
        }
        if side {
            side_plane.samples.clear();
            side_plane
                .samples
                .extend(pairs().map(|(left, right)| left - right));
        }
    }

    /// Ranks the stereo pairings by the second-order fixed predictor's
    /// residual of each candidate, a cheap stand-in for coding all four:
    /// the cheapest and the second cheapest, each with its estimate.
    /// The side's residual is the left's less the right's and the mid's
    /// half their sum (but for the bit the halving drops), so one pass
    /// over the left and the right measures all four, before the mid
    /// and the side exist.
    fn estimate_assignment<'a>(&'a self) -> [(u64, u32); 2] {
        let left: &'a [i32] = &self.planes[0].samples;
        let right: &'a [i32] = &self.planes[1].samples;
        let length = left.len().min(right.len());
        // Left, right, mid, side.
        let mut cost = [0u64; 4];
        if length >= 3 && self.bits <= 27 {
            // 32-bit arithmetic is exact and goes in vector lanes, in
            // runs short enough that a lane's sum fits too (a residual
            // here is under 2^(bits + 3)).
            let run = 1usize << (28 - self.bits).min(10);
            let of = |samples: &'a [i32], back: usize| samples[2 - back..length - back].chunks(run);
            let lefts = of(left, 0).zip(of(left, 1)).zip(of(left, 2));
            let rights = of(right, 0).zip(of(right, 1)).zip(of(right, 2));
            for (((left, left_one), left_two), ((right, right_one), right_two)) in lefts.zip(rights)
            {
                let mut part = [0u32; 4];
                let lefts = left.iter().zip(left_one).zip(left_two);
                let rights = right.iter().zip(right_one).zip(right_two);
                for (((left, left_one), left_two), ((right, right_one), right_two)) in
                    lefts.zip(rights)
                {
                    let left = left - 2 * left_one + left_two;
                    let right = right - 2 * right_one + right_two;
                    part[0] += left.unsigned_abs();
                    part[1] += right.unsigned_abs();
                    part[2] += (left + right).unsigned_abs() >> 1;
                    part[3] += (left - right).unsigned_abs();
                }
                for (sum, part) in cost.iter_mut().zip(part) {
                    *sum += u64::from(part);
                }
            }
        } else {
            for (left, right) in left.windows(3).zip(right.windows(3)) {
                let residual = |window: &[i32]| {
                    i64::from(window[2]) - 2 * i64::from(window[1]) + i64::from(window[0])
                };
                let (left, right) = (residual(left), residual(right));
                cost[0] += left.unsigned_abs();
                cost[1] += right.unsigned_abs();
                cost[2] += (left + right).unsigned_abs() >> 1;
                cost[3] += (left - right).unsigned_abs();
            }
        }
        let pairings = [
            (cost[0] + cost[1], 1),
            (cost[0] + cost[3], 8),
            (cost[3] + cost[1], 9),
            (cost[2] + cost[3], 10),
        ];
        rank(pairings)
    }

    fn write_header(&mut self, block_size: usize, assignment: u32, number: u64) {
        let writer = &mut self.writer;
        // Sync code, and the fixed-block-size strategy.
        writer.write(0xFFF8, 16);
        let size_code = match block_size {
            192 => 1,
            576 => 2,
            1152 => 3,
            2304 => 4,
            4608 => 5,
            256 => 8,
            512 => 9,
            1024 => 10,
            2048 => 11,
            4096 => 12,
            8192 => 13,
            16384 => 14,
            32768 => 15,
            1..=256 => 6,
            _ => 7,
        };
        let rate = self.sample_rate;
        let rate_code = match rate {
            88_200 => 1,
            176_400 => 2,
            192_000 => 3,
            8_000 => 4,
            16_000 => 5,
            22_050 => 6,
            24_000 => 7,
            32_000 => 8,
            44_100 => 9,
            48_000 => 10,
            96_000 => 11,
            _ if rate % 1000 == 0 && rate <= 255_000 => 12,
            _ if rate <= 65_535 => 13,
            _ if rate % 10 == 0 && rate <= 655_350 => 14,
            _ => 0,
        };
        writer.write(size_code, 4);
        writer.write(rate_code, 4);
        writer.write(assignment, 4);
        let bits_code = match self.bits {
            8 => 1,
            12 => 2,
            16 => 4,
            20 => 5,
            24 => 6,
            32 => 7,
            _ => 0,
        };
        writer.write(bits_code, 3);
        writer.write(0, 1);
        // The frame number, coded as UTF-8 codes a character (extended
        // to 36 bits).
        if number < 0x80 {
            writer.write(number as u32, 8);
        } else {
            let mut continuation = 1;
            while continuation < 6 && number >> (6 * continuation + 6 - continuation) != 0 {
                continuation += 1;
            }
            let lead_mask = 0xFFu32 << (7 - continuation);
            let lead = (number >> (6 * continuation)) as u32;
            writer.write((lead_mask & 0xFF) | lead, 8);
            for index in (0..continuation).rev() {
                writer.write(0x80 | ((number >> (6 * index)) & 0x3F) as u32, 8);
            }
        }
        match size_code {
            6 => writer.write(block_size as u32 - 1, 8),
            7 => writer.write(block_size as u32 - 1, 16),
            _ => {}
        }
        match rate_code {
            12 => writer.write(rate / 1000, 8),
            13 => writer.write(rate, 16),
            14 => writer.write(rate / 10, 16),
            _ => {}
        }
        writer.align();
        let checksum = crc8(&writer.bytes);
        writer.write(u32::from(checksum), 8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::flac::decode::{Decoder, parse_header};
    use crate::io::flac::meta::StreamInfo;

    fn round_trip(samples: &[i32], channels: usize, bits: u32, rate: u32, effort: Effort) -> usize {
        let params = Params::new(effort, rate);
        let block = params.block_size * channels;
        let mut encoder = FrameEncoder::new(params, channels, bits, rate);
        let info = StreamInfo {
            sample_rate: rate,
            channels: channels as u8,
            bits: bits as u8,
            ..StreamInfo::default()
        };
        let mut decoder = Decoder::new(&info);
        let mut total = 0;
        for (number, frame) in samples.chunks(block).enumerate() {
            let mut bytes = Vec::new();
            encoder.encode(frame, number as u64, &mut bytes);
            let mut decoded = Vec::new();
            let result = decoder
                .decode(&bytes, &mut decoded)
                .expect("the frame decodes");
            assert_eq!(result.bytes, bytes.len());
            assert_eq!(result.header.number, number as u64);
            assert_eq!(
                decoded, frame,
                "{channels} channels, {bits} bits, {effort:?}"
            );
            total += bytes.len();
        }
        total
    }

    fn noise(state: &mut u32) -> i32 {
        *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*state >> 16) as i32 - 32768
    }

    /// Something like music: a few decaying tones and a little noise.
    fn tones(frames: usize, channels: usize, bits: u32) -> Vec<i32> {
        let mut state = 7u32;
        let peak = f64::from(1u32 << (bits - 1)) * 0.6;
        let mut samples = Vec::with_capacity(frames * channels);
        for frame in 0..frames {
            let time = frame as f64 / 44100.0;
            for channel in 0..channels {
                let shift = channel as f64 * 0.3;
                let tone = (time * 440.0 * std::f64::consts::TAU + shift).sin() * 0.5
                    + (time * 1234.5 * std::f64::consts::TAU).sin() * 0.3
                    + (time * 5000.0 * std::f64::consts::TAU + shift * 2.0).sin() * 0.1;
                let hiss = f64::from(noise(&mut state)) / 32768.0 * 0.01;
                samples.push(((tone + hiss) * peak) as i32);
            }
        }
        samples
    }

    #[test]
    fn every_effort_round_trips_and_compresses() {
        for effort in [Effort::Fast, Effort::Balanced, Effort::Max] {
            for (channels, bits) in [(1, 16), (2, 16), (2, 24), (6, 16), (2, 8), (1, 20), (2, 4)] {
                let samples = tones(10000, channels, bits);
                let bytes = round_trip(&samples, channels, bits, 44100, effort);
                let raw = samples.len() * bits as usize / 8;
                assert!(
                    bytes < raw,
                    "{effort:?} {channels}ch {bits}bit: {bytes} of {raw}"
                );
            }
        }
    }

    #[test]
    fn extremes_round_trip() {
        let mut state = 99u32;
        for bits in [4u32, 8, 12, 16, 17, 20, 24, 31, 32] {
            let low = if bits == 32 {
                i32::MIN
            } else {
                -(1i32 << (bits - 1))
            };
            let high = if bits == 32 {
                i32::MAX
            } else {
                (1i32 << (bits - 1)) - 1
            };
            let span = i64::from(high) - i64::from(low) + 1;
            // Full-scale noise, a square wave between the extremes,
            // silence, a constant, and samples with wasted low bits.
            let mut samples: Vec<i32> = Vec::new();
            for index in 0..6000u32 {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let random = (i64::from(low) + i64::from(state) % span) as i32;
                let square = if (index / 5) % 2 == 0 { low } else { high };
                samples.push(random);
                samples.push(square);
            }
            samples.extend(std::iter::repeat_n(0, 9000));
            samples.extend(std::iter::repeat_n(high, 9000));
            if bits > 4 {
                samples.extend((0..9000).map(|index| ((index % 7) - 3) << 3));
            }
            for effort in [Effort::Fast, Effort::Balanced, Effort::Max] {
                for channels in [1, 2] {
                    let whole = samples.len() / channels * channels;
                    round_trip(&samples[..whole], channels, bits, 96000, effort);
                }
            }
        }
    }

    #[test]
    fn short_and_odd_blocks_round_trip() {
        for frames in [1usize, 2, 3, 4, 5, 31, 32, 33, 255, 256, 257, 1000, 4095] {
            let samples = tones(frames, 2, 16);
            round_trip(&samples, 2, 16, 44100, Effort::Max);
            round_trip(&samples, 2, 16, 12345, Effort::Balanced);
        }
    }

    #[test]
    fn frame_numbers_of_every_length_parse_back() {
        let params = Params::new(Effort::Fast, 44100);
        let mut encoder = FrameEncoder::new(params, 1, 16, 44100);
        for number in [
            0u64,
            0x7F,
            0x80,
            0x7FF,
            0x800,
            0xFFFF,
            0x10000,
            0x1F_FFFF,
            0x20_0000,
            0x3FF_FFFF,
            0x400_0000,
            0x7FFF_FFFF,
            0x8000_0000,
            0xF_FFFF_FFFF,
        ] {
            let mut bytes = Vec::new();
            encoder.encode(&[1, 2, 3, 4, 5, 6, 7, 8], number, &mut bytes);
            let header = parse_header(&bytes).expect("the header parses");
            assert_eq!(header.number, number);
            assert_eq!(header.block_size, 8);
        }
    }
}
