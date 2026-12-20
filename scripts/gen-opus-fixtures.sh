#!/usr/bin/env bash
# Makes the Opus fixtures in tests/fixtures/opus, which
# tests/opus_decode.rs reads: Ogg Opus files opusenc (libopus) wrote in
# every mode, and a WebM file of ffmpeg's libopus, each beside what
# opusdec (libopus) decodes it to (<name>.ref: every 13th frame of the
# decoded stream, all its channels, as 32-bit little-endian floats,
# pre-skip, output gain and the end's trim applied; whole files would be
# megabytes). Needs ffmpeg (with libopus), opusenc and opusdec. The fixtures are
# committed; run this only to add a case, and review the diff.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
out=tests/fixtures/opus
mkdir -p "$out"
rm -f "$out"/*

# One channel's sound: a voice-like buzz whose pitch glides, under a
# sweep, with bursts of noise and clicks, so that every mode finds
# something to code. voice <channel>
voice() {
  local pitch=$((110 + 40 * $1)) burst="0.$((17 + 2 * $1))"
  echo "0.25*sin(2*PI*$pitch*(1+0.3*sin(2*PI*1.5*t))*t)*(0.6+0.4*sin(2*PI*$pitch*2*t))+0.15*sin(2*PI*(400+(6000-500*$1)*t)*t)+0.2*(random($1)-0.5)*lt(mod(t+0.03*$1\,$burst)\,0.05)+0.5*lt(mod(t+0.05*$1\,0.23)\,0.0004)"
}

# synth <file> <rate> <channels> <seconds>
synth() {
  local expression=""
  for ((channel = 0; channel < $3; channel++)); do
    expression+="${expression:+|}$(voice "$channel")"
  done
  ffmpeg -v error -y -f lavfi -i "aevalsrc=$expression:s=$2:d=$4" -c:a pcm_s16le -bitexact "$1"
}

# reference <name>: what libopus makes of the file, thinned. opusdec
# reads Ogg only, so a WebM file's packets are copied into Ogg for it;
# ffmpeg's own decoding through libopus says how many frames Matroska's
# trim of the end leaves (its samples are rounded to 16 bits).
reference() {
  local channels frames
  channels="$(ffprobe -v error -show_entries stream=channels -of csv=p=0 "$out/$1")"
  frames=$(($(ffmpeg -v error -c:a libopus -i "$out/$1" -f f32le - | wc -c) / 4 / channels))
  case "$1" in
    *.webm)
      ffmpeg -v error -y -i "$out/$1" -c:a copy "$work/$1.opus"
      opusdec --quiet --float --rate 48000 "$work/$1.opus" "$work/$1.raw"
      ;;
    *) opusdec --quiet --float --rate 48000 "$out/$1" "$work/$1.raw" ;;
  esac
  python3 -I - "$work/$1.raw" "$out/${1%.*}.ref" "$channels" "$frames" <<'PY'
import sys
source, target, channels, frames = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
frame = 4 * channels
data = open(source, "rb").read()[:frames * frame]
kept = b"".join(data[at:at + frame] for at in range(0, len(data) - frame + 1, 13 * frame))
open(target, "wb").write(kept)
PY
}

# opusenc_case <name> <rate> <channels> <seconds> <opusenc options...>
opusenc_case() {
  local name="$1" rate="$2" channels="$3" seconds="$4"
  shift 4
  synth "$work/$name.wav" "$rate" "$channels" "$seconds"
  opusenc --quiet --serial 1 "$@" "$work/$name.wav" "$out/$name.opus"
  reference "$name.opus"
}

opusenc_case silk-nb-mono 8000 1 1.0 --bitrate 6 --speech
opusenc_case silk-wb-60ms 16000 1 1.2 --bitrate 12 --speech --framesize 60
opusenc_case silk-stereo 16000 2 1.0 --bitrate 20 --speech --framesize 40
opusenc_case hybrid-stereo 48000 2 1.0 --bitrate 28 --speech
opusenc_case hybrid-10ms 48000 1 0.6 --bitrate 20 --speech --framesize 10
opusenc_case celt-stereo 48000 2 0.6 --bitrate 128 --music
opusenc_case celt-2.5ms 48000 2 0.4 --bitrate 96 --music --framesize 2.5
opusenc_case celt-5ms-mono 44100 1 0.5 --bitrate 48 --music --framesize 5
opusenc_case surround-5.1 48000 6 0.5 --bitrate 192
# An output gain of -6 dB set in the header (and the page's CRC
# mended). Switches between modes are not among these files: opusenc
# makes them only for some signals at some rates. RFC 8251's conformance
# vectors have hundreds (tests/opus_vectors.rs).
synth "$work/gain.wav" 48000 2 0.8
opusenc --quiet --serial 1 --bitrate 24 "$work/gain.wav" "$out/celt-gain.opus"
python3 -I - "$out/celt-gain.opus" <<'PY'
import struct, sys
path = sys.argv[1]
data = bytearray(open(path, "rb").read())
head = data.index(b"OpusHead")
struct.pack_into("<h", data, head + 16, -6 * 256)
def crc(page):
    value = 0
    for byte in page:
        value ^= byte << 24
        for _ in range(8):
            value = ((value << 1) ^ 0x04C11DB7) if value & 0x80000000 else value << 1
            value &= 0xFFFFFFFF
    return value
segments = data[26]
length = 27 + segments + sum(data[27:27 + segments])
page = bytearray(data[:length])
page[22:26] = b"\0\0\0\0"
struct.pack_into("<I", data, 22, crc(page))
open(path, "wb").write(data)
PY
reference celt-gain.opus
# Matroska's CodecPrivate is the OpusHead itself.
synth "$work/webm.wav" 48000 2 0.6
ffmpeg -v error -y -i "$work/webm.wav" -c:a libopus -b:a 64k -bitexact "$out/ffmpeg-stereo.webm"
reference ffmpeg-stereo.webm
