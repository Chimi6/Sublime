//! The kernels themselves, on WebAssembly's 128-bit vectors. `absent` has
//! each one's contract; the notes here say how it is kept.
//!
//! There is no `unsafe` here. The intrinsics of `core::arch::wasm32` are
//! safe functions in a build with `simd128` on, except the ones that take
//! a pointer (`v128_load`, `v128_store`), and those are not needed: sixteen
//! bytes of an array read as one integer and split into two lanes compile
//! to a single `v128.load`, and the reverse to a single `v128.store`
//! (counted in the built module, `DOCS/benchmarks/wasm.md`). Every slice
//! is indexed with its bounds checked, so a kernel that asked for bytes a
//! row does not have would stop the conversion as any other code would;
//! each loop's condition keeps it from asking.
//!
//! Only instructions of the fixed-width SIMD proposal are used, none of
//! relaxed SIMD's.

use core::arch::wasm32::*;

/// Sixteen bytes as one vector.
#[inline(always)]
fn load(bytes: &[u8; 16]) -> v128 {
    let value = u128::from_le_bytes(*bytes);
    u64x2(value as u64, (value >> 64) as u64)
}

/// One vector into sixteen bytes.
#[inline(always)]
fn store(vector: v128, bytes: &mut [u8; 16]) {
    let low = u128::from(u64x2_extract_lane::<0>(vector));
    let high = u128::from(u64x2_extract_lane::<1>(vector));
    *bytes = (low | (high << 64)).to_le_bytes();
}

/// Eight colour offsets `(multiplier * chroma + 2^15) >> 16` at once.
#[inline(always)]
fn scaled_chroma(chroma: v128, multiplier: i16) -> v128 {
    let factor = i16x8_splat(multiplier);
    let half = i32x4_splat(1 << 15);
    let low = i32x4_extmul_low_i16x8(chroma, factor);
    let high = i32x4_extmul_high_i16x8(chroma, factor);
    let low = i32x4_shr(i32x4_add(low, half), 16);
    let high = i32x4_shr(i32x4_add(high, half), 16);
    i16x8_narrow_i32x4(low, high)
}

/// Eight pixels of `ycbcr_to_rgb`: red, green and blue as 16-bit lanes,
/// not yet held to a byte.
#[inline(always)]
fn ycbcr_half(luma: v128, blue_diff: v128, red_diff: v128) -> (v128, v128, v128) {
    // 91,881 = 65,536 + 26,345 and 116,130 = 131,072 - 14,942: the
    // multiple of 2^16 leaves the shift as a whole number, so what is
    // multiplied fits sixteen bits. -46,802 = -65,536 + 18,734 likewise.
    let red = i16x8_add(i16x8_add(luma, red_diff), scaled_chroma(red_diff, 26_345));
    let blue = i16x8_add(
        i16x8_add(luma, i16x8_shl(blue_diff, 1)),
        scaled_chroma(blue_diff, -14_942),
    );
    let half = i32x4_splat(1 << 15);
    let factors = i16x8(
        -22_554, 18_734, -22_554, 18_734, -22_554, 18_734, -22_554, 18_734,
    );
    let pairs_low = i16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(blue_diff, red_diff);
    let pairs_high = i16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(blue_diff, red_diff);
    let low = i32x4_shr(i32x4_add(i32x4_dot_i16x8(pairs_low, factors), half), 16);
    let high = i32x4_shr(i32x4_add(i32x4_dot_i16x8(pairs_high, factors), half), 16);
    let green = i16x8_add(i16x8_sub(luma, red_diff), i16x8_narrow_i32x4(low, high));
    (red, green, blue)
}

/// Three vectors of samples as forty-eight bytes of pixels.
#[inline(always)]
fn interleave3(first: v128, second: v128, third: v128, out: &mut [u8; 48]) {
    let pair = i8x16_shuffle::<0, 16, 0, 1, 17, 0, 2, 18, 0, 3, 19, 0, 4, 20, 0, 5>(first, second);
    let low = i8x16_shuffle::<0, 1, 16, 3, 4, 17, 6, 7, 18, 9, 10, 19, 12, 13, 20, 15>(pair, third);
    let pair =
        i8x16_shuffle::<21, 0, 6, 22, 0, 7, 23, 0, 8, 24, 0, 9, 25, 0, 10, 26>(first, second);
    let middle =
        i8x16_shuffle::<0, 21, 2, 3, 22, 5, 6, 23, 8, 9, 24, 11, 12, 25, 14, 15>(pair, third);
    let pair =
        i8x16_shuffle::<0, 11, 27, 0, 12, 28, 0, 13, 29, 0, 14, 30, 0, 15, 31, 0>(first, second);
    let high =
        i8x16_shuffle::<26, 1, 2, 27, 4, 5, 28, 7, 8, 29, 10, 11, 30, 13, 14, 31>(pair, third);
    let (low_out, rest) = out.split_at_mut(16);
    let (middle_out, high_out) = rest.split_at_mut(16);
    if let (Ok(low_out), Ok(middle_out), Ok(high_out)) = (
        <&mut [u8; 16]>::try_from(low_out),
        <&mut [u8; 16]>::try_from(middle_out),
        <&mut [u8; 16]>::try_from(high_out),
    ) {
        store(low, low_out);
        store(middle, middle_out);
        store(high, high_out);
    }
}

