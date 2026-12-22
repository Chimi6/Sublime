//! Rice coding of a FLAC residual: how to cut a block's residuals into
//! partitions and which parameter each takes, so they cost the fewest
//! bits. The search sums each finest partition once and merges the sums
//! upward, so every partition order is costed from the one pass; the
//! order chosen is then counted exactly, parameter by parameter.

/// The finest partitioning a subset stream may use: 2^8 partitions.
pub const MAX_PARTITION_ORDER: u32 = 8;

/// The largest parameter 4 bits can state (15 is the escape), and 5.
const MAX_NARROW_PARAMETER: u32 = 14;
const MAX_PARAMETER: u32 = 30;

/// How a subframe's residuals are coded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RicePlan {
    pub partition_order: u32,
    /// One parameter for each of the `1 << partition_order` partitions.
    pub parameters: Vec<u8>,
    /// The bits of the whole residual section, its header included.
    pub bits: u64,
}

impl RicePlan {
    pub fn new() -> RicePlan {
        RicePlan {
            partition_order: 0,
            parameters: Vec::with_capacity(1 << MAX_PARTITION_ORDER),
            bits: u64::MAX,
        }
    }

    /// Whether any parameter needs the 5-bit form.
    pub fn is_wide(&self) -> bool {
        self.parameters
            .iter()
            .any(|parameter| u32::from(*parameter) > MAX_NARROW_PARAMETER)
    }
}

impl Default for RicePlan {
    fn default() -> RicePlan {
        RicePlan::new()
    }
}

/// Folds signed residuals to unsigned: 0, -1, 1, -2 become 0, 1, 2, 3.
/// Returns every folded value or-ed together: a bound on the largest.
pub fn fold(residual: &[i32], folded: &mut Vec<u32>) -> u32 {
    folded.clear();
    folded.extend(
        residual
            .iter()
            .map(|value| ((value << 1) ^ (value >> 31)) as u32),
    );
    folded.iter().fold(0, |union, value| union | value)
}

/// The values a 32-bit sum takes of values under `bound` (their union)
/// without passing 32 bits, at most 2^12: sums are taken in runs of
/// that many, in vector lanes, and the runs added in 64 bits.
fn run_length(bound: u32) -> usize {
    1usize << bound.leading_zeros().min(12)
}

/// The sum of `values`, each at most `bound`'s bits.
pub fn sum(values: &[u32], bound: u32) -> u64 {
    let mut total = 0u64;
    for run in values.chunks(run_length(bound)) {
        let part: u32 = run.iter().sum();
        total += u64::from(part);
    }
    total
}

/// The exact bits of `values` coded with parameter `parameter`.
#[cfg(test)]
fn exact_bits(values: &[u32], parameter: u32) -> u64 {
    let quotients: u64 = values
        .iter()
        .map(|value| u64::from(value >> parameter))
        .sum();
    quotients + values.len() as u64 * u64::from(parameter + 1)
}

/// The exact bits of `values` (each at most `bound`'s bits) coded with
/// the parameters below `parameter`, `parameter` itself and the one
/// above: the three quotient sums from one pass.
fn exact_bits_around(values: &[u32], parameter: u32, bound: u32) -> [u64; 3] {
    let lower = parameter.saturating_sub(1);
    let higher = (parameter + 1).min(31);
    let mut quotients = [0u64; 3];
    for run in values.chunks(run_length(bound)) {
        let mut part = [0u32; 3];
        for value in run {
            part[0] += value >> lower;
            part[1] += value >> parameter;
            part[2] += value >> higher;
        }
        for (sum, part) in quotients.iter_mut().zip(part) {
            *sum += u64::from(part);
        }
    }
    let count = values.len() as u64;
    [
        quotients[0] + count * u64::from(lower + 1),
        quotients[1] + count * u64::from(parameter + 1),
        quotients[2] + count * u64::from(higher + 1),
    ]
}

