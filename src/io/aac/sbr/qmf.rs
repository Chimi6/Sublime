//! The QMF banks of band replication (ISO/IEC 14496-3, 4.6.18.4): the
//! 32-band analysis of the core's samples and the 64-band synthesis of
//! the output at twice their rate, each one slot (32 or 64 samples) at
//! a time. The standard's matrices are computed by small complex FFTs:
//!
//! - analysis: X(k) = 2 sum_n u(n) e^(i pi (k + 1/2)(2n - 1/2) / 64),
//!   n < 64, k < 32. With w = e^(i pi / 64), X(k) is e^(-i pi (2k + 1) /
//!   256) times F(k) = sum_n u(n) w^((2k + 1) n), whose even and odd
//!   halves E and O are two odd-frequency transforms of 32 real values:
//!   one 32-point FFT of u(2m) + i u(2m + 1), turned by w^(2m), gives
//!   Z(k) = E(k) + i O(k), and Z(31 - k) their conjugates, so E(k) =
//!   (Z(k) + Z*(31 - k)) / 2 and O(k) = (Z(k) - Z*(31 - k)) / 2i, and
//!   F(k) = E(k) + w^(2k + 1) O(k).
//! - synthesis: v(n) = 1/64 Re sum_k X(k) e^(i pi (k + 1/2)(2n - 255) /
//!   128), k < 64, n < 128: with C the DCT-IV of the real parts and S
//!   the DST-IV of the imaginary ones (64 each), v(n) = (S(n) - C(n)) /
//!   64 for n < 64 and (C(127 - n) + S(127 - n)) / 64 above. A DCT-IV of
//!   64 is a 32-point FFT of x(2m) + i x(63 - 2m) between two twiddles,
//!   and a DST-IV the DCT-IV of the reversed input, every other output
//!   turned over.
//!
//! The standard works on samples at 16-bit scale; the core's are at one,
//! so the analysis scales up by 32768 and the synthesis back down.

use std::f64::consts::PI;
use std::sync::OnceLock;

use super::tables::QMF_WINDOW;

/// A complex number: real, imaginary.
pub type Complex = [f32; 2];

/// What the core's samples are scaled by on the way in.
const SCALE_IN: f64 = 32768.0;

/// A radix-2 complex FFT of 32 points, computing sum_n x(n) e^(sign 2
/// pi i k n / 32), on real and imaginary parts held apart (so that its
/// butterflies are runs of the compiler's vector operations). The input
/// is written in bit-reversed order (`reversed` says where each goes).
struct Fft {
    reversed: [u8; 32],
    /// Each stage's twiddles, the stage of `half` butterflies a group
    /// at `half - 1..2 * half - 1`.
    twiddle_re: [f32; 31],
    twiddle_im: [f32; 31],
}

impl Fft {
    fn new(sign: f64) -> Fft {
        let mut reversed = [0u8; 32];
        for (index, slot) in reversed.iter_mut().enumerate() {
            *slot = ((index as u32).reverse_bits() >> 27) as u8;
        }
        let mut twiddle_re = [0.0f32; 31];
        let mut twiddle_im = [0.0f32; 31];
        let mut half = 1;
        while half < 32 {
            for offset in 0..half {
                let angle = sign * PI * offset as f64 / half as f64;
                twiddle_re[half - 1 + offset] = angle.cos() as f32;
                twiddle_im[half - 1 + offset] = angle.sin() as f32;
            }
            half *= 2;
        }
        Fft {
            reversed,
            twiddle_re,
            twiddle_im,
        }
    }