/// `io::jpeg::reader::ycbcr_to_rgb` sixteen pixels at a time; returns how
/// many pixels it wrote, a multiple of sixteen.
pub(crate) fn ycbcr_to_rgb(y: &[u8], cb: &[u8], cr: &[u8], out: &mut [u8]) -> usize {
    let mut done = 0;
    let center = i16x8_splat(128);
    let planes = y
        .chunks_exact(16)
        .zip(cb.chunks_exact(16))
        .zip(cr.chunks_exact(16));
    for (((y, cb), cr), pixels) in planes.zip(out.chunks_exact_mut(48)) {
        let (Ok(y), Ok(cb), Ok(cr), Ok(pixels)) = (
            <&[u8; 16]>::try_from(y),
            <&[u8; 16]>::try_from(cb),
            <&[u8; 16]>::try_from(cr),
            <&mut [u8; 48]>::try_from(pixels),
        ) else {
            break;
        };
        let luma = load(y);
        let blue_diff = load(cb);
        let red_diff = load(cr);
        let (red_low, green_low, blue_low) = ycbcr_half(
            u16x8_extend_low_u8x16(luma),
            i16x8_sub(u16x8_extend_low_u8x16(blue_diff), center),
            i16x8_sub(u16x8_extend_low_u8x16(red_diff), center),
        );
        let (red_high, green_high, blue_high) = ycbcr_half(
            u16x8_extend_high_u8x16(luma),
            i16x8_sub(u16x8_extend_high_u8x16(blue_diff), center),
            i16x8_sub(u16x8_extend_high_u8x16(red_diff), center),
        );
        interleave3(
            u8x16_narrow_i16x8(red_low, red_high),
            u8x16_narrow_i16x8(green_low, green_high),
            u8x16_narrow_i16x8(blue_low, blue_high),
            pixels,
        );
        done += 16;
    }
    done
}

/// Four consecutive values of a block as one vector.
#[inline(always)]
fn load_i32(block: &[i32; 64], at: usize) -> v128 {
    i32x4(block[at], block[at + 1], block[at + 2], block[at + 3])
}

/// One vector into four consecutive values of a block.
#[inline(always)]
fn store_i32(vector: v128, block: &mut [i32; 64], at: usize) {
    block[at] = i32x4_extract_lane::<0>(vector);
    block[at + 1] = i32x4_extract_lane::<1>(vector);
    block[at + 2] = i32x4_extract_lane::<2>(vector);
    block[at + 3] = i32x4_extract_lane::<3>(vector);
}

/// The rows of a block as vectors: the first four columns of each, and
/// the last four.
#[inline(always)]
fn load_block(block: &[i32; 64]) -> ([v128; 8], [v128; 8]) {
    let mut low = [i32x4_splat(0); 8];
    let mut high = [i32x4_splat(0); 8];
    for (row, (low, high)) in low.iter_mut().zip(high.iter_mut()).enumerate() {
        *low = load_i32(block, row * 8);
        *high = load_i32(block, row * 8 + 4);
    }
    (low, high)
}

/// A four by four block of 32-bit lanes with its rows and columns exchanged.
#[inline(always)]
fn transpose4(rows: [v128; 4]) -> [v128; 4] {
    let first_low = i32x4_shuffle::<0, 4, 1, 5>(rows[0], rows[1]);
    let first_high = i32x4_shuffle::<2, 6, 3, 7>(rows[0], rows[1]);
    let second_low = i32x4_shuffle::<0, 4, 1, 5>(rows[2], rows[3]);
    let second_high = i32x4_shuffle::<2, 6, 3, 7>(rows[2], rows[3]);
    [
        i64x2_shuffle::<0, 2>(first_low, second_low),
        i64x2_shuffle::<1, 3>(first_low, second_low),
        i64x2_shuffle::<0, 2>(first_high, second_high),
        i64x2_shuffle::<1, 3>(first_high, second_high),
    ]
}