/// The parameter expected to code `count` values summing to `sum` in the
/// fewest bits, and that estimate. A value costs its quotient, a stop
/// bit and `parameter` bits; the quotients sum to about the sum shifted
/// down, less half a bit a value for what the shift drops.
#[inline]
fn estimate(sum: u64, count: u64) -> (u32, u64) {
    if count == 0 {
        return (0, 0);
    }
    let cost = |parameter: u32| {
        let dropped = if parameter == 0 { 0 } else { count >> 1 };
        count * u64::from(parameter + 1) + (sum >> parameter).saturating_sub(dropped)
    };
    // 2^guess is about the mean.
    let guess = (sum.max(1).ilog2()).saturating_sub(count.ilog2());
    let guess = guess.min(MAX_PARAMETER);
    let mut best = (guess, cost(guess));
    if guess > 0 {
        let lower = cost(guess - 1);
        if lower < best.1 {
            best = (guess - 1, lower);
        }
    }
    if guess < MAX_PARAMETER {
        let higher = cost(guess + 1);
        if higher < best.1 {
            best = (guess + 1, higher);
        }
    }
    best
}

/// About the bits `count` folded residuals summing to `sum` take as one
/// partition: a quick measure of a predictor before its partitions are
/// searched.
pub fn rough_bits(sum: u64, count: u64) -> u64 {
    estimate(sum, count).1
}

/// Scratch the search keeps between subframes.
#[derive(Default)]
pub struct RiceSearch {
    sums: Vec<u64>,
    parameters: Vec<u8>,
}

impl RiceSearch {
    /// Plans the coding of `folded`, the residuals of a block of
    /// `block_size` samples after a predictor of `order` (so
    /// `block_size - order` values), into `plan`. Partition orders up to
    /// `max_partition_order` are tried, as far as the block divides.
    pub fn plan(
        &mut self,
        folded: &[u32],
        bound: u32,
        block_size: usize,
        order: usize,
        max_partition_order: u32,
        plan: &mut RicePlan,
    ) {
        let mut finest = max_partition_order.min(MAX_PARTITION_ORDER);
        while finest > 0 && (block_size % (1 << finest) != 0 || (block_size >> finest) <= order) {
            finest -= 1;
        }
        // The first partition is short by the predictor's warm-up.
        let size = block_size >> finest;
        self.sums.clear();
        let mut start = 0;
        for partition in 0..1usize << finest {
            let end = ((partition + 1) * size - order).min(folded.len());
            self.sums.push(sum(&folded[start..end], bound));
            start = end;
        }
        let mut best_bits = u64::MAX;
        let mut partition_order = finest;
        loop {
            let partitions = 1usize << partition_order;
            let size = (block_size >> partition_order) as u64;
            let mut bits = 4 * partitions as u64;
            self.parameters.clear();
            for (partition, sum) in self.sums[..partitions].iter().enumerate() {
                let count = if partition == 0 {
                    size - order as u64
                } else {
                    size
                };
                let (parameter, cost) = estimate(*sum, count);
                bits += cost;
                self.parameters.push(parameter as u8);
            }
            if bits < best_bits {
                best_bits = bits;
                plan.partition_order = partition_order;
                std::mem::swap(&mut plan.parameters, &mut self.parameters);
            }
            if partition_order == 0 {
                break;
            }
            partition_order -= 1;
            for pair in 0..1usize << partition_order {
                self.sums[pair] = self.sums[2 * pair] + self.sums[2 * pair + 1];
            }
        }
        self.polish(folded, bound, block_size, order, plan);
    }

