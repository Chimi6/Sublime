//! Whether each kernel writes what the scalar loop it replaces writes.
//! Every function that starts with a kernel runs beside its scalar
//! reference: the row kernels on pseudo-random rows of every length from
//! nothing to past four of their steps, each at three places in its
//! buffer, and the block kernels on blocks over the codecs' ranges and
//! beyond them.
//!
//! On a target without kernels the two are the same code, and this
//! checks only that it runs; that is what `cargo test` does with it. The
//! fast WebAssembly module's check is `wasm/examples/simd_check.rs`,
//! which `scripts/check-wasm.sh` builds as the module is built and runs
//! under node.

use crate::io::jpeg::{reader, writer};

/// A small deterministic generator (xorshift64*), so a failure repeats.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// Bytes that are noise, or (one buffer in four) the ends and the
    /// middle of the range, where the conversions round and saturate.
    fn bytes(&mut self, length: usize) -> Vec<u8> {
        let extremes = self.next() % 4 == 0;
        (0..length)
            .map(|_| {
                let value = self.next() >> 24;
                if extremes {
                    [0, 255, 1, 254, 128, 127, 0, 255][value as usize % 8]
                } else {
                    value as u8
                }
            })
            .collect()
    }

    /// A value from `-bound` to `bound`.
    fn within(&mut self, bound: i32) -> i32 {
        let span = 2 * i64::from(bound) + 1;
        ((self.next() >> 20) as i64 % span - i64::from(bound)) as i32
    }
}

/// Every kernel, by the name `disagreement` gives it.
pub const NAMES: [&str; 7] = [
    "ycbcr_to_rgb",
    "h2v2_fancy",
    "idct",
    "luma_row",
    "chroma_pair",
    "fdct_samples",
    "quantize",
];

/// The longest row tried: past four steps of the widest kernel.
const LONGEST: usize = 70;

/// Where in its buffer a row starts: a kernel reads from wherever the
/// row lies, so no start may matter.
const STARTS: [usize; 3] = [0, 1, 7];

/// The name of the first kernel that disagrees with its reference, if
/// one does.
pub fn disagreement() -> Option<&'static str> {
    let mut noise = Noise(0x9e37_79b9_7f4a_7c15);
    for length in 0..=LONGEST {
        for start in STARTS {
            for _ in 0..4 {
                if let Some(name) = rows(&mut noise, length, start) {
                    return Some(name);
                }
            }
        }
    }
    blocks(&mut noise)
}

/// Every row kernel on rows of `length` pixels that begin `start` bytes
/// into their buffers.
fn rows(noise: &mut Noise, length: usize, start: usize) -> Option<&'static str> {
    // JPEG decoding: three planes to RGB.
    let planes = [
        noise.bytes(start + length),
        noise.bytes(start + length),
        noise.bytes(start + length),
    ];
    let [y, cb, cr] = [
        &planes[0][start..],
        &planes[1][start..],
        &planes[2][start..],
    ];
    let mut ours = vec![0u8; start + length * 3];
    let mut reference = ours.clone();
    reader::ycbcr_to_rgb(y, cb, cr, &mut ours[start..]);
    reader::ycbcr_to_rgb_from(y, cb, cr, &mut reference[start..], 0);
    if ours != reference {
        return Some("ycbcr_to_rgb");
    }
    // JPEG decoding: a chroma row doubled each way.
    if length > 0 {
        let mut ours = vec![0u8; start + length * 2];
        let mut reference = ours.clone();
        reader::h2v2_fancy(y, cb, &mut ours[start..]);
        reader::h2v2_fancy_from(y, cb, &mut reference[start..], 0);
        if ours != reference {
            return Some("h2v2_fancy");
        }
    }
    // JPEG encoding: RGB to luma, and a pair of rows to halved chroma.
    let rgb = noise.bytes(start + length * 3);
    let rgb = &rgb[start..];
    let mut ours = vec![0u8; start + length];
    let mut reference = ours.clone();
    writer::luma_row(rgb, &mut ours[start..]);
    writer::luma_row_from(rgb, &mut reference[start..], 0);
    if ours != reference {
        return Some("luma_row");
    }
    let upper = noise.bytes(start + length * 6);
    let lower = noise.bytes(start + length * 6);
    let (upper, lower) = (&upper[start..], &lower[start..]);
    let mut ours = [vec![0u8; start + length], vec![0u8; start + length]];
    let mut reference = ours.clone();
    {
        let [blue, red] = &mut ours;
        writer::chroma_pair(upper, lower, &mut blue[start..], &mut red[start..]);
        let [blue, red] = &mut reference;
        writer::chroma_pair_from(upper, lower, &mut blue[start..], &mut red[start..], 0);
    }
    if ours != reference {
        return Some("chroma_pair");
    }
    None
}