/// An eight by eight block held as eight rows of two vectors (`low` the
/// first four columns, `high` the last four), transposed.
#[inline(always)]
fn transpose8(low: [v128; 8], high: [v128; 8]) -> ([v128; 8], [v128; 8]) {
    let top_left = transpose4([low[0], low[1], low[2], low[3]]);
    let bottom_left = transpose4([low[4], low[5], low[6], low[7]]);
    let top_right = transpose4([high[0], high[1], high[2], high[3]]);
    let bottom_right = transpose4([high[4], high[5], high[6], high[7]]);
    let mut top = [top_left[0]; 8];
    let mut bottom = [bottom_left[0]; 8];
    top[..4].copy_from_slice(&top_left);
    top[4..].copy_from_slice(&top_right);
    bottom[..4].copy_from_slice(&bottom_left);
    bottom[4..].copy_from_slice(&bottom_right);
    (top, bottom)
}

#[inline(always)]
fn times(value: v128, factor: i32) -> v128 {
    i32x4_mul(value, i32x4_splat(factor))
}

/// `(value + 2^(bits - 1)) >> bits`, the codecs' `descale`.
#[inline(always)]
fn descale(value: v128, bits: u32) -> v128 {
    i32x4_shr(i32x4_add(value, i32x4_splat(1 << (bits - 1))), bits)
}

const FIX_0_298631336: i32 = 2446;
const FIX_0_390180644: i32 = 3196;
const FIX_0_541196100: i32 = 4433;
const FIX_0_765366865: i32 = 6270;
const FIX_0_899976223: i32 = 7373;
const FIX_1_175875602: i32 = 9633;
const FIX_1_501321110: i32 = 12299;
const FIX_1_847759065: i32 = 15137;
const FIX_1_961570560: i32 = 16069;
const FIX_2_053119869: i32 = 16819;
const FIX_2_562915447: i32 = 20995;
const FIX_3_072711026: i32 = 25172;

/// One pass of the inverse transform down four columns at once:
/// `terms[k]` holds coefficient `k` of each of the four, and the result
/// sample `k`, descaled by `bits`. The arithmetic is the scalar pass's, operation for
/// operation, in lanes that wrap as its 32-bit integers do.
#[inline(always)]
fn idct_pass(terms: [v128; 8], bits: u32) -> [v128; 8] {
    let z1 = times(i32x4_add(terms[2], terms[6]), FIX_0_541196100);
    let tmp2 = i32x4_add(z1, times(terms[6], -FIX_1_847759065));
    let tmp3 = i32x4_add(z1, times(terms[2], FIX_0_765366865));
    let tmp0 = i32x4_shl(i32x4_add(terms[0], terms[4]), 13);
    let tmp1 = i32x4_shl(i32x4_sub(terms[0], terms[4]), 13);
    let tmp10 = i32x4_add(tmp0, tmp3);
    let tmp13 = i32x4_sub(tmp0, tmp3);
    let tmp11 = i32x4_add(tmp1, tmp2);
    let tmp12 = i32x4_sub(tmp1, tmp2);
    let z1 = i32x4_add(terms[7], terms[1]);
    let z2 = i32x4_add(terms[5], terms[3]);
    let z3 = i32x4_add(terms[7], terms[3]);
    let z4 = i32x4_add(terms[5], terms[1]);
    let z5 = times(i32x4_add(z3, z4), FIX_1_175875602);
    let tmp0 = times(terms[7], FIX_0_298631336);
    let tmp1 = times(terms[5], FIX_2_053119869);
    let tmp2 = times(terms[3], FIX_3_072711026);
    let tmp3 = times(terms[1], FIX_1_501321110);
    let z1 = times(z1, -FIX_0_899976223);
    let z2 = times(z2, -FIX_2_562915447);
    let z3 = i32x4_add(times(z3, -FIX_1_961570560), z5);
    let z4 = i32x4_add(times(z4, -FIX_0_390180644), z5);
    let tmp0 = i32x4_add(tmp0, i32x4_add(z1, z3));
    let tmp1 = i32x4_add(tmp1, i32x4_add(z2, z4));
    let tmp2 = i32x4_add(tmp2, i32x4_add(z2, z3));
    let tmp3 = i32x4_add(tmp3, i32x4_add(z1, z4));
    [
        descale(i32x4_add(tmp10, tmp3), bits),
        descale(i32x4_add(tmp11, tmp2), bits),
        descale(i32x4_add(tmp12, tmp1), bits),
        descale(i32x4_add(tmp13, tmp0), bits),
        descale(i32x4_sub(tmp13, tmp0), bits),
        descale(i32x4_sub(tmp12, tmp1), bits),
        descale(i32x4_sub(tmp11, tmp2), bits),
        descale(i32x4_sub(tmp10, tmp3), bits),
    ]
}

