//! The kernels where there are none: each does nothing and says so, and
//! the scalar loop that called it does all of the work. Each function's
//! contract is written here; `wasm32` keeps to it.

/// The start of `io::jpeg::reader::ycbcr_to_rgb`: returns how many pixels
/// it wrote.
#[inline(always)]
pub(crate) fn ycbcr_to_rgb(_y: &[u8], _cb: &[u8], _cr: &[u8], _out: &mut [u8]) -> usize {
    0
}

/// The inner columns of `io::jpeg::reader::h2v2_fancy` from column 1:
/// returns how many it wrote, so that columns 1 to that number are done.
/// At most the width less two, which leaves the last column to the loop.
#[inline(always)]
pub(crate) fn h2v2_fancy(_this: &[u8], _other: &[u8], _output: &mut [u8]) -> usize {
    0
}

/// The two passes of `io::jpeg::reader::idct`: whether they were done.
#[inline(always)]
pub(crate) fn idct(_input: &[i32; 64], _out: &mut [u8; 64]) -> bool {
    false
}

/// The block of a plane whose first sample is at `start`, its rows
/// `stride` apart, centred on zero and through `io::jpeg::writer::fdct`:
/// whether it was done.
#[inline(always)]
pub(crate) fn fdct_samples(
    _plane: &[u8],
    _start: usize,
    _stride: usize,
    _out: &mut [i32; 64],
) -> bool {
    false
}

/// The quantizing of `io::jpeg::writer::encode_block`: writes the
/// quantized coefficients in natural order and returns the mask with bit
/// `k` set when the coefficient at zigzag position `k` is not zero.
/// `None`, with the block still to do, when it was not done.
#[inline(always)]
pub(crate) fn quantize(
    _coefficients: &[i32; 64],
    _quant: &[u16; 64],
    _reciprocal: &[u32; 64],
    _quantized: &mut [i32; 64],
) -> Option<u64> {
    None
}

/// The start of `io::jpeg::writer::luma_row`: returns how many pixels'
/// luma it wrote.
#[inline(always)]
pub(crate) fn luma_row(_rgb: &[u8], _luma: &mut [u8]) -> usize {
    0
}

/// The start of `io::jpeg::writer::chroma_pair`: returns how many samples
/// it wrote to each of the two planes.
#[inline(always)]
pub(crate) fn chroma_pair(
    _upper: &[u8],
    _lower: &[u8],
    _blue: &mut [u8],
    _red: &mut [u8],
) -> usize {
    0
}
