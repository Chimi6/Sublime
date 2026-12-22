//! The vector kernels' check as a module of its own: `sublime::simd::check`
//! built as the fast module is built (`--profile fast`, `+simd128`), so
//! that the kernels run beside their scalar references inside an engine.
//! `scripts/check-wasm.sh` builds it and `wasm/simd-check.mjs` runs it.
//!
//! One export, no memory handed either way: `simd_check` returns 0 when
//! every kernel agrees with its reference, 1 when one does not, and 2
//! when the build has no kernels to check (it was built without SIMD).

#[unsafe(no_mangle)]
pub extern "C" fn simd_check() -> u32 {
    if !sublime::simd::HAS_KERNELS {
        return 2;
    }
    match sublime::simd::check::disagreement() {
        None => 0,
        Some(_) => 1,
    }
}

/// The kernel that disagrees, as its place in `sublime::simd::check::NAMES`
/// (the script holds the same list), or the list's length when none does.
#[unsafe(no_mangle)]
pub extern "C" fn simd_check_failure() -> u32 {
    let failed = sublime::simd::check::disagreement();
    let names = sublime::simd::check::NAMES;
    names
        .iter()
        .position(|name| Some(*name) == failed)
        .unwrap_or(names.len()) as u32
}