/// The first pass, with the scalar pass's shortcut for a column whose AC
/// coefficients are all zero: there it writes the DC term shifted, which
/// is what the full pass computes unless the shift overflows, so the
/// lanes of such columns take that value outright.
#[inline(always)]
fn idct_columns(terms: [v128; 8]) -> [v128; 8] {
    let full = idct_pass(terms, 11);
    let ac = v128_or(
        v128_or(v128_or(terms[1], terms[2]), v128_or(terms[3], terms[4])),
        v128_or(v128_or(terms[5], terms[6]), terms[7]),
    );
    let flat = i32x4_eq(ac, i32x4_splat(0));
    let dc = i32x4_shl(terms[0], 2);
    full.map(|lanes| v128_bitselect(dc, lanes, flat))
}

/// `io::jpeg::reader::idct` past its test for a flat block: both passes
/// four lanes at a time. Always done.
pub(crate) fn idct(input: &[i32; 64], out: &mut [u8; 64]) -> bool {
    let (low, high) = load_block(input);
    // Columns: lane by lane down the rows as they lie.
    let low = idct_columns(low);
    let high = idct_columns(high);
    // Rows: the workspace turned so that each vector is one column of it.
    let (top, bottom) = transpose8(low, high);
    let top = idct_pass(top, 18);
    let bottom = idct_pass(bottom, 18);
    // Sample k of rows 0 to 7 in each vector: held to a byte, then turned
    // back so that the eight bytes of a row lie together.
    let center = i16x8_splat(128);
    let mut pairs = [i32x4_splat(0); 4];
    for (index, pair) in pairs.iter_mut().enumerate() {
        let first = i16x8_narrow_i32x4(top[index * 2], bottom[index * 2]);
        let second = i16x8_narrow_i32x4(top[index * 2 + 1], bottom[index * 2 + 1]);
        let bytes = u8x16_narrow_i16x8(i16x8_add(first, center), i16x8_add(second, center));
        *pair = i8x16_shuffle::<0, 8, 1, 9, 2, 10, 3, 11, 4, 12, 5, 13, 6, 14, 7, 15>(bytes, bytes);
    }
    let left_top = i16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(pairs[0], pairs[1]);
    let left_bottom = i16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(pairs[0], pairs[1]);
    let right_top = i16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(pairs[2], pairs[3]);
    let right_bottom = i16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(pairs[2], pairs[3]);
    let rows = [
        i32x4_shuffle::<0, 4, 1, 5>(left_top, right_top),
        i32x4_shuffle::<2, 6, 3, 7>(left_top, right_top),
        i32x4_shuffle::<0, 4, 1, 5>(left_bottom, right_bottom),
        i32x4_shuffle::<2, 6, 3, 7>(left_bottom, right_bottom),
    ];
    for (two_rows, target) in rows.iter().zip(out.chunks_exact_mut(16)) {
        if let Ok(target) = <&mut [u8; 16]>::try_from(target) {
            store(*two_rows, target);
        }
    }
    true
}

/// One pass of the forward transform over four lanes: `samples[k]`
/// holds sample `k` of each. Outputs 0 and 4 are scaled up two bits in the
/// first pass and descaled by two in the second; the rest are descaled
/// by 11 bits and by 15.
#[inline(always)]
fn fdct_pass(samples: [v128; 8], first: bool) -> [v128; 8] {
    let bits = if first { 11 } else { 15 };
    let tmp0 = i32x4_add(samples[0], samples[7]);
    let tmp7 = i32x4_sub(samples[0], samples[7]);
    let tmp1 = i32x4_add(samples[1], samples[6]);
    let tmp6 = i32x4_sub(samples[1], samples[6]);
    let tmp2 = i32x4_add(samples[2], samples[5]);
    let tmp5 = i32x4_sub(samples[2], samples[5]);
    let tmp3 = i32x4_add(samples[3], samples[4]);
    let tmp4 = i32x4_sub(samples[3], samples[4]);
    let tmp10 = i32x4_add(tmp0, tmp3);
    let tmp13 = i32x4_sub(tmp0, tmp3);
    let tmp11 = i32x4_add(tmp1, tmp2);
    let tmp12 = i32x4_sub(tmp1, tmp2);
    let (out0, out4) = if first {
        (
            i32x4_shl(i32x4_add(tmp10, tmp11), 2),
            i32x4_shl(i32x4_sub(tmp10, tmp11), 2),
        )
    } else {
        (
            descale(i32x4_add(tmp10, tmp11), 2),
            descale(i32x4_sub(tmp10, tmp11), 2),
        )
    };
    let z1 = times(i32x4_add(tmp12, tmp13), FIX_0_541196100);
    let out2 = descale(i32x4_add(z1, times(tmp13, FIX_0_765366865)), bits);
    let out6 = descale(i32x4_add(z1, times(tmp12, -FIX_1_847759065)), bits);
    let z1 = i32x4_add(tmp4, tmp7);
    let z2 = i32x4_add(tmp5, tmp6);
    let z3 = i32x4_add(tmp4, tmp6);
    let z4 = i32x4_add(tmp5, tmp7);
    let z5 = times(i32x4_add(z3, z4), FIX_1_175875602);
    let tmp4 = times(tmp4, FIX_0_298631336);
    let tmp5 = times(tmp5, FIX_2_053119869);
    let tmp6 = times(tmp6, FIX_3_072711026);
    let tmp7 = times(tmp7, FIX_1_501321110);
    let z1 = times(z1, -FIX_0_899976223);
    let z2 = times(z2, -FIX_2_562915447);
    let z3 = i32x4_add(times(z3, -FIX_1_961570560), z5);
    let z4 = i32x4_add(times(z4, -FIX_0_390180644), z5);
    let out7 = descale(i32x4_add(i32x4_add(tmp4, z1), z3), bits);
    let out5 = descale(i32x4_add(i32x4_add(tmp5, z2), z4), bits);
    let out3 = descale(i32x4_add(i32x4_add(tmp6, z2), z3), bits);
    let out1 = descale(i32x4_add(i32x4_add(tmp7, z1), z4), bits);
    [out0, out1, out2, out3, out4, out5, out6, out7]
}