/// The block kernels: the inverse transform, the forward transform of a
/// plane's samples, and the quantizer.
fn blocks(noise: &mut Noise) -> Option<&'static str> {
    // Coefficients as files hold them, dense and sparse; and, where
    // overflow wraps rather than stops the program (a build without
    // debug assertions, as the modules are), larger ones and ones of any
    // size at all, which a hostile file can hold.
    let wraps = cfg!(not(debug_assertions));
    for round in 0..4000 {
        let mut block = [0i32; 64];
        let bound = if wraps {
            [64, 1024, 2047, 16_383][round % 4]
        } else {
            [16, 64, 256, 500][round % 4]
        };
        let keep_one_in = [1, 2, 8, 32][(round / 4) % 4];
        for coefficient in block.iter_mut() {
            if noise.next() % keep_one_in == 0 {
                *coefficient = noise.within(bound);
            }
        }
        if wraps && round % 10 == 9 {
            for coefficient in block.iter_mut() {
                if noise.next() % 4 == 0 {
                    *coefficient = noise.next() as i32;
                }
            }
        }
        if round % 16 >= 12 {
            // Whole columns with no AC terms, which the first pass
            // shortens.
            for column in 0..8 {
                if noise.next() % 2 == 0 {
                    for row in 1..8 {
                        block[row * 8 + column] = 0;
                    }
                }
            }
        }
        block[1] |= 1;
        let mut ours = [0u8; 64];
        let mut reference = [0u8; 64];
        reader::idct(&block, &mut ours);
        reader::idct_passes(&block, &mut reference);
        if ours != reference {
            return Some("idct");
        }
    }
    for round in 0..2000 {
        let stride = 8 + round % 5;
        let start = round % 3;
        let plane = noise.bytes(start + stride * 8);
        let mut samples = [0i32; 64];
        let mut ours = [0i32; 64];
        let mut reference = [0i32; 64];
        writer::transform(&plane, start, stride, &mut samples, &mut ours);
        writer::transform_scalar(&plane, start, stride, &mut samples, &mut reference);
        if ours != reference {
            return Some("fdct_samples");
        }
    }
    quantizer(noise)
}

/// The quantizer at every table entry a writer can hold: coefficients
/// over the forward transform's range and past it, and the values on
/// either side of each place where a quotient steps.
fn quantizer(noise: &mut Noise) -> Option<&'static str> {
    for divisor in 1..=255u16 {
        for round in 0..6 {
            let mut quant = [divisor; 64];
            if round % 2 == 1 {
                for entry in quant.iter_mut() {
                    *entry = 1 + (noise.next() % 255) as u16;
                }
            }
            let reciprocal = writer::reciprocals(&quant);
            let mut coefficients = [0i32; 64];
            for (index, coefficient) in coefficients.iter_mut().enumerate() {
                *coefficient = match round {
                    // Around the steps of the quotient: odd multiples of
                    // four times the entry.
                    0 | 1 => {
                        let step = i32::from(quant[index]) * 4;
                        let most = (15_000 / step).max(1) as u64;
                        let multiple = (noise.next() % most) as i32 * 2 + 1;
                        let sign = if noise.next() % 2 == 0 { 1 } else { -1 };
                        sign * (step * multiple + noise.within(1))
                    }
                    2 => noise.within(64),
                    3 => noise.within(10_000),
                    4 => noise.within(31_700),
                    // Past the kernel's range: it must hand the block on.
                    _ => noise.within(200_000),
                };
            }
            // Up to here every block is inside the kernel's range.
            let inside = round < 5;
            if !quantizer_agrees(&coefficients, &quant, &reciprocal, inside) {
                return Some("quantize");
            }
        }
    }
    None
}

/// Whether the kernel quantizes a block as the scalar loops do. Where
/// there is a kernel it must take a block `inside` its range; outside
/// it, or with no kernel, there is nothing to compare.
fn quantizer_agrees(
    coefficients: &[i32; 64],
    quant: &[u16; 64],
    reciprocal: &[u32; 64],
    inside: bool,
) -> bool {
    let mut reference = [0i32; 64];
    let mut zigzag = [0i32; 64];
    let mask =
        writer::quantize_scalar(coefficients, quant, reciprocal, &mut reference, &mut zigzag);
    let mut ours = [0i32; 64];
    match super::quantize(coefficients, quant, reciprocal, &mut ours) {
        Some(kernel_mask) => ours == reference && kernel_mask & !1 == mask,
        None => !(inside && super::HAS_KERNELS),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_kernel_writes_what_its_scalar_loop_writes() {
        assert_eq!(super::disagreement(), None);
    }
}
