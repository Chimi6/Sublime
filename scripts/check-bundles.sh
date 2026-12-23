#!/usr/bin/env bash
# Builds the browser bundles, the module with some format families only
# (wasm/README.md, Bundles), into wasm/target/bundles/ as the release names
# them: each small and fast, and threaded where threads pay (the image and
# audio writers start threads; the others' barely do), and media too, for
# a page that is on the threaded loader (a copy starts no thread: its
# threaded build is the fast one for that loader). Tests each with
# wasm/bundle.mjs (what it lists and leaves out, a sample of each family,
# the hostile cases it reads, its builds writing the same bytes, and the
# threaded one against the full threaded module); fails when one is larger
# than its byte count in wasm/size-budget-<bundle>[-fast|-threads]; and
# writes wasm/target/bundles/bundles.json, the list a page picks from
# (wasm/manifest.mjs). scripts/check-wasm.sh runs it after the full
# modules, which the threaded tests and the list need.
set -euo pipefail
cd "$(dirname "$0")/.."
# A bundle: its name, the families it is built with, and whether it has a
# threaded build.
bundles=(
  "images images threads"
  "images-heic heic threads"
  "images-svg svg threads"
  "images-animation animation threads"
  "pdf pdf-render threads"
  # Without Windows Media Audio: take `,wma` out (NOTICE says why one might).
  "audio audio,media,wma threads"
  "media media threads"
  "data data,spreadsheets -"
  "data-extra data-extra,spreadsheets -"
  "documents documents,pdf,iwork -"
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
out="wasm/target/bundles"
full_threads="wasm/target/wasm32-wasip1-threads/fast/sublime_wasm.wasm"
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
listed=(
  "wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm:sublime.wasm:all:small"
  "wasm/target/wasm32-unknown-unknown/fast/sublime_wasm.wasm:sublime-fast.wasm:all:fast"
  "${full_threads}:sublime-threads.wasm:all:threads"
)
for bundle in "${bundles[@]}"; do
  set -- $bundle
  name=$1
  features=$2
  threads=$3
  CARGO_ENCODED_RUSTFLAGS="$flags" \
    cargo build --release --quiet --target wasm32-unknown-unknown \
    --manifest-path wasm/Cargo.toml --target-dir "$target" --features "$features"
  cp "$target/wasm32-unknown-unknown/release/sublime_wasm.wasm" "$out/sublime-${name}.wasm"
  CARGO_ENCODED_RUSTFLAGS="${flags}${separator}-Ctarget-feature=+simd128" \
    cargo build --profile fast --quiet --target wasm32-unknown-unknown \
    --manifest-path wasm/Cargo.toml --target-dir "$target" --features "$features"
  cp "$target/wasm32-unknown-unknown/fast/sublime_wasm.wasm" "$out/sublime-${name}-fast.wasm"
  listed+=("$out/sublime-${name}.wasm:sublime-${name}.wasm:${features}:small")
  listed+=("$out/sublime-${name}-fast.wasm:sublime-${name}-fast.wasm:${features}:fast")
  tested=()
  if [ "$threads" = threads ]; then
    # As check-wasm.sh builds the full threaded module.
    CARGO_ENCODED_RUSTFLAGS="${flags}${separator}-Ctarget-feature=+simd128${separator}-Clink-arg=--max-memory=4294967296" \
      cargo build --profile fast --quiet --target wasm32-wasip1-threads \
      --manifest-path wasm/Cargo.toml --target-dir "$target" --features "threads,${features}"
    cp "$target/wasm32-wasip1-threads/fast/sublime_wasm.wasm" "$out/sublime-${name}-threads.wasm"
    listed+=("$out/sublime-${name}-threads.wasm:sublime-${name}-threads.wasm:${features}:threads")
    tested=(--threads "$out/sublime-${name}-threads.wasm" "$full_threads")
  fi
  if [ "$features" = animation ]; then node wasm/animation.mjs "$out/sublime-${name}.wasm"; fi
  node wasm/bundle.mjs "$features" "$out/sublime-${name}.wasm" "$out/sublime-${name}-fast.wasm" "${tested[@]}"
  if [ "$features" = svg ]; then
    node wasm/trace.mjs "$out/sublime-${name}.wasm"
    node wasm/trace.mjs "$out/sublime-${name}-fast.wasm"
    node wasm/trace.mjs "$out/sublime-${name}-threads.wasm" threads
  fi
  fits "$out/sublime-${name}.wasm" "wasm/size-budget-${name}"
  fits "$out/sublime-${name}-fast.wasm" "wasm/size-budget-${name}-fast"
  if [ "$threads" = threads ]; then
    fits "$out/sublime-${name}-threads.wasm" "wasm/size-budget-${name}-threads"
  fi
done
node wasm/manifest.mjs "$out/bundles.json" "${listed[@]}"
# Each entry's `files` against what its loader imports.
node wasm/bundle.mjs --manifest "$out/bundles.json"
exit "$failed"