/// A block's samples from eight rows of a plane, centred on zero, then
/// `io::jpeg::writer::fdct` of them, both passes four lanes at a time.
/// `false`, with nothing written, when the plane does not hold the block.
pub(crate) fn fdct_samples(plane: &[u8], start: usize, stride: usize, out: &mut [i32; 64]) -> bool {
    let mut low = [i32x4_splat(0); 8];
    let mut high = [i32x4_splat(0); 8];
    let center = i16x8_splat(128);
    for (row, (low, high)) in low.iter_mut().zip(high.iter_mut()).enumerate() {
        let at = start + row * stride;
        let Some(Ok(bytes)) = plane.get(at..at + 8).map(<[u8; 8]>::try_from) else {
            return false;
        };
        let samples = u16x8_extend_low_u8x16(u64x2(u64::from_le_bytes(bytes), 0));
        let samples = i16x8_sub(samples, center);
        *low = i32x4_extend_low_i16x8(samples);
        *high = i32x4_extend_high_i16x8(samples);
    }
    // Rows: turned so that each vector is sample k of four rows.
    let (top, bottom) = transpose8(low, high);
    let top = fdct_pass(top, true);
    let bottom = fdct_pass(bottom, true);
    // Columns: turned back, lane by lane down the rows.
    let (low, high) = transpose8(top, bottom);
    let low = fdct_pass(low, false);
    let high = fdct_pass(high, false);
    for (row, (low, high)) in low.iter().zip(high.iter()).enumerate() {
        store_i32(*low, out, row * 8);
        store_i32(*high, out, row * 8 + 4);
    }
    true
}

/// Zigzag position to natural position, as `io::jpeg::writer` has it.
const ZIGZAG_TO_NATURAL: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// The swizzle that brings, out of the sixteen natural-order bytes
/// `source * 16..`, those that belong at zigzag positions `out * 16..`
/// to their places there, and zero to the other places.
const fn zigzag_selector(out: usize, source: usize) -> v128 {
    let mut lanes = [-1i8; 16];
    let mut lane = 0;
    while lane < 16 {
        let natural = ZIGZAG_TO_NATURAL[out * 16 + lane] as usize;
        if natural / 16 == source {
            lanes[lane] = (natural % 16) as i8;
        }
        lane += 1;
    }
    i8x16(
        lanes[0], lanes[1], lanes[2], lanes[3], lanes[4], lanes[5], lanes[6], lanes[7], lanes[8],
        lanes[9], lanes[10], lanes[11], lanes[12], lanes[13], lanes[14], lanes[15],
    )
}

const fn zigzag_selectors() -> [[v128; 4]; 4] {
    let mut all = [[zigzag_selector(0, 0); 4]; 4];
    let mut out = 0;
    while out < 4 {
        let mut source = 0;
        while source < 4 {
            all[out][source] = zigzag_selector(out, source);
            source += 1;
        }
        out += 1;
    }
    all
}

const ZIGZAG_SELECTORS: [[v128; 4]; 4] = zigzag_selectors();

/// Four values of a block of unsigned words as one vector.
#[inline(always)]
fn load_u32(block: &[u32; 64], at: usize) -> v128 {
    u32x4(block[at], block[at + 1], block[at + 2], block[at + 3])
}