    /// Transforms `re` and `im`, the input in bit-reversed order, in
    /// place; the output in order.
    // Six arrays walked by one offset read best indexed.
    #[allow(clippy::needless_range_loop)]
    fn run(&self, re: &mut [f32; 32], im: &mut [f32; 32]) {
        // The first stage's twiddles are all one.
        for (pair_re, pair_im) in re.chunks_exact_mut(2).zip(im.chunks_exact_mut(2)) {
            let (first_re, second_re) = (pair_re[0], pair_re[1]);
            let (first_im, second_im) = (pair_im[0], pair_im[1]);
            pair_re[0] = first_re + second_re;
            pair_re[1] = first_re - second_re;
            pair_im[0] = first_im + second_im;
            pair_im[1] = first_im - second_im;
        }
        // The second's are one and a quarter turn.
        let turn = self.twiddle_im[2];
        for (group_re, group_im) in re.chunks_exact_mut(4).zip(im.chunks_exact_mut(4)) {
            let (a_re, a_im) = (group_re[0], group_im[0]);
            let (b_re, b_im) = (group_re[2], group_im[2]);
            group_re[0] = a_re + b_re;
            group_im[0] = a_im + b_im;
            group_re[2] = a_re - b_re;
            group_im[2] = a_im - b_im;
            let (c_re, c_im) = (group_re[1], group_im[1]);
            // (d_re + i d_im) times (0 + i turn).
            let turned_re = -group_im[3] * turn;
            let turned_im = group_re[3] * turn;
            group_re[1] = c_re + turned_re;
            group_im[1] = c_im + turned_im;
            group_re[3] = c_re - turned_re;
            group_im[3] = c_im - turned_im;
        }
        let mut half = 4;
        while half < 32 {
            let twiddle_re = &self.twiddle_re[half - 1..2 * half - 1];
            let twiddle_im = &self.twiddle_im[half - 1..2 * half - 1];
            let groups_re = re.chunks_exact_mut(2 * half);
            let groups_im = im.chunks_exact_mut(2 * half);
            for (group_re, group_im) in groups_re.zip(groups_im) {
                let (low_re, high_re) = group_re.split_at_mut(half);
                let (low_im, high_im) = group_im.split_at_mut(half);
                for offset in 0..half {
                    let (w_re, w_im) = (twiddle_re[offset], twiddle_im[offset]);
                    let (b_re, b_im) = (high_re[offset], high_im[offset]);
                    let turned_re = b_re * w_re - b_im * w_im;
                    let turned_im = b_re * w_im + b_im * w_re;
                    let (a_re, a_im) = (low_re[offset], low_im[offset]);
                    high_re[offset] = a_re - turned_re;
                    high_im[offset] = a_im - turned_im;
                    low_re[offset] = a_re + turned_re;
                    low_im[offset] = a_im + turned_im;
                }
            }
            half *= 2;
        }
    }
}

/// The banks' shared tables.
pub struct Banks {
    /// The analysis window, c(2n), n < 320, each block of 64 reversed.
    analysis_reversed: Vec<f32>,
    /// The analysis's pre-twiddle, w^(2m); and its two post-twiddles,
    /// 32768 e^(-i pi (2k + 1) / 256) and that times w^(2k + 1) / i.
    analysis_pre: [Complex; 32],
    analysis_even: [Complex; 32],
    analysis_odd: [Complex; 32],
    analysis_fft: Fft,
    /// A DCT-IV of 64's twiddles: e^(-i pi m / 64) before, e^(-i pi (m +
    /// 1/4) / 64) after.
    dct_pre: [Complex; 32],
    dct_post: [Complex; 32],
    dct_fft: Fft,
}

fn turn(angle: f64, scale: f64) -> Complex {
    [(angle.cos() * scale) as f32, (angle.sin() * scale) as f32]
}

fn table(make: impl Fn(usize) -> Complex) -> [Complex; 32] {
    let mut table = [[0.0f32; 2]; 32];
    for (index, slot) in table.iter_mut().enumerate() {
        *slot = make(index);
    }
    table
}

/// The banks' tables, built once.
pub fn banks() -> &'static Banks {
    static BANKS: OnceLock<Banks> = OnceLock::new();
    BANKS.get_or_init(|| Banks {
        analysis_reversed: (0..320)
            .map(|at| QMF_WINDOW[2 * ((at / 64) * 64 + 63 - at % 64)])
            .collect(),
        analysis_pre: table(|m| turn(PI * m as f64 / 32.0, 1.0)),
        analysis_even: table(|k| turn(-PI * (2 * k + 1) as f64 / 256.0, SCALE_IN)),
        analysis_odd: table(|k| {
            // e^(-i pi (2k + 1) / 256) e^(i pi (2k + 1) / 64) / i.
            let angle = PI * (2 * k + 1) as f64 * (1.0 / 64.0 - 1.0 / 256.0) - PI / 2.0;
            turn(angle, SCALE_IN)
        }),
        analysis_fft: Fft::new(1.0),
        dct_pre: table(|m| turn(-PI * m as f64 / 64.0, 1.0)),
        dct_post: table(|m| turn(-PI * (m as f64 + 0.25) / 64.0, 1.0)),
        dct_fft: Fft::new(-1.0),
    })
}

/// The samples of history the analysis keeps: a window less a slot.
pub const ANALYSIS_HISTORY: usize = 320 - 32;
/// The synthesis keeps 1152 of its v values; the buffer holds two runs
/// of them so that it is moved once every nine slots.
pub const SYNTHESIS_HISTORY: usize = 1280 - 128;
pub const SYNTHESIS_BUFFER: usize = 2 * SYNTHESIS_HISTORY;

fn multiply(value: Complex, twiddle: Complex) -> Complex {
    [
        value[0] * twiddle[0] - value[1] * twiddle[1],
        value[0] * twiddle[1] + value[1] * twiddle[0],
    ]
}

