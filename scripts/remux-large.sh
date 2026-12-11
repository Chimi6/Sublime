#!/usr/bin/env bash
# `remux` out of Matroska, WebM, Ogg and MPEG-TS on files of a gigabyte
# (manual, never in CI: it writes about 3.5 GB and takes a quarter of an
# hour). Makes the files with ffmpeg in the directory given, copies each in
# the modules under node without holding it (`wasm/remux.mjs` with
# SUBLIME_REMUX_LARGE: memory, bytes read, `writeTo` against the `Blob`),
# and holds what the modules wrote to what the command line's `convert`
# writes for the same file (SHA-256).
#
#   scripts/remux-large.sh <directory> [make|check|all]
#
# Needs ffmpeg with libx264, libvpx and libopus, node, and the modules and
# the binary built (scripts/check-wasm.sh; cargo build --release).
set -euo pipefail
cd "$(dirname "$0")/.."
directory=${1:?a directory for the files}
what=${2:-all}
threads=${SUBLIME_FFMPEG_THREADS:-6}
mkdir -p "$directory"
quiet=(-hide_banner -loglevel error -y -threads "$threads")

make() {
  # 20 minutes of 1080p H.264 at 6.5 Mb/s with AAC: about a gigabyte of
  # frames of 27 KB on average, with B-frames.
  [ -f "$directory/film-1080p.mkv" ] || ffmpeg "${quiet[@]}" \
    -f lavfi -i "testsrc2=size=1920x1080:rate=30,noise=alls=20:allf=t" \
    -f lavfi -i "sine=frequency=440:sample_rate=48000" -t 1200 \
    -c:v libx264 -preset ultrafast -b:v 6500k -maxrate 7000k -bufsize 14000k -g 60 -bf 2 -pix_fmt yuv420p \
    -c:a aac -b:a 128k "$directory/film-1080p.mkv"
  # Two hours of 480p at 1 Mb/s: the same gigabyte in 216,000 pictures
  # and 337,500 packets of sound, most of them small.
  [ -f "$directory/long-480p.mkv" ] || ffmpeg "${quiet[@]}" \
    -f lavfi -i "testsrc2=size=854x480:rate=30,noise=alls=12:allf=t" \
    -f lavfi -i "sine=frequency=330:sample_rate=48000" -t 7200 \
    -c:v libx264 -preset ultrafast -b:v 1000k -maxrate 1200k -bufsize 2400k -g 90 -bf 2 -pix_fmt yuv420p \
    -c:a aac -b:a 128k "$directory/long-480p.mkv"
  # Twelve hours of Opus at 64 kb/s: 300 MB of pages.
  [ -f "$directory/podcast.opus" ] || ffmpeg "${quiet[@]}" \
    -f lavfi -i "anoisesrc=color=pink:sample_rate=48000:amplitude=0.3" -t 43200 \
    -c:a libopus -b:a 64k "$directory/podcast.opus"
  # The first ten minutes of the film as a transport stream: 500 MB.
  [ -f "$directory/broadcast.ts" ] || ffmpeg "${quiet[@]}" \
    -i "$directory/film-1080p.mkv" -t 610 -c copy -f mpegts "$directory/broadcast.ts"
  # 20 minutes of 720p VP8 at 6.5 Mb/s with Opus in Matroska: a gigabyte
  # that WebM holds.
  [ -f "$directory/web-720p.mkv" ] || ffmpeg "${quiet[@]}" \
    -f lavfi -i "testsrc2=size=1280x720:rate=30,noise=alls=20:allf=t" \
    -f lavfi -i "sine=frequency=660:sample_rate=48000" -t 1200 \
    -c:v libvpx -deadline realtime -cpu-used 8 -b:v 6500k -g 120 \
    -c:a libopus -b:a 128k "$directory/web-720p.mkv"
  # A recording as a browser writes one: VP8 and Opus down a pipe, so the
  # Segment and its Clusters state no size and there is no index.
  [ -f "$directory/recording.webm" ] || ffmpeg "${quiet[@]}" \
    -f lavfi -i "testsrc2=size=1280x720:rate=30,noise=alls=20:allf=t" \
    -f lavfi -i "sine=frequency=550:sample_rate=48000" -t 600 \
    -c:v libvpx -deadline realtime -cpu-used 8 -b:v 4M -g 120 \
    -c:a libopus -b:a 96k -f webm pipe:1 > "$directory/recording.webm.part"
  [ -f "$directory/recording.webm" ] || mv "$directory/recording.webm.part" "$directory/recording.webm"
  ls -l "$directory"
}

check() {
  local results="$directory/results.jsonl"
  : > "$results"
  for run in "wasm/target/wasm32-unknown-unknown/fast/sublime_wasm.wasm" \
             "wasm/target/wasm32-unknown-unknown/release/sublime_wasm.wasm" \
             "wasm/target/wasm32-wasip1-threads/fast/sublime_wasm.wasm threads"; do
    # shellcheck disable=SC2086
    SUBLIME_REMUX_LARGE="$directory" node --expose-gc wasm/remux.mjs $run | tee -a "$results"
  done
  # What the modules wrote is what the command line writes.
  local failed=0
  while read -r line; do
    file=$(printf '%s' "$line" | sed -E 's/.*"file":"([^"]+)".*/\1/')
    to=$(printf '%s' "$line" | sed -E 's/.*"to":"([^"]+)".*/\1/')
    hash=$(printf '%s' "$line" | sed -E 's/.*"sha256":"([^"]+)".*/\1/')
    expected="$directory/expected-$file.$to"
    if [ ! -f "$expected.sha256" ]; then
      target/release/sublime convert "$directory/$file" "$expected" > /dev/null 2>&1 || true
      sha256sum "$expected" | cut -d' ' -f1 > "$expected.sha256"
      rm -f "$expected"
    fi
    if [ "$(cat "$expected.sha256")" != "$hash" ]; then
      echo "$file -> $to: the module wrote $hash, the command line $(cat "$expected.sha256")" >&2
      failed=1
    fi
  done < <(grep '^{' "$results")
  if [ "$failed" != 0 ]; then
    exit 1
  fi
  echo "remux of large files: the modules and the command line agree"
}

case "$what" in
  make) make ;;
  check) check ;;
  all) make; check ;;
  *) echo "make, check or all" >&2; exit 2 ;;
esac
