#!/usr/bin/env bash
# AAC -> WAV on one core, for DOCS/benchmarks/aac-wav.md: our decoder and
# another build of it against ffmpeg's, by wall time and by the
# processor's counters. Run by hand from the repository root:
#
#   bash bench/pairs/aac-wav.bash <directory> <sublime> <other-sublime> [rounds]
#
# Makes, once, in <directory>: ten minutes of stereo (two bending tones a
# channel, clicks, pink noise) as HE-AAC v1 at 64 kb/s, HE-AAC v2 at 32
# and AAC-LC at 128 (needs an ffmpeg with libfdk_aac). Each round runs the
# three decoders in turn on each file, pinned to core $BENCH_CORE (2 by
# default), once timed and once under bench/pairs/counters.py; the
# medians are given, with the load before and after.
set -euo pipefail
directory="$1"
ours="$2"
other="$3"
rounds="${4:-7}"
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
    -c:a libfdk_aac "$@" "$directory/$name"
}
make he1.m4a -profile:a aac_he -b:a 64k
make he2.m4a -profile:a aac_he_v2 -b:a 32k
make lc.m4a -b:a 128k

scratch="$directory/decoded.wav"
trap 'rm -f "$scratch"' EXIT
run() {
  case "$1" in
    ours) set -- "$ours" -q convert "$2" "$scratch" ;;
    other) set -- "$other" -q convert "$2" "$scratch" ;;
    ffmpeg) set -- ffmpeg -v error -threads 1 -y -i "$2" -f wav "$scratch" ;;
  esac
  local start end
  start=$(date +%s%N)
  taskset -c "$core" "$@" > /dev/null 2>&1
  end=$(date +%s%N)
  echo "$(((end - start) / 1000000)) $(python3 "$here/counters.py" "$core" "$@" | awk '{print $2, $5}')"
}
median() { sort -n | awk '{value[NR] = $1} END {print value[int((NR + 1) / 2)]}'; }

echo "load before: $(cut -d' ' -f1-3 /proc/loadavg), core $core, $rounds rounds"
results="$directory/results.txt"
: > "$results"
for _ in $(seq "$rounds"); do
  for file in he1 he2 lc; do
    for decoder in other ours ffmpeg; do
      echo "$file $decoder $(run "$decoder" "$directory/$file.m4a")" >> "$results"
    done
  done
done
echo "| Input | Decoder | Wall (ms) | User instructions (G) | User cycles (G) |"
echo "|---|---|---|---|---|"
for file in he1 he2 lc; do
  for decoder in other ours ffmpeg; do
    rows=$(grep "^$file $decoder " "$results")
    echo "| $file | $decoder | $(echo "$rows" | awk '{print $3}' | median) | $(echo "$rows" | awk '{print $4}' | median) | $(echo "$rows" | awk '{print $5}' | median) |"
  done
done
echo "load after: $(cut -d' ' -f1-3 /proc/loadavg)"
