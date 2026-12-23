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

# Inputs and outputs: bench/data, or the directory $SUBLIME_BENCH_DATA
# names (a scratch disk, or a set kept apart from another run's).
data="${SUBLIME_BENCH_DATA:-bench/data}"
mkdir -p "$data"

echo "== building"
cargo build --release --quiet
(cd bench && cargo build --release --quiet)
sublime="target/release/sublime"
bench="bench/target/release/sublime-bench"

# GNU time: `/usr/bin/time` on Linux, `gtime` on macOS (brew install gnu-time).
time_bin="$(command -v gtime || echo /usr/bin/time)"

# What a reference column holds when its tool is not on this machine:
# never a timing (a command that is not there fails at once, which would
# read as the fastest converter in the table), and never a line ours is
# judged against.
tool_missing="n/a (tool not installed)"
have() { command -v "$1" >/dev/null 2>&1; }

# Generated inputs. Each is kept from run to run with a recipe beside it
# (<file>.recipe): the command that made it, the size of every file under
# $data that command read, and the size it came out at. An input is made
# again when its recipe is not the one this run would write: made with
# other parameters (another row count, another side), from a source that
# has since changed, by a harness that recorded none, cut short while it
# was being written, or changed in size since. So a file left by an
# earlier, smaller run is never measured as if it were this run's.
#
#   gen <file> <command...>     make <file> with the command unless it is fresh
#   fresh <file> <words...>     whether <file> is there and its recipe is this one
#   stale <file> <words...>     the opposite, saying why on standard error
#   made <file> <words...>      record the recipe after making <file> by hand
#
# <words> are the command for `gen`; where several commands make a file,
# they are whatever names the method and its parameters.
recipe_text() {
  local file="$1" word; shift
  printf 'made by:'; printf ' %q' "$@"; printf '\n'
  for word in "$@"; do
    case "$word" in
      "$file") ;;
      "$data"/*) [ -f "$word" ] && printf 'from: %s (%s bytes)\n' "$word" "$(wc -c < "$word" | tr -d ' ')" ;;
    esac
  done
  return 0
}
fresh() {
  local file="$1"
  [ -f "$file" ] && [ -f "$file.recipe" ] || return 1
  [ "$(cat "$file.recipe")" = "$(recipe_text "$@"; printf 'bytes: %s\n' "$(wc -c < "$file" | tr -d ' ')")" ]
}
stale() {
  local file="$1"
  fresh "$@" && return 1
  if [ -f "$file" ]; then
    if [ ! -f "$file.recipe" ]; then
      echo "== making $file again: nothing records how it was made" >&2
    elif [ "$(head -n 1 "$file.recipe")" != "$(recipe_text "$@" | head -n 1)" ]; then
      echo "== making $file again: it was made another way" >&2
      echo "   was:  $(head -n 1 "$file.recipe")" >&2
      echo "   want: $(recipe_text "$@" | head -n 1)" >&2
    elif [ "$(sed '$d' "$file.recipe")" != "$(recipe_text "$@")" ]; then
      echo "== making $file again: a file it was made from has changed" >&2
    else
      echo "== making $file again: it is not the size it was made at (cut short, or replaced)" >&2
    fi
  fi
  rm -f "$file.recipe"
  return 0
}
made() {
  local file="$1"
  [ -f "$file" ] || { echo "== $file was not made" >&2; return 1; }
  { recipe_text "$@"; printf 'bytes: %s\n' "$(wc -c < "$file" | tr -d ' ')"; } > "$file.recipe"
}
gen() {
  local file="$1"; shift
  stale "$file" "$@" || return 0
  rm -f "$file"
  "$@" || { rm -f "$file"; echo "== $file could not be made: $1 failed" >&2; return 1; }
  made "$file" "$@"
}

# Pinning. Every timed command runs under `taskset` on the machine's
# fastest core: left to the scheduler, a process lands on either kind of
# core of a hybrid processor and moves between them (one binary measured
# 35 to 54 MB/s from run to run where pinned runs agree within 2%), and a
# short one may start on a core that has to wake first. A pair sets
# `bench_pin` before `run_pair` to choose otherwise, and says why:
#
#   bench_pin=core   the default: the core with the highest top frequency
#                    (the lowest numbered of those), `fast_cpu`
#   bench_pin=set    for a pair whose converter or reference works on many
#                    threads: every core whose top frequency is within a
#                    tenth of the highest (the performance cores of a
#                    hybrid processor, every core of any other),
#                    `fast_set`; ours and the references get the same set
#   bench_pin=none   the scheduler's choice
#
# Without `taskset` or the kernel's frequency files (macOS) nothing is
# pinned. Time rows carry what was used in brackets, and so does the
# `pinning:` line under the table.
fast_cpu=""
fast_set=""
if command -v taskset >/dev/null 2>&1; then
  cpu_frequencies="$(for file in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/cpuinfo_max_freq; do
    [ -r "$file" ] || continue
    cpu="${file#/sys/devices/system/cpu/cpu}"
    echo "$(cat "$file") ${cpu%%/*}"
  done | sort -k1,1nr -k2,2n)"
  fast_cpu="$(echo "$cpu_frequencies" | awk 'NR == 1 {print $2}')"
  fast_set="$(echo "$cpu_frequencies" | awk 'NR == 1 {top = $1} $1 * 10 >= top * 9 {print $2}' | sort -n | paste -sd, -)"
  if [ -z "$fast_cpu" ] || ! taskset -c "$fast_cpu" true 2>/dev/null; then fast_cpu=""; fi
  if [ -z "$fast_set" ] || ! taskset -c "$fast_set" true 2>/dev/null; then fast_set=""; fi
fi
# cpu_ranges 0,1,2,3,8 : 0-3,8
cpu_ranges() {
  echo "$1" | tr ',' '\n' | awk '
    NR == 1 {first = $1; last = $1; next}
    $1 == last + 1 {last = $1; next}
    {printf "%s%s", separator, (first == last ? first : first "-" last); separator = ","; first = $1; last = $1}
    END {if (NR) printf "%s%s\n", separator, (first == last ? first : first "-" last)}'
}
# The cores `time_cmd` gives a command under the pair's `bench_pin`
# (empty: not pinned), and the words for it.
pin_cpus() {
  case "${bench_pin:-core}" in
    core) echo "$fast_cpu" ;;
    set) echo "$fast_set" ;;
    none) echo "" ;;
    *) echo "bench_pin must be core, set, or none, not '${bench_pin}'" >&2; return 1 ;;
  esac
}
pin_note() {
  local cpus
  cpus="$(pin_cpus)"
  case "$cpus" in
    "") echo "not pinned" ;;
    *,*) echo "cpus $(cpu_ranges "$cpus")" ;;
    *) echo "cpu $cpus" ;;
  esac
}

# time_cmd <label> <command...> : prints "label median_seconds max_rss_kb"
# over three runs, or nine when the first took under a tenth of a second
# (a process that short is mostly its start, and three medians of it do
# not repeat), or $bench_runs where a pair sets it; wall clock per run,
# peak RSS from GNU time.
# Each run is pinned as the pair's `bench_pin` says (above).
time_cmd() {
  local label="$1"; shift
  local rss=""
  local results=()
  local pin=() cpus
  cpus="$(pin_cpus)"
  if [ -n "$cpus" ]; then pin=(taskset -c "$cpus"); fi
  # An output named out-* is removed before each run, wherever it stands
  # in the command, so every run writes a fresh file: replacing an
  # existing one costs a writeback on btrfs and ext4 for a rename into
  # place (ours, atomic) and not for a truncate (the crates'), which is
  # the file system, not the converter (7 ms of a 15 ms conversion that
  # writes 17 MB).
  local run=0 runs="${bench_runs:-3}" argument
  while [ "$run" -lt "$runs" ]; do
    run=$((run + 1))
    for argument in "$@"; do
      case "$(basename -- "$argument")" in out-*) rm -f -- "$argument" ;; esac
    done
    # A pair that writes gigabytes sets `bench_before_run` (to `sync`):
    # run before each timed run and outside its time, so that no run pays
    # for flushing what the one before it wrote.
    if [ -n "${bench_before_run:-}" ]; then "$bench_before_run"; fi
    local start end
    local status=0
    start="$(date +%s.%N)"
    ${pin[@]+"${pin[@]}"} "$time_bin" -f "%M" -o "$data/rss.txt" "$@" || status=$?
    end="$(date +%s.%N)"
    # 2 is a conversion that reported a loss. Anything else is a command
    # that did not do the work, and its time is not a measurement.
    if [ "$status" != 0 ] && [ "$status" != 2 ]; then
      echo "== WARNING: $label exited with status $status ($*): its row is not a measurement" >&2
    fi
    results+=("$(echo "$end - $start" | bc -l)")
    if [ "$run" = 1 ] && [ -z "${bench_runs:-}" ] && [ "$(echo "$end - $start < 0.1" | bc -l)" = 1 ]; then
      runs=9
    fi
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
# row <target> <cells...> : one table row. A pair's time rows (throughput,
# wall time) end with the cores their commands were given.
row() {
  local out="|" cell target="$1"; shift
  if [ "$pair" != binary ]; then
    case "$target" in *throughput*|*"wall time"*|*"(ms)"*) target="$target [$(pin_note)]" ;; esac
  fi
  out="$out $target |"
  for cell in "$@"; do out="$out $cell |"; done
  echo "$out"
}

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
  # The Linux download, where a static glibc is installed (libc6-dev on
  # Ubuntu, glibc-static on Fedora). The download's own is Ubuntu 24.04's.
  if [ "$(uname -s)" = Linux ] && [ -f "$(cc -print-file-name=libc.a)" ]; then
    scripts/build-linux.sh > /dev/null 2>&1
    static_bytes="$(wc -c < "target/$(uname -m)-unknown-linux-gnu/release/sublime" | tr -d ' ')"
    row "Binary size, static glibc (bytes, as the release asset)" "$static_bytes" "recorded" "n/a"
  fi
  if command -v rustup >/dev/null && rustup target list --installed | grep -q wasm32-unknown-unknown; then
    # As scripts/check-wasm.sh builds it: without this checkout's path in it.
    wasm_flags="--remap-path-prefix=$(pwd)/="
    if [ -n "${RUSTFLAGS:-}" ]; then
      wasm_flags="$(printf '%s' "$RUSTFLAGS" | tr -s ' ' $'\037')"$'\037'"${wasm_flags}"
    fi
    CARGO_ENCODED_RUSTFLAGS="$wasm_flags" \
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
  if [ -n "$fast_cpu" ]; then
    startup_pin=(taskset -c "$fast_cpu"); startup_where="pinned to cpu $fast_cpu"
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
if [ "$pair" != binary ]; then
  echo "pinning: $(pin_note) (bench_pin=${bench_pin:-core}); runs a command: ${bench_runs_note:-${bench_runs:-3, or 9 when it takes under 0.1 s}}"
fi
echo "commit: $(git rev-parse --short HEAD)"
echo "machine: $(uname -srm), ${cpus} cpus${brand:+, ${brand}}"