impl Banks {
    /// Analyses a frame: `buffer` holds `ANALYSIS_HISTORY` samples of
    /// the frame before, then the frame's 1024 (written by the caller);
    /// each of 32 slots gives 32 bands into `out`. The history is moved
    /// to the front for the next frame.
    pub fn analyse(&self, buffer: &mut [f32], out: &mut [[Complex; 32]; 32]) {
        let mut sums = [0.0f32; 64];
        let mut work_re = [0.0f32; 32];
        let mut work_im = [0.0f32; 32];
        for (slot, bands) in out.iter_mut().enumerate() {
            let Some(window) = buffer.get(slot * 32..slot * 32 + 320) else {
                return;
            };
            // z(n) = x(n) c(2n), the newest sample first; u(n) the sum
            // of z's five blocks of 64. Held reversed (`sums[63 - n]`),
            // so that both runs are read forward.
            sums.fill(0.0);
            for block in 0..5 {
                let weights = &self.analysis_reversed[block * 64..block * 64 + 64];
                let samples = &window[256 - block * 64..320 - block * 64];
                for ((sum, weight), sample) in sums.iter_mut().zip(weights).zip(samples) {
                    *sum += weight * sample;
                }
            }
            for (m, twiddle) in self.analysis_pre.iter().enumerate() {
                let value = multiply([sums[63 - 2 * m], sums[62 - 2 * m]], *twiddle);
                let at = usize::from(self.analysis_fft.reversed[m]);
                work_re[at] = value[0];
                work_im[at] = value[1];
            }
            self.analysis_fft.run(&mut work_re, &mut work_im);
            for (k, band) in bands.iter_mut().enumerate() {
                let value = [work_re[k], work_im[k]];
                let mirror = [work_re[31 - k], work_im[31 - k]];
                let sum = [value[0] + mirror[0], value[1] - mirror[1]];
                let difference = [value[0] - mirror[0], value[1] + mirror[1]];
                let even = multiply(sum, self.analysis_even[k]);
                let odd = multiply(difference, self.analysis_odd[k]);
                *band = [even[0] + odd[0], even[1] + odd[1]];
            }
        }
        buffer.copy_within(1024..1024 + ANALYSIS_HISTORY, 0);
    }

    /// The DCT-IV of 64 values into `out`.
    fn dct4(&self, input: &[f32; 64], out: &mut [f32; 64]) {
        let mut work_re = [0.0f32; 32];
        let mut work_im = [0.0f32; 32];
        for (m, twiddle) in self.dct_pre.iter().enumerate() {
            let value = multiply([input[2 * m], input[63 - 2 * m]], *twiddle);
            let at = usize::from(self.dct_fft.reversed[m]);
            work_re[at] = value[0];
            work_im[at] = value[1];
        }
        self.dct_fft.run(&mut work_re, &mut work_im);
        for (p, twiddle) in self.dct_post.iter().enumerate() {
            let turned = multiply([work_re[p], work_im[p]], *twiddle);
            out[2 * p] = turned[0];
            out[63 - 2 * p] = -turned[1];
        }
    }

