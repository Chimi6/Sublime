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

# The fastest core this process may run on, for the pairs that pin their
# commands to it (`bench_pin`): the one with the highest top frequency,
# which on a processor with two kinds of core is a performance core. Empty
# without `taskset` or the frequency files (macOS), and then nothing pins.
fast_cpu=""
if command -v taskset >/dev/null 2>&1; then
  fast_cpu="$(for file in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/cpuinfo_max_freq; do
    [ -r "$file" ] || continue
    cpu="${file#/sys/devices/system/cpu/cpu}"
    echo "$(cat "$file") ${cpu%%/*}"
  done | sort -k1,1nr -k2,2n | head -n 1 | awk '{print $2}')"
  if [ -n "$fast_cpu" ] && ! taskset -c "$fast_cpu" true 2>/dev/null; then fast_cpu=""; fi
fi

# time_cmd <label> <command...> : prints "label median_seconds max_rss_kb"
# over three runs (or $bench_runs, which a pair whose commands take
# milliseconds raises), wall clock per run, peak RSS from GNU time.
# A pair whose commands run on one thread for milliseconds also sets
# bench_pin=1, and each then runs on `fast_cpu`: left to the scheduler, a
# process that short lands on either kind of core of a hybrid processor
# and moves between them, and one binary measured 35 to 54 MB/s from run
# to run where pinned runs agree within 2%.
time_cmd() {
  local label="$1"; shift
  local rss=""
  local results=()
  local pin=()
  if [ -n "${bench_pin:-}" ] && [ -n "$fast_cpu" ]; then pin=(taskset -c "$fast_cpu"); fi
  # An output named out-* is removed before each run, wherever it stands
  # in the command, so every run writes a fresh file: replacing an
  # existing one costs a writeback on btrfs and ext4 for a rename into
  # place (ours, atomic) and not for a truncate (the crates'), which is
  # the file system, not the converter (7 ms of a 15 ms conversion that
  # writes 17 MB).
  local run argument
  for run in $(seq "${bench_runs:-3}"); do
    for argument in "$@"; do
      case "$(basename -- "$argument")" in out-*) rm -f -- "$argument" ;; esac
    done
    local start end
    start="$(date +%s.%N)"
    ${pin[@]+"${pin[@]}"} "$time_bin" -f "%M" -o "$data/rss.txt" "$@"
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
  startup_ms="$("$bench" startup "$sublime" "$data/tiny.csv")"
  # `true` is /bin/true on Linux and /usr/bin/true on macOS.
  true_bin=/bin/true; [ -x "$true_bin" ] || true_bin=/usr/bin/true
  floor_ms="$("$bench" spawn-baseline "$true_bin")"
  above_floor="$(echo "$startup_ms - $floor_ms" | bc -l)"
  row "Startup above spawn floor (ms, 1 KB file)" "$(printf '%.3f' "$above_floor") (spawn $(printf '%.3f' "$startup_ms"), floor $(printf '%.3f' "$floor_ms"))" "< 1" "$(pass "$(echo "$above_floor < 1" | bc -l)")"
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
