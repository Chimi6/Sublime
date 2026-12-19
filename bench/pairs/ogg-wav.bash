#!/usr/bin/env bash
# Ogg Vorbis and Opus -> WAV: our decoders against libvorbis (oggdec, and
# ffmpeg through it), libopus (opusdec, and ffmpeg through it) and
# ffmpeg's own Vorbis and Opus decoders, on ten minutes of music. Run by
# hand from the repository root:
#
#   bash bench/pairs/ogg-wav.bash <recordings> <sublime> [scratch]
#
# <recordings> holds the corpus's WAVs (bench/pairs/audio-corpus.bash makes
# them); the 16-bit 44.1 kHz ones are joined, over again as often as it
# takes, and cut to ten minutes, then
# encoded by oggenc -q 5, by opusenc at 128 kbit/s (CELT) and by opusenc
# --speech at 24 kbit/s (SILK and hybrid frames). Prints the table of
# DOCS/benchmarks/ogg-wav.md as Markdown.
#
# Three rounds, the decoders in turn within each round, the median of
# each; on one core (taskset). Memory is the peak resident size of the
# last round. Every decoder writes a WAV of 32-bit floats but oggdec,
# which writes 16-bit integers.
set -u
recordings="$1"
sublime="$2"
scratch="${3:-${TMPDIR:-/tmp}/ogg-wav-$$}"
mkdir -p "$scratch"
core="${BENCH_CORE:-2}"

list="$scratch/list.txt"
: > "$list"
# The recordings over and over, as many times as ten minutes takes.
for _ in 1 2 3 4 5 6 7 8 9 10; do
  for wav in "$recordings"/*-1644.wav; do
    echo "file '$wav'" >> "$list"
  done
done
ffmpeg -v error -y -f concat -safe 0 -i "$list" -t 600 -c:a pcm_s16le "$scratch/music.wav"
oggenc --quiet -q 5 -o "$scratch/vorbis-q5.ogg" "$scratch/music.wav"
opusenc --quiet --bitrate 128 --music "$scratch/music.wav" "$scratch/opus-128k.opus"
opusenc --quiet --bitrate 24 --speech "$scratch/music.wav" "$scratch/opus-24k-speech.opus"

# run <label> <command...>: prints "seconds peak-kB" of one run.
run() {
  shift
  rm -f "$scratch"/out-*
  local report="$scratch/time.txt"
  /usr/bin/time -f "%e %M" -o "$report" taskset -c "$core" "$@" > /dev/null 2>&1
  cat "$report"
}

# measure <input> <label> <command...>: the median of three runs.
measure() {
  local input="$1" label="$2"
  shift 2
  local times=() memory=0 result
  for _ in 1 2 3; do
    result="$(run "$label" "$@")"
    times+=("${result% *}")
    memory="${result#* }"
  done
  local median
  median="$(printf '%s\n' "${times[@]}" | sort -n | sed -n 2p)"
  local seconds
  seconds="$(ffprobe -v error -show_entries format=duration -of csv=p=0 "$input")"
  awk -v label="$label" -v median="$median" -v seconds="$seconds" -v memory="$memory" \
    'BEGIN { printf "| %s | %.2f s | %.0fx | %.1f MB |\n", label, median, seconds / median, memory / 1024 }'
}

echo "| Decoder | Wall time | Speed (x real time) | Peak memory |"
echo "|---|---|---|---|"
vorbis="$scratch/vorbis-q5.ogg"
echo "| **Vorbis q5** ($(du -m "$vorbis" | cut -f1) MB) | | | |"
measure "$vorbis" "ours" "$sublime" -q convert "$vorbis" "$scratch/out-ours.wav"
measure "$vorbis" "oggdec (libvorbis, 16-bit)" oggdec --quiet -o "$scratch/out-oggdec.wav" "$vorbis"
measure "$vorbis" "ffmpeg -c:a libvorbis" ffmpeg -v error -y -c:a libvorbis -i "$vorbis" -c:a pcm_f32le "$scratch/out-ffmpeg-lib.wav"
measure "$vorbis" "ffmpeg (own decoder)" ffmpeg -v error -y -i "$vorbis" -c:a pcm_f32le "$scratch/out-ffmpeg.wav"
for opus in "$scratch/opus-128k.opus" "$scratch/opus-24k-speech.opus"; do
  echo "| **$(basename "$opus" .opus)** ($(du -m "$opus" | cut -f1) MB) | | | |"
  measure "$opus" "ours" "$sublime" -q convert "$opus" "$scratch/out-ours.wav"
  measure "$opus" "opusdec (libopus)" opusdec --quiet --float --rate 48000 "$opus" "$scratch/out-opusdec.wav"
  measure "$opus" "ffmpeg -c:a libopus" ffmpeg -v error -y -c:a libopus -i "$opus" -c:a pcm_f32le "$scratch/out-ffmpeg-lib.wav"
  measure "$opus" "ffmpeg (own decoder)" ffmpeg -v error -y -i "$opus" -c:a pcm_f32le "$scratch/out-ffmpeg.wav"
done
