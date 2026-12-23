#!/usr/bin/env bash
# WMA -> WAV on one core, for DOCS/benchmarks/wma-wav.md: our decoder
# against ffmpeg's, by wall time and by the processor's counters. Run by
# hand from the repository root:
#
#   bash bench/pairs/wma-wav.bash <directory> <sublime> [rounds] [file.wma ...]
#
# Makes, once, in <directory>: ten minutes of stereo (bench/pairs/aac-wav.bash's
# signal: two bending tones a channel, clicks, pink noise) with ffmpeg's
# encoders, which write one long block a packet: version 2 at 128 and 48
# kb/s (the second with noise coding) and version 1 at 128. Files named
# after the rounds (what Microsoft's encoder wrote, say) are measured too.
# Each round runs both decoders in turn on each file, pinned to core
# $BENCH_CORE (2 by default), once timed and once under
# bench/pairs/counters.py; the medians are given, with the load before and
# after.
set -euo pipefail
directory="$1"
ours="$2"
rounds="${3:-5}"
shift 2
[ "$#" -gt 0 ] && shift
core="${BENCH_CORE:-2}"
here="$(dirname "$0")"
mkdir -p "$directory"

make() {
  local name="$1"
  shift
  [ -s "$directory/$name" ] && return
  ffmpeg -v error -y -f lavfi -i "aevalsrc='0.25*sin(2*PI*(440*t+30*sin(0.1*t)))+0.15*sin(2*PI*(3100*t+200*sin(0.07*t)))+0.4*lt(mod(t,0.5),0.0005)|0.25*sin(2*PI*(554*t+30*sin(0.13*t)))+0.15*sin(2*PI*(4300*t+200*sin(0.05*t)))+0.4*lt(mod(t+0.25,0.5),0.0005)':s=44100:d=600" \
    -f lavfi -i "anoisesrc=c=pink:a=0.2:r=44100:d=600:seed=7" \
    -filter_complex "[1:a]pan=stereo|c0=c0|c1=0.7*c0[n];[0:a][n]amix=inputs=2:normalize=0" \
    "$@" "$directory/$name"
}
make v2-128.wma -c:a wmav2 -b:a 128k
make v2-48.wma -c:a wmav2 -b:a 48k
make v1-128.wma -c:a wmav1 -b:a 128k
files=("$directory/v2-128.wma" "$directory/v2-48.wma" "$directory/v1-128.wma" "$@")

scratch="$directory/decoded.wav"
trap 'rm -f "$scratch"' EXIT
run() {
  case "$1" in
    ours) set -- "$ours" -q convert "$2" "$scratch" ;;
    ffmpeg) set -- ffmpeg -v error -threads 1 -y -i "$2" -f wav "$scratch" ;;
  esac
  local start end
  start=$(date +%s%N)
  taskset -c "$core" "$@" > /dev/null 2>&1 || true
  end=$(date +%s%N)
  local peak
  peak=$(/usr/bin/time -f %M "$@" 2>&1 > /dev/null | tail -n 1)
  echo "$(((end - start) / 1000000)) $(python3 "$here/counters.py" "$core" "$@" | awk '{print $2, $5}') $peak"
}
median() { sort -n | awk '{value[NR] = $1} END {print value[int((NR + 1) / 2)]}'; }

echo "load before: $(cut -d' ' -f1-3 /proc/loadavg), core $core, $rounds rounds"
results="$directory/results.txt"
: > "$results"
for _ in $(seq "$rounds"); do
  for index in "${!files[@]}"; do
    for decoder in ours ffmpeg; do
      echo "$index $decoder $(run "$decoder" "${files[$index]}")" >> "$results"
    done
  done
done
echo "| Input | Decoder | Wall (ms) | User instructions (G) | User cycles (G) | Peak memory (MB) |"
echo "|---|---|---|---|---|---|"
for index in "${!files[@]}"; do
  for decoder in ours ffmpeg; do
    rows=$(grep "^$index $decoder " "$results")
    column() { echo "$rows" | awk "{print \$$1}" | median; }
    echo "| $(basename "${files[$index]}") | $decoder | $(column 3) | $(column 4) | $(column 5) | $(column 6 | awk '{printf "%.1f", $1 / 1024}') |"
  done
done
echo "load after: $(cut -d' ' -f1-3 /proc/loadavg)"
