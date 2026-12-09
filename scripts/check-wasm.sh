#!/usr/bin/env bash
# Builds the WebAssembly module, runs its smoke and hostile-input tests
# under node, and fails when the module is larger than the byte count in
# wasm/size-budget.
set -euo pipefail
cd "$(dirname "$0")/.."
# The library is a path dependency outside the wasm crate, so its files reach
# the compiler by absolute path and every panic location in the module would
# name this checkout's directory (125 of them). Mapped away, the module is the
# same size wherever it is built and says nothing of the machine that built it.
# The flags go in cargo's encoded form (one flag per unit separator), which
# takes a checkout path with spaces in it; RUSTFLAGS, if set, comes first.
separator=$'\037'
flags="--remap-path-prefix=$(pwd)/="
if [ -n "${RUSTFLAGS:-}" ]; then
  flags="$(printf '%s' "$RUSTFLAGS" | tr -s ' ' "$separator")${separator}${flags}"
fi
CARGO_ENCODED_RUSTFLAGS="$flags" \
  cargo build --release --quiet --target wasm32-unknown-unknown --manifest-path wasm/Cargo.toml
module="wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm"
node wasm/smoke.mjs
node wasm/hostile.mjs
actual="$(wc -c < "$module" | tr -d ' ')"
budget="$(tr -d '[:space:]' < wasm/size-budget)"
echo "wasm module: ${actual} bytes (budget ${budget})"
if [ "$actual" -gt "$budget" ]; then
  echo "wasm module exceeds size budget" >&2
  exit 1
fi
