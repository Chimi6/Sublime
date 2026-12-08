#!/usr/bin/env bash
# Manual benchmark runner. Builds sublime and the harness in release, then
# runs one pair's script and the binary-wide measurements (size, startup).
# Results are recorded by hand in DOCS/benchmarks/<pair>.md; see the README
# there for when to run this and how to write up a result.
#
# Usage: bench/run.sh <pair> [rows]     e.g. bench/run.sh csv-json 10000000
set -euo pipefail
cd "$(dirname "$0")/.."

pair="${1:-}"
rows="${2:-10000000}"
if [ -z "$pair" ] || { [ "$pair" != binary ] && [ ! -f "bench/pairs/${pair}.sh" ]; }; then
  echo "usage: bench/run.sh <pair> [rows]   or   bench/run.sh binary" >&2
  echo "pairs: $(ls bench/pairs | sed 's/\.sh$//' | tr '\n' ' ')" >&2
  exit 4
fi

data="bench/data"
mkdir -p "$data"

echo "== building"
cargo build --release --quiet
(cd bench && cargo build --release --quiet)
sublime="target/release/sublime"
bench="bench/target/release/sublime-bench"

# GNU time: `/usr/bin/time` on Linux, `gtime` on macOS (brew install gnu-time).
time_bin="$(command -v gtime || echo /usr/bin/time)"