    /// Counts the plan exactly, moving each partition's parameter to a
    /// neighbour where that is fewer bits.
    fn polish(
        &mut self,
        folded: &[u32],
        bound: u32,
        block_size: usize,
        order: usize,
        plan: &mut RicePlan,
    ) {
        let size = block_size >> plan.partition_order;
        let mut start = 0;
        let mut coded = 0u64;
        for (partition, parameter) in plan.parameters.iter_mut().enumerate() {
            let end = ((partition + 1) * size - order).min(folded.len());
            let guess = u32::from(*parameter);
            let [lower, same, higher] = exact_bits_around(&folded[start..end], guess, bound);
            let mut best = (guess, same);
            if guess > 0 && lower < best.1 {
                best = (guess - 1, lower);
            }
            if guess < MAX_PARAMETER && higher < best.1 {
                best = (guess + 1, higher);
            }
            *parameter = best.0 as u8;
            coded += best.1;
            start = end;
        }
        let parameter_bits = if plan.is_wide() { 5 } else { 4 };
        plan.bits = 2 + 4 + parameter_bits * plan.parameters.len() as u64 + coded;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brute(folded: &[u32], block_size: usize, order: usize, partition_order: u32) -> u64 {
        let size = block_size >> partition_order;
        let mut start = 0;
        let mut total = 0;
        let mut wide = false;
        for partition in 0..1usize << partition_order {
            let end = (partition + 1) * size - order;
            let best = (0..=MAX_PARAMETER)
                .map(|parameter| (exact_bits(&folded[start..end], parameter), parameter))
                .min()
                .unwrap();
            wide |= best.1 > MAX_NARROW_PARAMETER;
            total += best.0;
            start = end;
        }
        let parameter_bits = if wide { 5 } else { 4 };
        2 + 4 + (parameter_bits << partition_order) + total
    }

    #[test]
    fn folding_interleaves_the_signs() {
        let mut folded = Vec::new();
        fold(&[0, -1, 1, -2, 2, i32::MAX, -i32::MAX], &mut folded);
        assert_eq!(folded, [0, 1, 2, 3, 4, u32::MAX - 1, u32::MAX - 2]);
    }

    /// The plan is within a hair of the best any partitioning can do,
    /// and its bit count is exact.
    #[test]
    fn the_plan_is_close_to_the_best_and_counted_exactly() {
        let block_size = 4096;
        let order = 8;
        let mut state = 12345u32;
        let mut folded = Vec::new();
        for index in 0..block_size - order {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            // Loud in the middle, quiet at the ends.
            let loud = if (1000..2000).contains(&index) { 14 } else { 6 };
            folded.push((state >> 8) % (1 << loud));
        }
        let mut search = RiceSearch::default();
        let mut plan = RicePlan::new();
        search.plan(&folded, u32::MAX, block_size, order, 8, &mut plan);
        assert_eq!(plan.parameters.len(), 1 << plan.partition_order);
        let optimum = (0..=8)
            .map(|partition_order| brute(&folded, block_size, order, partition_order))
            .min()
            .unwrap();
        assert!(plan.bits >= optimum);
        assert!(
            plan.bits < optimum + optimum / 500,
            "{} vs {optimum}",
            plan.bits
        );
        // The count is what coding the plan takes.
        let size = block_size >> plan.partition_order;
        let mut start = 0;
        let mut counted = 6 + 4 * plan.parameters.len() as u64;
        for (partition, parameter) in plan.parameters.iter().enumerate() {
            let end = (partition + 1) * size - order;
            counted += exact_bits(&folded[start..end], u32::from(*parameter));
            start = end;
        }
        assert_eq!(plan.bits, counted);
        assert!(plan.partition_order > 0);
    }

    #[test]
    fn odd_blocks_and_long_predictors_limit_the_partitions() {
        let mut search = RiceSearch::default();
        let mut plan = RicePlan::new();
        let folded = vec![3u32; 1000 - 4];
        search.plan(&folded, 3, 1000, 4, 8, &mut plan);
        assert!(plan.partition_order <= 3);
        let folded = vec![3u32; 64 - 32];
        search.plan(&folded, 3, 64, 32, 8, &mut plan);
        assert_eq!(plan.partition_order, 0);
        assert_eq!(plan.parameters.len(), 1);
        let empty: Vec<u32> = Vec::new();
        search.plan(&empty, 0, 1, 1, 8, &mut plan);
        assert_eq!(plan.bits, 10);
        let large = vec![u32::MAX - 1; 16];
        search.plan(&large, u32::MAX - 1, 16, 0, 0, &mut plan);
        assert!(plan.is_wide());
        assert_eq!(plan.bits, 6 + 5 + 16 * 34);
    }
}
