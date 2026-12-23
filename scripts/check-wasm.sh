#!/usr/bin/env bash
# Builds the three WebAssembly modules, runs the smoke and hostile-input
# tests on each under node, checks that they convert to the same bytes and
# that the vector kernels of the fast and the threaded one write what their
# scalar loops write, and fails when any is larger than its byte count: the
# small module (`sublime.wasm`, optimised for size, runs on any engine)
# against wasm/size-budget, the fast one (`sublime-fast.wasm`, optimised for
# speed with 128-bit SIMD) against wasm/size-budget-fast, and the threaded
# one (`sublime-threads.wasm`, the fast one's code with threads) against
# wasm/size-budget-threads. Needs the targets wasm32-unknown-unknown and
# wasm32-wasip1-threads (`rustup target add`).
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
# The fast module: the `fast` profile of wasm/Cargo.toml (opt-level 3) and
# SIMD, which a profile cannot ask for, so the flag is given here.
CARGO_ENCODED_RUSTFLAGS="${flags}${separator}-Ctarget-feature=+simd128" \
  cargo build --profile fast --quiet --target wasm32-unknown-unknown --manifest-path wasm/Cargo.toml
# The fast module's vector kernels beside their scalar references
# (wasm/examples/simd_check.rs), built the same way.
CARGO_ENCODED_RUSTFLAGS="${flags}${separator}-Ctarget-feature=+simd128" \
  cargo build --profile fast --quiet --target wasm32-unknown-unknown --manifest-path wasm/Cargo.toml --example simd_check
# The threaded module: the fast module's profile and SIMD for the target
# whose standard library has threads, with the crate's `threads` feature
# (the library's writers start threads; the crate brings an allocator that
# threads do not queue for). Its memory is shared and imported, and a shared
# memory states how far it may grow: 4 GiB, as far as the other two can.
CARGO_ENCODED_RUSTFLAGS="${flags}${separator}-Ctarget-feature=+simd128${separator}-Clink-arg=--max-memory=4294967296" \
  cargo build --profile fast --quiet --features threads --target wasm32-wasip1-threads --manifest-path wasm/Cargo.toml
module="wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm"
fast_module="wasm/target/wasm32-unknown-unknown/fast/sublime_wasm.wasm"
threads_module="wasm/target/wasm32-wasip1-threads/fast/sublime_wasm.wasm"
# SUBLIME_WASM_BUILD_ONLY=1: build the three modules and stop (CI's bundle
# job needs them built, not tested again).
if [ -n "${SUBLIME_WASM_BUILD_ONLY:-}" ]; then
  exit 0
fi
node wasm/smoke.mjs
node wasm/hostile.mjs
node wasm/smoke.mjs "$fast_module"
node wasm/hostile.mjs "$fast_module"
# Media: the container conversions, the planned copy, and the push muxer,
# through the plain loader on both modules and the threaded loader on its.
node wasm/media.mjs "$module"
node wasm/media.mjs "$fast_module"
# The muxer as a video export uses it (in a worker, fast start, order,
# timing, priming, colour, WebM's index) and the streaming AAC encoder
# against encodeAudio; with ffprobe installed, every file is given to it.
node wasm/muxer.mjs "$module"
node wasm/muxer.mjs "$fast_module"
# `remux` out of the containers without an index (Matroska, WebM, Ogg,
# MPEG-TS), read through in slices: every fixture into every container with
# every option against `convert`, on the same loaders and modules.
node wasm/remux.mjs "$module"
node wasm/remux.mjs "$fast_module"
# Audio decoded a chunk at a time from a file never held (`decodeAudio`,
# `probeAudio`): every audio fixture against `convert`, spans, errors, and
# an hour's WAV made as it is read, on the same loaders and modules.
node wasm/decode.mjs "$module"
node wasm/decode.mjs "$fast_module"
# PDF pages drawn from an open file (`openPdf`), on the same loaders and
# modules.
node wasm/pdf.mjs "$module"
node wasm/pdf.mjs "$fast_module"
# A file opened for its packets (`openDemuxer`): every demuxer fixture's
# index, flags, packets and description against what ffprobe and ffmpeg's
# trace of the packets' headers say (tests/fixtures/demux/*.expected).
node wasm/demux.mjs "$module"
node wasm/demux.mjs "$fast_module"
# Subtitle tracks written by `createMuxer` and read by `openDemuxer`, and
# subtitle files.
node wasm/subtitles.mjs "$module"
node wasm/subtitles.mjs "$fast_module"
# A picture traced into SVG (`openTracer`): the options, runs made stale
# by the next, and the same drawing as `convert` makes.
node wasm/trace.mjs "$module"
node wasm/trace.mjs "$fast_module"
# Animations read and written a frame at a time (`openAnimation`,
# `createAnimationEncoder`), against what Pillow and ffmpeg compose.
node wasm/animation.mjs "$module"
node wasm/animation.mjs "$fast_module"
# The threaded module runs on workers behind an asynchronous loader, so it
# has a test of its own for what smoke.mjs and hostile.mjs cover, and for
# its pool, its crashes and its fallback to the other two.
node wasm/threads.mjs "$threads_module" "$fast_module" "$module"
node wasm/media.mjs "$threads_module" threads
node wasm/muxer.mjs "$threads_module" threads
node wasm/remux.mjs "$threads_module" threads
node wasm/decode.mjs "$threads_module" threads
node wasm/demux.mjs "$threads_module" threads
node wasm/subtitles.mjs "$threads_module" threads
node wasm/trace.mjs "$threads_module" threads
node wasm/animation.mjs "$threads_module" threads
node wasm/pdf.mjs "$threads_module" threads
# The crash of a thread that had not seen the memory grow: 200 first
# conversions on new instances, several at once (about 25 s on four cores),
# then the module's allocator stressed on 60 more (`stressMemory`).
node wasm/threads-stress.mjs "$threads_module"
# agree.mjs also holds the kernels the threaded module shares with the fast
# one to the small module's scalar loops, at every width a kernel steps over.
node wasm/agree.mjs "$module" "$fast_module" "$threads_module"
node wasm/simd-check.mjs wasm/target/wasm32-unknown-unknown/fast/examples/simd_check.wasm
failed=0
fits() {
  local name=$1 path=$2 budget_file=$3
  local actual budget
  actual="$(wc -c < "$path" | tr -d ' ')"
  budget="$(tr -d '[:space:]' < "$budget_file")"
  echo "${name}: ${actual} bytes (budget ${budget}, ${budget_file})"
  if [ "$actual" -gt "$budget" ]; then
    echo "${name} exceeds its size budget" >&2
    failed=1
  fi
}
fits "wasm module" "$module" wasm/size-budget
fits "fast wasm module" "$fast_module" wasm/size-budget-fast
fits "threaded wasm module" "$threads_module" wasm/size-budget-threads
# The browser bundles: the module with some format families only. CI runs
# them as a job of their own (SUBLIME_SKIP_BUNDLES=1 here); a release runs them.
if [ -z "${SUBLIME_SKIP_BUNDLES:-}" ]; then
  scripts/check-bundles.sh || failed=1
fi
exit "$failed"