/// Four consecutive table entries as one 64-bit lane.
#[inline(always)]
fn words_of(table: &[u16; 64], at: usize) -> u64 {
    u64::from(table[at])
        | (u64::from(table[at + 1]) << 16)
        | (u64::from(table[at + 2]) << 32)
        | (u64::from(table[at + 3]) << 48)
}

/// Four coefficients quantized: `divisor` their table entries and
/// `reciprocal` the writer's `2^32 / (8 * divisor)` rounded up. The
/// numerators are gathered into `widest` for the caller's range test.
#[inline(always)]
fn quantize4(value: v128, divisor: v128, reciprocal: v128, widest: &mut v128) -> v128 {
    let numerator = i32x4_add(i32x4_abs(value), i32x4_shl(divisor, 2));
    *widest = v128_or(*widest, numerator);
    // The quotient by eight times the divisor is the quotient by the
    // divisor of the numerator's eighth, and that, for an eighth under
    // 2^12 and a divisor under 2^8, is its product with 2^20 / divisor
    // rounded up, shifted down twenty bits: the product stays under 2^32
    // and its error under one. Rounding the writer's reciprocal up at
    // nine bits fewer gives that factor.
    let factor = u32x4_shr(i32x4_add(reciprocal, i32x4_splat(511)), 9);
    let magnitude = u32x4_shr(i32x4_mul(u32x4_shr(numerator, 3), factor), 20);
    let sign = i32x4_shr(value, 31);
    i32x4_sub(v128_xor(magnitude, sign), sign)
}

/// The quantizing loop of `io::jpeg::writer::encode_block` and the mask
/// of its zigzag loop: writes the quantized coefficients in natural
/// order and returns the mask with bit `k` set when the coefficient at
/// zigzag position `k` is not zero. `None`, when a coefficient or a
/// table entry is outside the range the arithmetic here is exact for
/// (magnitude plus four times the entry under 2^15, entry under 256):
/// the caller's own loops then do the block.
pub(crate) fn quantize(
    coefficients: &[i32; 64],
    quant: &[u16; 64],
    reciprocal: &[u32; 64],
    quantized: &mut [i32; 64],
) -> Option<u64> {
    let zero = i32x4_splat(0);
    let mut widest = zero;
    let mut divisors = zero;
    let mut zeros = [zero; 4];
    for (group, zeros) in zeros.iter_mut().enumerate() {
        let mut words = [zero; 2];
        for (half, words) in words.iter_mut().enumerate() {
            let at = group * 16 + half * 8;
            let divisor = u64x2(words_of(quant, at), words_of(quant, at + 4));
            divisors = v128_or(divisors, divisor);
            let low = quantize4(
                load_i32(coefficients, at),
                u32x4_extend_low_u16x8(divisor),
                load_u32(reciprocal, at),
                &mut widest,
            );
            let high = quantize4(
                load_i32(coefficients, at + 4),
                u32x4_extend_high_u16x8(divisor),
                load_u32(reciprocal, at + 4),
                &mut widest,
            );
            store_i32(low, quantized, at);
            store_i32(high, quantized, at + 4);
            *words = i16x8_narrow_i32x4(low, high);
        }
        // A byte of ones for each coefficient that is zero.
        *zeros = i8x16_narrow_i16x8(i16x8_eq(words[0], zero), i16x8_eq(words[1], zero));
    }
    let too_wide = u32x4_gt(widest, i32x4_splat((1 << 15) - 1));
    let too_coarse = u16x8_gt(divisors, u16x8_splat(255));
    if v128_any_true(v128_or(too_wide, too_coarse)) {
        return None;
    }
    let mut mask = 0u64;
    for (out, selectors) in ZIGZAG_SELECTORS.iter().enumerate() {
        let gathered = v128_or(
            v128_or(
                i8x16_swizzle(zeros[0], selectors[0]),
                i8x16_swizzle(zeros[1], selectors[1]),
            ),
            v128_or(
                i8x16_swizzle(zeros[2], selectors[2]),
                i8x16_swizzle(zeros[3], selectors[3]),
            ),
        );
        let nonzero = !u64::from(i8x16_bitmask(gathered)) & 0xffff;
        mask |= nonzero << (out * 16);
    }
    Some(mask)
}