    /// Synthesises one slot of 64 bands (`real`, `imaginary`) into 64
    /// samples, `buffer` and `offset` the bank's state.
    pub fn synthesise(
        &self,
        real: &[f32; 64],
        imaginary: &[f32; 64],
        buffer: &mut [f32],
        offset: &mut usize,
        out: &mut [f32],
    ) {
        if buffer.len() < SYNTHESIS_BUFFER || out.len() < 64 {
            return;
        }
        if *offset < 128 {
            buffer.copy_within(0..SYNTHESIS_HISTORY, SYNTHESIS_BUFFER - SYNTHESIS_HISTORY);
            *offset = SYNTHESIS_BUFFER - SYNTHESIS_HISTORY - 128;
        } else {
            *offset -= 128;
        }
        let mut cosines = [0.0f32; 64];
        self.dct4(real, &mut cosines);
        let mut reversed = [0.0f32; 64];
        for (target, value) in reversed.iter_mut().zip(imaginary.iter().rev()) {
            *target = *value;
        }
        let mut sines = [0.0f32; 64];
        self.dct4(&reversed, &mut sines);
        for value in sines.iter_mut().skip(1).step_by(2) {
            *value = -*value;
        }
        let scale = (1.0 / (64.0 * SCALE_IN)) as f32;
        let v = &mut buffer[*offset..*offset + 1280];
        let (low, high) = v[..128].split_at_mut(64);
        for ((target, cosine), sine) in low.iter_mut().zip(&cosines).zip(&sines) {
            *target = (sine - cosine) * scale;
        }
        for ((target, cosine), sine) in high.iter_mut().rev().zip(&cosines).zip(&sines) {
            *target = (cosine + sine) * scale;
        }
        let window = &QMF_WINDOW;
        const TAPS: [(usize, usize); 10] = [
            (0, 0),
            (192, 64),
            (256, 128),
            (448, 192),
            (512, 256),
            (704, 320),
            (768, 384),
            (960, 448),
            (1024, 512),
            (1216, 576),
        ];
        let out = &mut out[..64];
        out.fill(0.0);
        for (from, at) in TAPS {
            let values = &v[from..from + 64];
            let weights = &window[at..at + 64];
            for ((sample, value), weight) in out.iter_mut().zip(values).zip(weights) {
                *sample += value * weight;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fft_matches_the_sum() {
        let fft = Fft::new(1.0);
        let input: Vec<Complex> = (0..32)
            .map(|index| [(index as f32 * 0.37).sin(), (index as f32 * 0.11).cos()])
            .collect();
        let mut re = [0.0f32; 32];
        let mut im = [0.0f32; 32];
        for (index, value) in input.iter().enumerate() {
            let at = usize::from(fft.reversed[index]);
            re[at] = value[0];
            im[at] = value[1];
        }
        fft.run(&mut re, &mut im);
        let data: Vec<Complex> = re.iter().zip(&im).map(|(re, im)| [*re, *im]).collect();
        for (k, value) in data.iter().enumerate() {
            let mut sum = [0.0f64; 2];
            for (n, x) in input.iter().enumerate() {
                let angle = 2.0 * PI * (k * n) as f64 / 32.0;
                sum[0] += f64::from(x[0]) * angle.cos() - f64::from(x[1]) * angle.sin();
                sum[1] += f64::from(x[0]) * angle.sin() + f64::from(x[1]) * angle.cos();
            }
            assert!((f64::from(value[0]) - sum[0]).abs() < 1e-4);
            assert!((f64::from(value[1]) - sum[1]).abs() < 1e-4);
        }
    }

    #[test]
    fn the_analysis_matches_the_standard_matrix() {
        let banks = banks();
        let mut buffer = vec![0.0f32; ANALYSIS_HISTORY + 1024];
        for (index, sample) in buffer.iter_mut().enumerate() {
            *sample = ((index as f32) * 0.013).sin() * 0.5;
        }
        let copy = buffer.clone();
        let mut out = [[[0.0f32; 2]; 32]; 32];
        banks.analyse(&mut buffer, &mut out);
        let slot = 5;
        let window = &copy[slot * 32..slot * 32 + 320];
        let mut u = [0.0f64; 64];
        for (n, value) in u.iter_mut().enumerate() {
            for block in 0..5 {
                let at = n + 64 * block;
                *value += f64::from(QMF_WINDOW[2 * at]) * f64::from(window[319 - at]);
            }
        }
        for (k, got) in out[slot].iter().enumerate() {
            let mut sum = [0.0f64; 2];
            for (n, value) in u.iter().enumerate() {
                let angle = PI * (k as f64 + 0.5) * (2.0 * n as f64 - 0.5) / 64.0;
                sum[0] += 2.0 * value * angle.cos();
                sum[1] += 2.0 * value * angle.sin();
            }
            assert!((f64::from(got[0]) / SCALE_IN - sum[0]).abs() < 1e-4, "{k}");
            assert!((f64::from(got[1]) / SCALE_IN - sum[1]).abs() < 1e-4, "{k}");
        }
    }

    #[test]
    fn the_synthesis_matches_the_standard_matrix() {
        let banks = banks();
        let mut real = [0.0f32; 64];
        let mut imaginary = [0.0f32; 64];
        for k in 0..64 {
            real[k] = (k as f32 * 0.7).sin() * 1000.0;
            imaginary[k] = (k as f32 * 0.3).cos() * 1000.0;
        }
        let mut buffer = vec![0.0f32; SYNTHESIS_BUFFER];
        let mut offset = SYNTHESIS_BUFFER - SYNTHESIS_HISTORY;
        let mut out = [0.0f32; 64];
        banks.synthesise(&real, &imaginary, &mut buffer, &mut offset, &mut out);
        for n in 0..128 {
            let mut sum = 0.0f64;
            for k in 0..64 {
                let angle = PI * (k as f64 + 0.5) * (2.0 * n as f64 - 255.0) / 128.0;
                sum += (f64::from(real[k]) * angle.cos() - f64::from(imaginary[k]) * angle.sin())
                    / 64.0;
            }
            let got = f64::from(buffer[offset + n]) * SCALE_IN;
            assert!((got - sum).abs() < 1e-2, "{n}: {got} {sum}");
        }
    }
}
