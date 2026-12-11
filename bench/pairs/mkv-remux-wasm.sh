#!/usr/bin/env bash
# The module's stream copies out of Matroska, Ogg and MPEG-TS on files of
# a gigabyte, by hand under node, for DOCS/benchmarks/mkv-remux-wasm.md:
#
#   bench/pairs/mkv-remux-wasm.sh <directory of scripts/remux-large.sh> [rounds]
#
# For each copy, in a process of its own and with the output written to a
# file in the directory: `remux` (the file behind `read`: a pass that
# measures, then `writeTo`), `remux` of a `Blob`, `convert` (the file whole
# in the module's memory, where it fits), the command line's `convert`, and
# `ffmpeg -c copy`. Each line is the tool's own report (JSON for the
# module) followed by the process's wall time and largest resident size.
# The fast module is the one timed; the outputs are removed as they are
# compared (the three of ours must be one file).
set -euo pipefail
cd "$(dirname "$0")/../.."
directory=${1:?the directory scripts/remux-large.sh filled}
rounds=${2:-3}
module=wasm/target/wasm32-unknown-unknown/fast/sublime_wasm.wasm
timed() { /usr/bin/time -f "    wall %e s, resident %M KB" "$@"; }

copy() {
  local file=$1 from=$2 to=$3 container=$4
  local source="$directory/$file" out="$directory/bench-out"
  echo "== $file -> $to ($(stat -c %s "$source") bytes)"
  for round in $(seq "$rounds"); do
    cat "$source" > /dev/null
    for how in remux blob convert; do
      rm -f "$out.$how.$to"
      sync
      timed node bench/pairs/mkv-remux-wasm.mjs "$module" "$how" "$source" "$from" "$to" "$out.$how.$to" || true
    done
    rm -f "$out.cli.$to" "$out.ffmpeg.$to"
    sync
    echo "command line:"
    timed target/release/sublime convert "$source" "$out.cli.$to" 2>&1 | tail -1 || true
    sync
    echo "ffmpeg -c copy:"
    timed ffmpeg -hide_banner -loglevel error -y -i "$source" -map 0:v? -map 0:a? -c copy -f "$container" "$out.ffmpeg.$to" || true
    if [ "$round" = 1 ]; then
      sha256sum "$out".*."$to" | sed "s|$directory/||"
    fi
    rm -f "$out".*."$to"
  done
}

copy film-1080p.mkv mkv mp4 mp4
copy long-480p.mkv mkv mp4 mp4
copy web-720p.mkv mkv webm webm
copy podcast.opus opus m4a ipod
copy broadcast.ts ts mkv matroska
echo "machine: $(uname -srm), $(nproc) cpus, $(sed -n 's/^model name[^:]*: //p' /proc/cpuinfo | head -1)"
echo "load average at the end: $(cut -d' ' -f1-3 /proc/loadavg)"
echo "commit: $(git rev-parse --short HEAD)"