/// The inner columns of `io::jpeg::reader::h2v2_fancy`, sixteen at a
/// time from column 1: returns how many it wrote, so that columns 1 to
/// that number are done and at least the last column is left.
pub(crate) fn h2v2_fancy(this: &[u8], other: &[u8], output: &mut [u8]) -> usize {
    let width = this.len().min(other.len()).min(output.len() / 2);
    let three = i16x8_splat(3);
    let mut done = 0;
    // Columns done + 1 to done + 16 read columns done to done + 17.
    while done + 18 <= width {
        let near = &this[done..done + 18];
        let far = &other[done..done + 18];
        let target = &mut output[(done + 1) * 2..(done + 17) * 2];
        let mut sums = [[i32x4_splat(0); 2]; 3];
        for (offset, sum) in sums.iter_mut().enumerate() {
            let (Ok(near), Ok(far)) = (
                <&[u8; 16]>::try_from(&near[offset..offset + 16]),
                <&[u8; 16]>::try_from(&far[offset..offset + 16]),
            ) else {
                return done;
            };
            let near = load(near);
            let far = load(far);
            sum[0] = i16x8_add(
                i16x8_mul(u16x8_extend_low_u8x16(near), three),
                u16x8_extend_low_u8x16(far),
            );
            sum[1] = i16x8_add(
                i16x8_mul(u16x8_extend_high_u8x16(near), three),
                u16x8_extend_high_u8x16(far),
            );
        }
        let [before, here, after] = sums;
        let mut even = [i32x4_splat(0); 2];
        let mut odd = [i32x4_splat(0); 2];
        for half in 0..2 {
            let tripled = i16x8_mul(here[half], three);
            even[half] = u16x8_shr(
                i16x8_add(i16x8_add(tripled, before[half]), i16x8_splat(8)),
                4,
            );
            odd[half] = u16x8_shr(
                i16x8_add(i16x8_add(tripled, after[half]), i16x8_splat(7)),
                4,
            );
        }
        let even = u8x16_narrow_i16x8(even[0], even[1]);
        let odd = u8x16_narrow_i16x8(odd[0], odd[1]);
        let low =
            i8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(even, odd);
        let high = i8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
            even, odd,
        );
        let (low_out, high_out) = target.split_at_mut(16);
        let (Ok(low_out), Ok(high_out)) = (
            <&mut [u8; 16]>::try_from(low_out),
            <&mut [u8; 16]>::try_from(high_out),
        ) else {
            return done;
        };
        store(low, low_out);
        store(high, high_out);
        done += 16;
    }
    done
}

/// Four pixels' luma from the twelve bytes at the start of `pixels`.
#[inline(always)]
fn luma4(pixels: v128) -> v128 {
    // 38,470 does not fit a signed 16-bit factor: 22,086 of it goes with
    // red and 16,384 with blue, and the sum is the same integer.
    let red_green = i8x16_swizzle(
        pixels,
        i8x16(0, -1, 1, -1, 3, -1, 4, -1, 6, -1, 7, -1, 9, -1, 10, -1),
    );
    let blue_green = i8x16_swizzle(
        pixels,
        i8x16(2, -1, 1, -1, 5, -1, 4, -1, 8, -1, 7, -1, 11, -1, 10, -1),
    );
    let first = i32x4_dot_i16x8(
        red_green,
        i16x8(
            19_595, 22_086, 19_595, 22_086, 19_595, 22_086, 19_595, 22_086,
        ),
    );
    let second = i32x4_dot_i16x8(
        blue_green,
        i16x8(7_471, 16_384, 7_471, 16_384, 7_471, 16_384, 7_471, 16_384),
    );
    u32x4_shr(
        i32x4_add(i32x4_add(first, second), i32x4_splat(1 << 15)),
        16,
    )
}

/// `io::jpeg::writer::luma_row`: `image::luma_of` over a row of RGB
/// pixels, sixteen at a time; returns how many pixels it wrote.
pub(crate) fn luma_row(rgb: &[u8], luma: &mut [u8]) -> usize {
    let mut done = 0;
    // The fourth load of a step reads four bytes past its sixteen pixels.
    while done * 3 + 52 <= rgb.len() && done + 16 <= luma.len() {
        let source = &rgb[done * 3..done * 3 + 52];
        let mut fours = [i32x4_splat(0); 4];
        for (index, four) in fours.iter_mut().enumerate() {
            let Ok(pixels) = <&[u8; 16]>::try_from(&source[index * 12..index * 12 + 16]) else {
                return done;
            };
            *four = luma4(load(pixels));
        }
        let low = i16x8_narrow_i32x4(fours[0], fours[1]);
        let high = i16x8_narrow_i32x4(fours[2], fours[3]);
        let Ok(target) = <&mut [u8; 16]>::try_from(&mut luma[done..done + 16]) else {
            return done;
        };
        store(u8x16_narrow_i16x8(low, high), target);
        done += 16;
    }
    done
}

/// Sixteen pixels of the red channel out of forty-eight bytes of RGB.
#[inline(always)]
fn reds(pixels: &[v128; 3]) -> v128 {
    let [first, second, third] = *pixels;
    let pair =
        i8x16_shuffle::<0, 3, 6, 9, 12, 15, 18, 21, 24, 27, 30, 0, 0, 0, 0, 0>(first, second);
    i8x16_shuffle::<0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 17, 20, 23, 26, 29>(pair, third)
}

