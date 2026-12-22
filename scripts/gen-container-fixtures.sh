#!/usr/bin/env bash
# Generates the container fixtures under tests/fixtures/containers from
# synthetic sources with ffmpeg (and mkvmerge and opusenc where they are
# installed). The outputs are committed; rerun only to add a variant.
# ffmpeg's encoders are not deterministic across versions, so a rerun
# changes the bytes: regenerate tests/fixtures/containers/expected.txt after
# (scripts/gen-container-expected.sh).
#
#   scripts/gen-container-fixtures.sh [out-dir]
set -euo pipefail

out="${1:-tests/fixtures/containers}"
mkdir -p "$out"
work="$(mktemp -d "${TMPDIR:-/tmp}/container-fixtures.XXXXXX")"
trap 'rm -rf "$work"' EXIT

encoders="$(ffmpeg -hide_banner -encoders 2>/dev/null)"
has() { grep -q "$1" <<<"$encoders"; }
ff() { ffmpeg -hide_banner -loglevel error -y -bitexact "$@"; }
video=(-f lavfi -i "testsrc2=size=160x120:rate=25:duration=2")
audio=(-f lavfi -i "sine=frequency=440:sample_rate=48000:duration=2")
tone44=(-f lavfi -i "sine=frequency=330:sample_rate=44100:duration=2")
tags=(-metadata title="A title" -metadata artist="Someone" -metadata date=2026)

# WebM: each codec pair.
ff "${video[@]}" "${audio[@]}" -c:v libvpx -b:v 60k -g 25 -c:a libopus -b:a 24k "${tags[@]}" "$out/vp8-opus.webm"
ff "${video[@]}" "${tone44[@]}" -c:v libvpx-vp9 -b:v 50k -g 25 -c:a libvorbis -q:a 0 "${tags[@]}" "$out/vp9-vorbis.webm"
if has libsvtav1; then
  ff "${video[@]}" "${audio[@]}" -c:v libsvtav1 -preset 12 -crf 55 -g 25 -c:a libopus -b:a 24k "$out/av1-opus.webm"
elif has libaom-av1; then
  ff "${video[@]}" "${audio[@]}" -c:v libaom-av1 -cpu-used 8 -crf 55 -g 25 -c:a libopus -b:a 24k "$out/av1-opus.webm"
fi
ff "${audio[@]}" -c:a libopus -b:a 24k "${tags[@]}" "$out/opus-only.webm"

# Matroska: codecs WebM does not hold, B-frames, subtitles, chapters,
# an attachment, tags.
printf '1\n00:00:00,200 --> 00:00:00,900\nFirst line\n\n2\n00:00:01,000 --> 00:00:01,800\nSecond line\n' > "$work/subs.srt"
printf ';FFMETADATA1\ntitle=A title\nartist=Someone\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1000\ntitle=Opening\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=1000\nEND=2000\ntitle=Second half\n' > "$work/meta.txt"
printf 'not really a font' > "$work/font.ttf"
ff "${video[@]}" "${audio[@]}" -i "$work/subs.srt" -i "$work/meta.txt" -map 0 -map 1 -map 2 -map_metadata 3 -map_chapters 3 \
  -c:v libx264 -preset veryfast -bf 2 -g 25 -b:v 60k -c:a aac -b:a 32k -c:s srt \
  -attach "$work/font.ttf" -metadata:s:t mimetype=font/ttf -metadata:s:a:0 language=fra -metadata:s:a:0 title="Commentary" "$out/h264-aac-srt.mkv"
ff "${video[@]}" "${tone44[@]}" -c:v libx265 -preset ultrafast -x265-params log-level=error -g 25 -b:v 60k -c:a flac "$out/hevc-flac.mkv"
ff "${tone44[@]}" -c:a flac "${tags[@]}" "$out/flac-only.mka"
ff "${audio[@]}" -c:a libmp3lame -b:a 32k "$out/mp3-only.mka"
ff "${audio[@]}" -c:a ac3 -b:a 64k "$out/ac3-only.mka"

# A Matroska file made from an MP4 as `ffmpeg -i clip.mp4 -c copy clip.mkv`
# makes one: ffmpeg writes the MP4's brands and its own name as tags of
# the file and the tracks' handler names as tags of the tracks. Not
# bitexact, which leaves them out.
if [ -f tests/fixtures/mp4/h264-aac.mp4 ]; then
  ffmpeg -hide_banner -loglevel error -y -i tests/fixtures/mp4/h264-aac.mp4 -c copy \
    -metadata title="A title" -metadata comment="Kept" "$out/from-mp4.mkv"
fi

# What a browser's MediaRecorder writes: no sizes, no Cues, no duration.
ff -i "$out/vp8-opus.webm" -c copy -live 1 -f webm - > "$out/live-vp8-opus.webm" </dev/null
ff -i "$out/opus-only.webm" -c copy -live 1 -f webm - > "$out/live-opus.webm" </dev/null

# mkvmerge: its own layout (statistics tags, a second seek index),
# laced audio blocks (its default), zlib-compressed frames.
if command -v mkvmerge >/dev/null; then
  mkvmerge -q --deterministic 1 -o "$out/mkvmerge-vp9-vorbis.mkv" "$out/vp9-vorbis.webm"
  mkvmerge -q --deterministic 1 -o "$out/laced-mp3.mka" "$out/mp3-only.mka"
  mkvmerge -q --deterministic 1 --compression -1:zlib -o "$out/zlib-h264-aac.mkv" "$out/h264-aac-srt.mkv"
fi

# Ogg: Opus, Vorbis, FLAC, Theora with Vorbis, two links chained.
ff "${audio[@]}" -c:a libopus -b:a 24k "${tags[@]}" "$out/tone.opus"
ff "${tone44[@]}" -c:a libvorbis -q:a 0 "${tags[@]}" "$out/tone-vorbis.ogg"
ff "${tone44[@]}" -c:a flac -f ogg "${tags[@]}" "$out/tone-flac.oga"
if has libtheora; then
  ff "${video[@]}" "${tone44[@]}" -c:v libtheora -b:v 60k -c:a libvorbis -q:a 0 "$out/theora-vorbis.ogv"
fi
ff -f lavfi -i "sine=frequency=550:sample_rate=48000:duration=1" -c:a libopus -b:a 24k -metadata title="Second link" "$work/second.opus"
cat "$out/tone.opus" "$work/second.opus" > "$out/chained.opus"
# A stream that ends inside its last packet (2.0105 s at 20 ms packets).
ff -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=2.0105" -c:a libopus -b:a 24k "$out/trimmed-end.opus"
if command -v opusenc >/dev/null; then
  ff "${audio[@]}" -c:a pcm_s16le "$work/tone.wav"
  opusenc --quiet --bitrate 24 --title "A title" --artist "Someone" "$work/tone.wav" "$out/opusenc.opus"
fi
# A cover picture in the comments.
ff -f lavfi -i "testsrc2=size=32x32:duration=1:rate=1" -frames:v 1 "$work/cover.png"
if command -v flac >/dev/null; then
  ff "${tone44[@]}" -c:a pcm_s16le "$work/tone44.wav"
  flac --silent --force --picture="$work/cover.png" --tag=TITLE="A title" --tag=ARTIST="Someone" -o "$out/cover.flac" "$work/tone44.wav"
  flac --silent --force --ogg --serial-number=7 --picture="$work/cover.png" --tag=TITLE="A title" -o "$out/cover-flac.oga" "$work/tone44.wav"
fi

ls -l "$out"
