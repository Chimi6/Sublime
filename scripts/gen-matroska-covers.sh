#!/usr/bin/env bash
# Matroska files with a cover, another picture and a font attached, tags
# of the file and of the track (tests/matroska_covers.rs), as ffmpeg
# writes them. Needs ffmpeg with libmp3lame and libopus.
set -euo pipefail
cd "$(dirname "$0")/.."
out="tests/fixtures/matroska"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
ff() { ffmpeg -hide_banner -loglevel error -y -bitexact "$@"; }
ff -f lavfi -i color=c=red:s=16x16 -frames:v 1 "$work/cover.png"
ff -f lavfi -i color=c=blue:s=24x16 -frames:v 1 "$work/back.jpg"
printf 'not really a font' > "$work/font.ttf"
for kind in flac:flac:48000 aac:aac:44100 mp3:libmp3lame:44100 opus:libopus:48000; do
  IFS=: read -r name codec rate <<< "$kind"
  ff -f lavfi -i "sine=frequency=440:duration=0.25:sample_rate=$rate" -c:a "$codec" \
    -attach "$work/back.jpg" -metadata:s:t:0 mimetype=image/jpeg \
    -attach "$work/cover.png" -metadata:s:t:1 mimetype=image/png \
    -attach "$work/font.ttf" -metadata:s:t:2 mimetype=font/ttf \
    -metadata title="A title" -metadata:s:a:0 artist="Someone" "$out/covers-$name.mka"
done
