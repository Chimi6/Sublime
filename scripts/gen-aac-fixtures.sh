#!/usr/bin/env bash
# Makes the AAC and ALAC fixtures in tests/fixtures/aac and
# tests/fixtures/alac, which tests/aac_suite.rs reads: short files ffmpeg
# wrote (its own AAC encoder and libfdk_aac), each beside what ffmpeg's
# decoder makes of it (<name>.pcm: 16-bit little-endian samples for AAC,
# 32-bit for ALAC of more than 16 bits). Needs ffmpeg built with
# libfdk_aac. The fixtures are committed; run this only to add a case,
# and review the diff.
#
# The source is a tone sweeping up, pink noise and clicks every quarter
# second, different in each channel: the clicks make the encoders switch
# to short windows and shape noise in time (TNS), the noise at low
# bitrates is coded as noise (PNS), and the channels' likeness makes
# them code bands as mid and side or by intensity.
#
# `scripts/gen-aac-fixtures.sh he` makes the HE-AAC fixtures alone: those
# not there yet, and every one's reference again; the rest is untouched.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
aac=tests/fixtures/aac
alac=tests/fixtures/alac
mode="${1:-all}"
mkdir -p "$aac" "$alac"
if [ "$mode" != he ]; then
  rm -f "$aac"/* "$alac"/*
fi

# synth <file> <rate> <channels> <seconds>
synth() {
  local rate="$2" channels="$3" seconds="$4"
  local tone="0.3*sin(2*PI*(220+1500*t)*t)+if(lt(mod(t\,0.25)\,0.003)\,0.6\,0)"
  local expressions="$tone"
  for ((channel = 1; channel < channels; channel++)); do
    expressions+="|0.$((9 - channel))*(0.3*sin(2*PI*(220+1500*t)*t+$channel))+if(lt(mod(t+0.0$channel\,0.25)\,0.003)\,0.5\,0)"
  done
  ffmpeg -v error -y \
    -f lavfi -i "aevalsrc=exprs=$expressions:s=$rate:d=$seconds" \
    -f lavfi -i "anoisesrc=c=pink:r=$rate:a=0.15:d=$seconds" \
    -filter_complex "[1]aformat=channel_layouts=mono,asplit=$channels$(for ((c = 0; c < channels; c++)); do printf '[n%d]' "$c"; done);[0]channelsplit=channel_layout=$(layout "$channels")$(for ((c = 0; c < channels; c++)); do printf '[s%d]' "$c"; done);$(for ((c = 0; c < channels; c++)); do printf '[s%d][n%d]amix=inputs=2:normalize=0[m%d];' "$c" "$c" "$c"; done)$(for ((c = 0; c < channels; c++)); do printf '[m%d]' "$c"; done)join=inputs=$channels:channel_layout=$(layout "$channels")" \
    -c:a pcm_s24le "$1"
}

layout() {
  case "$1" in
    1) echo mono ;;
    2) echo stereo ;;
    6) echo 5.1 ;;
    8) echo "7.1(wide)" ;;
    *) echo "$1c" ;;
  esac
}

# make_aac <name> <rate> <channels> <encoder options...>: an ADTS file.
make_aac() {
  local name="$1" rate="$2" channels="$3"
  shift 3
  synth "$work/$name.wav" "$rate" "$channels" 0.6
  ffmpeg -v error -y -i "$work/$name.wav" "$@" -f adts "$aac/$name.aac"
  ffmpeg -v error -y -i "$aac/$name.aac" -f s16le "$aac/$name.pcm"
}


# make_he <name> <seconds> <rate> <channels> <profile> <bitrate> <ext>:
# HE-AAC from libfdk_aac, in ADTS (whose header cannot say the stream has
# band replication, so the decoder finds it in the first frame) or M4A
# (whose setup says so), beside ffmpeg's own decoder's output (-c:a aac:
# not libfdk_aac's). ffmpeg gives a single channel's HE-AAC as two equal
# channels; the reference keeps the first. In `he` mode a stream already
# there is kept and only its reference made again.
make_he() {
  local name="$1" seconds="$2" rate="$3" channels="$4" profile="$5" bitrate="$6" ext="$7"
  local file="$aac/$name.$ext"
  if [ ! -f "$file" ]; then
    synth "$work/$name.wav" "$rate" "$channels" "$seconds"
    local format=()
    if [ "$ext" = aac ]; then format=(-f adts); fi
    ffmpeg -v error -y -i "$work/$name.wav" -c:a libfdk_aac -profile:a "$profile" -b:a "$bitrate" "${format[@]}" "$file"
  fi
  local reference="$aac/$name.pcm"
  if [ "$ext" = m4a ]; then reference="$aac/$name.m4a.pcm"; fi
  local mix=()
  if [ "$channels" = 1 ] && [ "$profile" = aac_he ]; then mix=(-af "pan=mono|c0=c0"); fi
  ffmpeg -v error -y -c:a aac -i "$file" "${mix[@]}" -f s16le "$reference"
}

if [ "$mode" != he ]; then
  make_aac lc-128-44-stereo 44100 2 -c:a aac -b:a 128k
  make_aac lc-64-48-mono 48000 1 -c:a aac -b:a 64k
  make_aac lc-40-44-stereo-low 44100 2 -c:a aac -b:a 40k
  make_aac lc-96-32-stereo 32000 2 -c:a aac -b:a 96k
  make_aac lc-48-22-mono 22050 1 -c:a aac -b:a 48k
  make_aac lc-320-48-surround 48000 6 -c:a aac -b:a 320k
  make_aac fdk-96-44-stereo 44100 2 -c:a libfdk_aac -b:a 96k
  make_aac fdk-24-16-mono 16000 1 -c:a libfdk_aac -b:a 24k
fi

# HE-AAC: v1 (band replication) mono and stereo, v2 (parametric stereo),
# at 32 to 48 kHz and 24 to 64 kb/s.
make_he he-48-44-stereo 0.6 44100 2 aac_he 48k aac
make_he he2-32-44 0.6 44100 2 aac_he_v2 32k m4a
make_he he-24-32-mono 0.6 32000 1 aac_he 24k aac
make_he he2-24-48 0.6 48000 2 aac_he_v2 24k aac
make_he he-64-48-stereo 0.5 48000 2 aac_he 64k m4a
# The v2 ADTS stream copied into MPEG-TS, whose setup says AAC-LC too.
if [ ! -f "$aac/he2-24-48.ts" ]; then
  ffmpeg -v error -y -i "$aac/he2-24-48.aac" -c copy -f mpegts "$aac/he2-24-48.ts"
fi

if [ "$mode" = he ]; then
  ls -la "$aac"/he*
  exit 0
fi

# AAC in M4A: the edit list cuts the encoder's priming.
synth "$work/m4a.wav" 44100 2 0.5
ffmpeg -v error -y -i "$work/m4a.wav" -c:a aac -b:a 96k -metadata title="A Title" "$aac/lc-96-44.m4a"
ffmpeg -v error -y -i "$aac/lc-96-44.m4a" -f s16le "$aac/lc-96-44.m4a.pcm"

# AAC in Matroska as ffmpeg writes it: a Duration in milliseconds that
# counts the last block whole, so its frames are not the packets'.
ffmpeg -v error -y -bitexact -f lavfi -i "sine=frequency=440:sample_rate=44100:duration=3.3" \
  -c:a aac -b:a 32k "$aac/ffmpeg-32-44-mono.mka"

# make_alac <name> <rate> <channels> <sample format>: ALAC in M4A.
make_alac() {
  local name="$1" rate="$2" channels="$3" format="$4"
  synth "$work/$name.wav" "$rate" "$channels" 0.3
  ffmpeg -v error -y -i "$work/$name.wav" -c:a alac -sample_fmt "$format" "$alac/$name.m4a"
  local raw=s16le
  if [ "$format" = s32p ]; then raw=s32le; fi
  ffmpeg -v error -y -i "$alac/$name.m4a" -f "$raw" "$alac/$name.pcm"
}

make_alac 16-44-mono 44100 1 s16p
make_alac 16-44-stereo 44100 2 s16p
make_alac 24-48-stereo 48000 2 s32p
make_alac 24-48-surround 48000 6 s32p
make_alac 16-96-8ch 96000 8 s16p
ls -la "$aac" "$alac"