# time_cmd <label> <command...> : prints "label median_seconds max_rss_kb"
# over three runs (or $bench_runs, which a pair whose commands take
# milliseconds raises), wall clock per run, peak RSS from GNU time.
time_cmd() {
  local label="$1"; shift
  local rss=""
  local results=()
  # An output under $data/out-* is removed before each run, so every
  # run writes a fresh file: replacing an existing one costs a writeback
  # on btrfs and ext4 for a rename into place (ours, atomic) and not for
  # a truncate (the crates'), which is the file system, not the converter.
  local last="${!#}"
  local run
  for run in $(seq "${bench_runs:-3}"); do
    case "$(basename -- "$last")" in out-*) rm -f -- "$last" ;; esac
    local start end
    start="$(date +%s.%N)"
    "$time_bin" -f "%M" -o "$data/rss.txt" "$@"
    end="$(date +%s.%N)"
    results+=("$(echo "$end - $start" | bc -l)")
    # A conversion that reports losses exits 2, and GNU time then puts a
    # status line ahead of the number; the number is always the last line.
    rss="$(tail -n 1 "$data/rss.txt")"
  done
  local median
  median="$(printf '%s\n' "${results[@]}" | sort -n | sed -n "$(( (${#results[@]} + 1) / 2 ))p")"
  echo "$label $median $rss"
}
# The core the startup line is pinned to: the one with the highest top
# frequency (a performance core where there are two kinds), the lowest
# numbered of those; 0 where the kernel does not say.
fastest_cpu() {
  local best=0 best_khz=0 file cpu khz
  for file in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/cpuinfo_max_freq; do
    [ -r "$file" ] || continue
    cpu="${file#/sys/devices/system/cpu/cpu}"; cpu="${cpu%%/*}"
    khz="$(cat "$file")"
    if [ "$khz" -gt "$best_khz" ] || { [ "$khz" -eq "$best_khz" ] && [ "$cpu" -lt "$best" ]; }; then
      best="$cpu"; best_khz="$khz"
    fi
  done
  echo "$best"
}
mbps() { awk "BEGIN{printf \"%.1f\", $1 / $2 / 1048576}"; }
mb() { awk "BEGIN{printf \"%.1f\", $1 / 1048576}"; }
seconds_of() { echo "$1" | awk '{print $2}'; }
rss_of() { echo "$1" | awk '{print $3}'; }
rss_mb() { awk "BEGIN{printf \"%.1f\", $1 / 1024}"; }
pass() { if [ "$1" = "1" ]; then echo PASS; else echo FAIL; fi; }
row() { local out="|"; local cell; for cell in "$@"; do out="$out $cell |"; done; echo "$out"; }

# One reference column by default. A pair with two reference tools overrides
# table_header and table_sep before run_pair to add a column, and calls `row`
# with the extra cell (Target, Ours, Reference 1, Reference 2, Result).
table_header="| Target | Ours | Reference | Result |"
table_sep="|---|---|---|---|"

# The pair script defines run_pair, which prints its table rows in the
# standard form (DOCS/benchmarks/README.md): one throughput row and one
# peak memory row per direction and input shape. `binary` prints the
# binary-wide rows instead (size, startup), recorded in binary.md per
# release rather than in every pair.
if [ "$pair" = binary ]; then
  echo
  echo "$table_header"
  echo "$table_sep"
  size_bytes="$(wc -c < "$sublime" | tr -d ' ')"
  size_budget="$(tr -d '[:space:]' < size-budget)"
  row "Binary size, gnu (bytes)" "$size_bytes" "<= ${size_budget} (size-budget, what CI checks)" "$(pass "$(echo "$size_bytes <= $size_budget" | bc -l)")"
  if command -v rustup >/dev/null && rustup target list --installed | grep -q x86_64-unknown-linux-musl; then
    cargo build --release --quiet --target x86_64-unknown-linux-musl
    musl_bytes="$(wc -c < target/x86_64-unknown-linux-musl/release/sublime | tr -d ' ')"
    row "Binary size, musl static (bytes, the release asset)" "$musl_bytes" "recorded" "n/a"
  fi
  if command -v rustup >/dev/null && rustup target list --installed | grep -q wasm32-unknown-unknown; then
    cargo build --release --quiet --target wasm32-unknown-unknown --manifest-path wasm/Cargo.toml
    wasm_module="wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm"
    wasm_bytes="$(wc -c < "$wasm_module" | tr -d ' ')"
    wasm_budget="$(tr -d '[:space:]' < wasm/size-budget)"
    wasm_gzip_bytes="$(gzip -9 -c "$wasm_module" | wc -c | tr -d ' ')"
    row "WebAssembly module (bytes)" "$wasm_bytes" "<= ${wasm_budget} (wasm/size-budget, what CI checks)" "$(pass "$(echo "$wasm_bytes <= $wasm_budget" | bc -l)")"
    row "WebAssembly module, gzipped (bytes, what a browser downloads)" "$wasm_gzip_bytes" "recorded" "n/a"
  fi
  printf 'a,b\n1,2\n' > "$data/tiny.csv"
  # `true` is /bin/true on Linux and /usr/bin/true on macOS.
  true_bin=/bin/true; [ -x "$true_bin" ] || true_bin=/usr/bin/true
  # Ours and the floor run alternately, each from its spawn to its exit
  # (bench/src/startup.rs), pinned to one core where `taskset` exists: the
  # children inherit it, so none starts on a core that has to wake first.
  # Printed: the difference of the two medians, each median, ours to its
  # first byte of output, and the floor's 10th and 90th percentiles.
  startup_pin=(); startup_where="not pinned"
  startup_cpu="$(fastest_cpu)"
  if command -v taskset >/dev/null && taskset -c "$startup_cpu" true 2>/dev/null; then
    startup_pin=(taskset -c "$startup_cpu"); startup_where="pinned to cpu $startup_cpu"
  fi
  startup_line="$(${startup_pin[@]+"${startup_pin[@]}"} "$bench" startup "$sublime" "$data/tiny.csv" "$true_bin")"
  read -r above_floor ours_ms floor_ms first_byte_ms floor_low floor_high <<< "$startup_line"
  startup_result="$(pass "$(echo "$above_floor < 1" | bc -l)")"
  # Ours does everything the floor does and more, so a difference below
  # zero is a measurement that went wrong, never a pass; and a floor whose
  # runs differ by half again was measured on a disturbed machine.
  if [ "$(echo "$above_floor < 0" | bc -l)" = 1 ]; then
    startup_result="INVALID (below the floor: run again)"
  elif [ "$(echo "$floor_high > $floor_low * 1.5" | bc -l)" = 1 ]; then
    startup_result="$startup_result (disturbed: the floor ran $floor_low to $floor_high; run again)"
  fi
  row "Startup above spawn floor (ms, 1 KB file)" "$above_floor (ours $ours_ms, floor $floor_ms, spawn to exit, $startup_where; first output byte at $first_byte_ms)" "< 1" "$startup_result"
else
  # shellcheck source=/dev/null
  source "bench/pairs/${pair}.sh"
  echo
  echo "$table_header"
  echo "$table_sep"
  run_pair
fi

cpus="$(nproc 2>/dev/null || sysctl -n hw.ncpu)"
brand="$(sysctl -n machdep.cpu.brand_string 2>/dev/null || awk -F: '/model name/{print $2; exit}' /proc/cpuinfo 2>/dev/null | sed 's/^ *//')"
echo
echo "commit: $(git rev-parse --short HEAD)"
echo "machine: $(uname -srm), ${cpus} cpus${brand:+, ${brand}}"