/// Sixteen pixels of the green channel out of forty-eight bytes of RGB.
#[inline(always)]
fn greens(pixels: &[v128; 3]) -> v128 {
    let [first, second, third] = *pixels;
    let pair =
        i8x16_shuffle::<1, 4, 7, 10, 13, 16, 19, 22, 25, 28, 31, 0, 0, 0, 0, 0>(first, second);
    i8x16_shuffle::<0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 18, 21, 24, 27, 30>(pair, third)
}

/// Sixteen pixels of the blue channel out of forty-eight bytes of RGB.
#[inline(always)]
fn blues(pixels: &[v128; 3]) -> v128 {
    let [first, second, third] = *pixels;
    let pair =
        i8x16_shuffle::<2, 5, 8, 11, 14, 17, 20, 23, 26, 29, 0, 0, 0, 0, 0, 0>(first, second);
    i8x16_shuffle::<0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 16, 19, 22, 25, 28, 31>(pair, third)
}

/// Eight chroma values `(factors . (first, second) + 32,768 * third +
/// 2^17) >> 18`, centred on 128, in 16-bit lanes not yet held to a byte.
#[inline(always)]
fn chroma8(first: v128, second: v128, third: v128, factors: v128) -> v128 {
    let rounding = i32x4_splat(1 << 17);
    let low = i32x4_add(
        i32x4_dot_i16x8(
            i16x8_shuffle::<0, 8, 1, 9, 2, 10, 3, 11>(first, second),
            factors,
        ),
        i32x4_shl(u32x4_extend_low_u16x8(third), 15),
    );
    let high = i32x4_add(
        i32x4_dot_i16x8(
            i16x8_shuffle::<4, 12, 5, 13, 6, 14, 7, 15>(first, second),
            factors,
        ),
        i32x4_shl(u32x4_extend_high_u16x8(third), 15),
    );
    let low = i32x4_shr(i32x4_add(low, rounding), 18);
    let high = i32x4_shr(i32x4_add(high, rounding), 18);
    i16x8_add(i16x8_narrow_i32x4(low, high), i16x8_splat(128))
}

/// `io::jpeg::writer::chroma_pair`: each Cb and Cr from a two by two
/// block of RGB, eight at a time; returns how many of each it wrote.
pub(crate) fn chroma_pair(upper: &[u8], lower: &[u8], blue: &mut [u8], red: &mut [u8]) -> usize {
    let mut done = 0;
    let count = blue.len().min(red.len());
    while done * 6 + 48 <= upper.len() && done * 6 + 48 <= lower.len() && done + 8 <= count {
        let mut rows = [[i32x4_splat(0); 3]; 2];
        for (row, source) in rows.iter_mut().zip([upper, lower]) {
            let source = &source[done * 6..done * 6 + 48];
            for (index, vector) in row.iter_mut().enumerate() {
                let Ok(bytes) = <&[u8; 16]>::try_from(&source[index * 16..index * 16 + 16]) else {
                    return done;
                };
                *vector = load(bytes);
            }
        }
        // Each channel's sum over a two by two block: pairs along the
        // row, then the two rows.
        let [above, below] = &rows;
        let red_sum = i16x8_add(
            u16x8_extadd_pairwise_u8x16(reds(above)),
            u16x8_extadd_pairwise_u8x16(reds(below)),
        );
        let green_sum = i16x8_add(
            u16x8_extadd_pairwise_u8x16(greens(above)),
            u16x8_extadd_pairwise_u8x16(greens(below)),
        );
        let blue_sum = i16x8_add(
            u16x8_extadd_pairwise_u8x16(blues(above)),
            u16x8_extadd_pairwise_u8x16(blues(below)),
        );
        let blue_diff = chroma8(
            red_sum,
            green_sum,
            blue_sum,
            i16x8(
                -11_059, -21_709, -11_059, -21_709, -11_059, -21_709, -11_059, -21_709,
            ),
        );
        let red_diff = chroma8(
            green_sum,
            blue_sum,
            red_sum,
            i16x8(
                -27_439, -5_329, -27_439, -5_329, -27_439, -5_329, -27_439, -5_329,
            ),
        );
        let both = u8x16_narrow_i16x8(blue_diff, red_diff);
        blue[done..done + 8].copy_from_slice(&u64x2_extract_lane::<0>(both).to_le_bytes());
        red[done..done + 8].copy_from_slice(&u64x2_extract_lane::<1>(both).to_le_bytes());
        done += 8;
    }
    done
}
