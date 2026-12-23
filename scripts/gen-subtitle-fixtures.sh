#!/usr/bin/env bash
# Makes the fixtures of tests/subtitle_suite.rs: the same few cues, beside a
# short sound track, as other programs write them into each container. Needs
# ffmpeg, mkvmerge (MKVToolNix) and MP4Box (GPAC).
set -euo pipefail
cd "$(dirname "$0")/../tests/fixtures/subtitle"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
quiet=(-v error -y -fflags +bitexact)
sound=(-f lavfi -i "sine=frequency=440:sample_rate=48000:duration=4")

ffmpeg "${quiet[@]}" "${sound[@]}" -ac 1 -c:a libopus -b:a 12k "$work/sound.webm"
ffmpeg "${quiet[@]}" "${sound[@]}" -ac 1 -c:a aac -b:a 24k "$work/sound.m4a"

# WebVTT in Matroska's own form (settings and identifiers beside the block)
# and in WebM's (in it).
mkvmerge -q -o mkvmerge-webvtt.mkv --deterministic 1 "$work/sound.webm" \
  --language 0:fr --track-name 0:Paroles --forced-display-flag 0:1 cues.vtt
ffmpeg "${quiet[@]}" -i "$work/sound.webm" -i cues.vtt -c:a copy -c:s webvtt ffmpeg-webvtt.webm
# SubStation Alpha, and SubRip.
ffmpeg "${quiet[@]}" -i "$work/sound.webm" -i cues.ass -c:a copy -c:s copy ffmpeg-ass.mkv
mkvmerge -q -o mkvmerge-srt.mkv --deterministic 1 "$work/sound.webm" --language 0:en cues.srt
# Timed text and WebVTT in MP4, and QuickTime's own text.
MP4Box -quiet -add "$work/sound.m4a" -add cues.srt:lang=en:hdlr=sbtl -new mp4box-tx3g.mp4
MP4Box -quiet -add "$work/sound.m4a" -add cues.vtt:lang=en -new mp4box-wvtt.mp4
ffmpeg "${quiet[@]}" -i "$work/sound.m4a" -i cues.srt -c:a copy -c:s mov_text -tag:s text ffmpeg-text.mov
