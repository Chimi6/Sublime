//! Hand-written vector kernels for the loops the compiler's vectoriser
//! leaves slow in the fast WebAssembly module (`sublime-fast.wasm`, built
//! with `+simd128`). `DOCS/benchmarks/wasm.md` has what each buys, and the
//! ones that were tried and bought too little.
//!
//! A kernel does the start of a scalar loop that stays where it was, in the
//! codec: a whole number of vectors' worth, and it says how much it did.
//! The loop, which is the reference and the only code on every other
//! target, does the rest. A kernel must write exactly the bytes that loop
//! would, for every input; `check` holds each one to that.
//!
//! The kernels are in `wasm32`, compiled only for that target with the
//! feature on. Everywhere else `absent` stands in: the same functions,
//! doing nothing, which the compiler folds away. Both are safe code:
//! WebAssembly's vector intrinsics are safe functions where the feature is
//! on, and vectors are read from and written to arrays, not pointers.

pub mod check;

/// Whether this build has the kernels: the fast WebAssembly module.
pub const HAS_KERNELS: bool = cfg!(all(target_arch = "wasm32", target_feature = "simd128"));

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
mod absent;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod wasm32;

#[cfg(not(all(target_arch = "wasm32", target_feature = "simd128")))]
pub(crate) use absent::{
    chroma_pair, fdct_samples, h2v2_fancy, idct, luma_row, quantize, ycbcr_to_rgb,
};
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub(crate) use wasm32::{
    chroma_pair, fdct_samples, h2v2_fancy, idct, luma_row, quantize, ycbcr_to_rgb,
};
