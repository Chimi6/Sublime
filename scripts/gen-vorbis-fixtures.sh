#!/usr/bin/env bash
# Makes the Vorbis fixtures in tests/fixtures/vorbis, which
# tests/vorbis_decode.rs reads: Ogg Vorbis files oggenc (libvorbis) and
# ffmpeg's own Vorbis encoder wrote, each beside what libvorbis decodes it
# to (<name>.ref: every 13th frame of the decoded stream, all its channels,
# as 32-bit little-endian floats; whole files would be megabytes). Needs
# ffmpeg (built with libvorbis), oggenc and oggdec. The fixtures are committed; run
# this only to add a case, and review the diff.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
out=tests/fixtures/vorbis
mkdir -p "$out"
rm -f "$out"/*

# One channel's sound: a sweep, bursts of noise, and clicks, so that long
# and short blocks, loud and quiet floors and every residue pass occur.
# voice <channel>
voice() {
  local up=$((300 + 170 * $1)) burst="0.$((13 + 2 * $1))"
  echo "0.3*sin(2*PI*($up+(5000-600*$1)*t)*t)+0.25*(random($1)-0.5)*lt(mod(t+0.03*$1\,$burst)\,0.04)+0.6*lt(mod(t+0.05*$1\,0.21)\,0.0004)+0.02*(random($1+8)-0.5)"
}

# synth <file> <rate> <channels> <seconds>
synth() {
  local expression=""
  for ((channel = 0; channel < $3; channel++)); do
    expression+="${expression:+|}$(voice "$channel")"
  done
  ffmpeg -v error -y -f lavfi -i "aevalsrc=$expression:s=$2:d=$4" -c:a pcm_s16le -bitexact "$1"
}

# reference <name>: what libvorbis makes of the file, thinned. ffmpeg
# gives floats but does not always cut the end the last granule position
# asks for (it keeps all 8192 frames of the 8 kHz file); oggdec cuts it
# and gives 16-bit samples, so its length is the one kept.
reference() {
  ffmpeg -v error -y -c:a libvorbis -i "$out/$1.ogg" -f f32le -c:a pcm_f32le "$work/$1.all"
  local channels frames
  channels="$(ffprobe -v error -show_entries stream=channels -of csv=p=0 "$out/$1.ogg")"
  frames=$(($(oggdec --quiet --raw -o - "$out/$1.ogg" | wc -c) / 2 / channels))
  python3 -I - "$work/$1.all" "$out/$1.ref" "$channels" "$frames" <<'PY'
import sys
source, target, channels, frames = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
frame = 4 * channels
data = open(source, "rb").read()[:frames * frame]
kept = b"".join(data[at:at + frame] for at in range(0, len(data) - frame + 1, 13 * frame))
open(target, "wb").write(kept)
PY
}

# oggenc_case <name> <rate> <channels> <seconds> <oggenc options...>
oggenc_case() {
  local name="$1" rate="$2" channels="$3" seconds="$4"
  shift 4
  synth "$work/$name.wav" "$rate" "$channels" "$seconds"
  oggenc --quiet --serial 1 "$@" -o "$out/$name.ogg" "$work/$name.wav"
  reference "$name"
}

oggenc_case mono-44k-q0 44100 1 0.7 -q 0
oggenc_case stereo-44k-q-1 44100 2 0.7 -q -1
oggenc_case stereo-48k-q9 48000 2 0.5 -q 9
oggenc_case stereo-44k-q5 44100 2 0.6 -q 5
oggenc_case surround-48k-q3 48000 6 0.5 -q 3
oggenc_case mono-8k-q1 8000 1 1.0 -q 1
oggenc_case stereo-96k-q6 96000 2 0.25 -q 6

# ffmpeg's own encoder: other codebooks, one block size per mode pair.
synth "$work/ffmpeg-stereo-44k.wav" 44100 2 0.6
ffmpeg -v error -y -i "$work/ffmpeg-stereo-44k.wav" -c:a vorbis -strict experimental \
  -b:a 96k -bitexact -f ogg "$out/ffmpeg-stereo-44k.ogg"
reference ffmpeg-stereo-44k
