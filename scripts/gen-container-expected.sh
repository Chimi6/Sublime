#!/usr/bin/env bash
# Writes tests/fixtures/containers/expected.txt: what ffmpeg reads from each
# container fixture, for tests/container_suite.rs to hold our demuxers to.
# One line a stream:
#
#   file|stream|codec|packets|md5 of the packets' bytes|key frames|times
#
# with the times in microseconds between commas. Streams that are a
# cover picture or an attachment are left out. Run after
# scripts/gen-container-fixtures.sh.
set -euo pipefail

dir="${1:-tests/fixtures/containers}"
out="$dir/expected.txt"
: > "$out"
for file in "$dir"/*; do
  name="$(basename "$file")"
  case "$name" in expected.txt) continue ;; esac
  streams="$(ffprobe -v error -show_entries stream=index,codec_type,codec_name:stream_disposition=attached_pic -of csv=p=0 "$file")"
  while IFS=, read -r index codec kind attached; do
    case "$kind" in video | audio | subtitle) ;; *) continue ;; esac
    [ "$attached" = 1 ] && continue
    md5="$(ffmpeg -v error -i "$file" -map "0:$index" -c copy -f md5 - | cut -d= -f2)"
    packets="$(ffprobe -v error -select_streams "$index" -show_entries packet=pts_time,flags -of csv=p=0 "$file")"
    count="$(wc -l <<<"$packets")"
    keys="$(grep -c ',K' <<<"$packets" || true)"
    times="$(cut -d, -f1 <<<"$packets" | awk '{ printf "%s%.0f", (NR > 1 ? "," : ""), $1 * 1000000 }')"
    echo "$name|$index|$codec|$count|$md5|$keys|$times" >> "$out"
  done <<<"$streams"
done
wc -l "$out"
