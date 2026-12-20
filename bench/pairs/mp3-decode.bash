#!/usr/bin/env bash
# MP3 -> WAV on one core, for DOCS/benchmarks/mp3-wav.md and
# mp3-decode-limits.md: our decoder (and another build of it, to
# compare) against mpg123, the minimp3 crate, ffmpeg and lame --decode,
# by wall time and by the processor's counters. Run by hand from the
# repository root:
#
#   bash bench/pairs/mp3-decode.bash <file.mp3> <sublime> <sublime-bench> [other-sublime] [rounds]
#
# Each round runs every decoder in turn, pinned to core $BENCH_CORE (2 by
# default); the median wall time of the rounds is given as megabytes of
# WAV a second. Then each decoder three times under
# bench/pairs/counters.py: the median user-space instructions and cycles,
# which a loaded machine moves little. Last, our decoder on every core,
# its WAV to /dev/null (the time to decode and write it, not to store it).
set -u
mp3="$1"
sublime="$2"
bench="$3"
other="${4:-}"
rounds="${5:-7}"
core="${BENCH_CORE:-2}"
scratch="${TMPDIR:-/tmp}/mp3-decode-$$"
mkdir -p "$scratch"
here="$(dirname "$0")"

declare -A commands
commands[ours]="$sublime -q convert $mp3 $scratch/ours.wav"
[ -n "$other" ] && commands[other]="$other -q convert $mp3 $scratch/other.wav"
commands[mpg123]="mpg123 -q -w $scratch/mpg123.wav $mp3"
commands[minimp3]="$bench wav-mp3 minimp3 $mp3 $scratch/minimp3.wav"
commands[ffmpeg]="ffmpeg -v error -y -i $mp3 $scratch/ffmpeg.wav"
commands[lame]="lame --quiet --decode $mp3 $scratch/lame.wav"
names="ours ${other:+other} mpg123 minimp3 ffmpeg lame"

echo "load: $(uptime)"
declare -A times
for _ in $(seq "$rounds"); do
  for name in $names; do
    start=$(date +%s.%N)
    taskset -c "$core" ${commands[$name]} > /dev/null 2>&1
    end=$(date +%s.%N)
    times[$name]+="$(echo "$end - $start" | bc) "
  done
done
bytes=$(wc -c < "$scratch/ours.wav")
echo "| Decoder | MB/s of WAV (median of $rounds) | User instructions | User cycles |"
echo "|---|---|---|---|"
for name in $names; do
  median=$(printf '%s\n' ${times[$name]} | sort -n | awk '{a[NR] = $1} END {print a[int((NR + 1) / 2)]}')
  counts=$(for _ in 1 2 3; do python3 "$here/counters.py" "$core" ${commands[$name]}; done)
  instructions=$(echo "$counts" | awk '{print $2}' | sort -n | sed -n 2p)
  cycles=$(echo "$counts" | awk '{print $5}' | sort -n | sed -n 2p)
  echo "| $name | $(echo "scale=1; $bytes / 1000000 / $median" | bc) | $instructions G | $cycles G |"
done
echo
echo "Every core (ours, the WAV to /dev/null):"
for _ in 1 2 3; do
  /usr/bin/time -f "  %e s wall, %U s user, %P" "$sublime" -q convert "$mp3" - --to wav > /dev/null
done
echo "load: $(uptime)"
rm -rf "$scratch"
