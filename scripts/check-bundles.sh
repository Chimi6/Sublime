#!/usr/bin/env bash
# Builds the browser bundles, the module with some format families only
# (wasm/README.md, Bundles), each small and fast, into wasm/target/bundles/
# as the release names them; tests each with wasm/bundle.mjs (what it lists
# and leaves out, a sample of each family, the hostile cases it reads, the
# small and fast builds writing the same bytes); and fails when one is
# larger than its byte count in wasm/size-budget-<bundle>[-fast].
# scripts/check-wasm.sh runs it after the full modules.
set -euo pipefail
cd "$(dirname "$0")/.."
# A bundle: its name, then the families it is built with.
bundles=(
  "images images"
  "images-heic heic"
  "data data,spreadsheets"
  "documents documents,pdf,iwork"
)
# As scripts/check-wasm.sh builds the full modules: the checkout's path
# mapped away, in cargo's encoded form.
separator=$'\037'
flags="--remap-path-prefix=$(pwd)/="
if [ -n "${RUSTFLAGS:-}" ]; then
  flags="$(printf '%s' "$RUSTFLAGS" | tr -s ' ' "$separator")${separator}${flags}"
fi
# Their own target directory: the full modules stay where the release
# takes them from.
target="wasm/target/bundles-build"
built="$target/wasm32-unknown-unknown"
out="wasm/target/bundles"
mkdir -p "$out"
failed=0
fits() {
  local path=$1 budget_file=$2
  local actual budget
  actual="$(wc -c < "$path" | tr -d ' ')"
  budget="$(tr -d '[:space:]' < "$budget_file")"
  echo "$(basename "$path"): ${actual} bytes (budget ${budget}, ${budget_file})"
  if [ "$actual" -gt "$budget" ]; then
    echo "$(basename "$path") exceeds its size budget" >&2
    failed=1
  fi
}
for bundle in "${bundles[@]}"; do
  set -- $bundle
  name=$1
  features=$2
  CARGO_ENCODED_RUSTFLAGS="$flags" \
    cargo build --release --quiet --target wasm32-unknown-unknown \
    --manifest-path wasm/Cargo.toml --target-dir "$target" --features "$features"
  cp "$built/release/sublime_wasm.wasm" "$out/sublime-${name}.wasm"
  CARGO_ENCODED_RUSTFLAGS="${flags}${separator}-Ctarget-feature=+simd128" \
    cargo build --profile fast --quiet --target wasm32-unknown-unknown \
    --manifest-path wasm/Cargo.toml --target-dir "$target" --features "$features"
  cp "$built/fast/sublime_wasm.wasm" "$out/sublime-${name}-fast.wasm"
  node wasm/bundle.mjs "$features" "$out/sublime-${name}.wasm" "$out/sublime-${name}-fast.wasm"
  fits "$out/sublime-${name}.wasm" "wasm/size-budget-${name}"
  fits "$out/sublime-${name}-fast.wasm" "wasm/size-budget-${name}-fast"
done
exit "$failed"
