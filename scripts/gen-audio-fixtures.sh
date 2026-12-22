#!/usr/bin/env bash
# Makes the audio fixtures in tests/fixtures/{wav,aiff,flac} and the
# expected.txt beside each set, which tests/audio_suite.rs reads. Needs sox,
# flac and metaflac (1.4 or later, for 32-bit samples), ffmpeg and python3.
# The fixtures are committed; run this only to add a case, and review the diff.
#
# Every file is a fraction of a second of sox's synthesiser (plucked strings
# over brown noise: tonal, noisy and transient at once), written by a tool
# that is not ours. expected.txt records, for each file, what that tool or a
# second one says it holds: channels, bits (f32 and f64 for floats), sample
# rate, frames, and the MD5 of the samples as signed little-endian integers
# (floats as IEEE little-endian), in whole bytes a sample.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
wav=tests/fixtures/wav
aiff=tests/fixtures/aiff
flac_dir=tests/fixtures/flac
mkdir -p "$wav" "$aiff" "$flac_dir"
rm -f "$wav"/* "$aiff"/* "$flac_dir"/*

# synth <file> <rate> <channels> <bits> <seconds>: the source material.
synth() {
  local voices=()
  local notes=(C3 E4 G4 B2 D5 F3 A4 C5)
  for ((channel = 0; channel < $3; channel++)); do
    voices+=(pluck "${notes[channel % 8]}")
  done
  sox -R -n -r "$2" -c "$3" -b "$4" "$1" synth "$5" "${voices[@]}" synth "$5" brownnoise mix vol 0.7
}

# The MD5 of a file's samples as ffmpeg decodes them to <codec> (pcm_s16le...).
samples_md5() {
  ffmpeg -v error -i "$1" -f "$2" -c:a "$3" - | md5sum | cut -d' ' -f1
}

frames_of() {
  ffprobe -v error -select_streams a:0 -show_entries stream=duration_ts -of csv=p=0 "$1"
}

# expect <set dir> <file> <channels> <bits> <rate> <raw format> <codec>
expect() {
  local frames md5
  frames="$(frames_of "$1/$2")"
  md5="$(samples_md5 "$1/$2" "$6" "$7")"
  echo "$2 $3 $4 $5 $frames $md5" >> "$1/expected.txt"
}

for set in "$wav" "$aiff" "$flac_dir"; do
  {
    echo "# Made by scripts/gen-audio-fixtures.sh: file, channels, bits (f32, f64"
    echo "# for floats), sample rate, frames, MD5 of the samples (signed"
    echo "# little-endian, whole bytes a sample; floats as IEEE little-endian)."
  } > "$set/expected.txt"
done

# --- WAV -------------------------------------------------------------------
synth "$work/s16.wav" 44100 2 16 0.12
synth "$work/m16.wav" 22050 1 16 0.12
synth "$work/s24.wav" 48000 2 24 0.1
synth "$work/six.wav" 48000 6 16 0.05
synth "$work/s24-96.wav" 96000 2 24 0.06

cp "$work/s16.wav" "$wav/pcm16-stereo.wav"
cp "$work/m16.wav" "$wav/pcm16-mono.wav"
sox "$work/m16.wav" -b 8 "$wav/pcm8-mono.wav"
sox "$work/s16.wav" -b 8 "$wav/pcm8-stereo-odd.wav" trim 0 1001s
cp "$work/s24.wav" "$wav/pcm24-stereo.wav"
sox "$work/s24.wav" -b 32 "$wav/pcm32-stereo.wav"
ffmpeg -v error -y -i "$work/s24.wav" -c:a pcm_f32le "$wav/float32-stereo.wav"
ffmpeg -v error -y -i "$work/s24.wav" -c:a pcm_f64le "$wav/float64-stereo.wav"
ffmpeg -v error -y -i "$work/six.wav" -c:a pcm_s16le -channel_layout 5.1 "$wav/extensible-5.1.wav"
ffmpeg -v error -y -i "$work/six.wav" -c:a pcm_s24le -af "pan=5.1(side)|c0=c0|c1=c1|c2=c2|c3=c3|c4=c4|c5=c5" "$wav/extensible-5.1-side-24.wav"
ffmpeg -v error -y -i "$work/s16.wav" -c:a pcm_s16le -rf64 always "$wav/rf64.wav"
ffmpeg -v error -y -i "$work/s16.wav" -c:a pcm_s16le -f wav - > "$wav/streamed-unknown-length.wav" < /dev/null
ffmpeg -v error -y -i "$work/s16.wav" -c:a pcm_s16le -metadata title="A Title" -metadata artist="An Artist" \
  -metadata album="An Album" -metadata track="3" -metadata date="1997-08-02" -metadata genre="Jazz" \
  -metadata comment="A comment" -metadata copyright="1997 Someone" "$wav/tags-info.wav"
ffmpeg -v error -y -i "$work/s16.wav" -c:a pcm_s16le -write_bext 1 -metadata description="broadcast" "$wav/bext.wav"
# The same file with its tags after the samples, where many writers put
# them: the chunks reordered, nothing else touched.
python3 -I -c '
import struct, sys
data = open(sys.argv[1], "rb").read()
chunks, at = [], 12
while at + 8 <= len(data):
    size = struct.unpack("<I", data[at + 4:at + 8])[0]
    end = at + 8 + size + (size & 1)
    chunks.append(data[at:end])
    at = end
tags = [chunk for chunk in chunks if chunk[:4] == b"LIST"]
rest = [chunk for chunk in chunks if chunk[:4] != b"LIST"]
body = b"WAVE" + b"".join(rest + tags)
open(sys.argv[2], "wb").write(b"RIFF" + struct.pack("<I", len(body)) + body)' "$wav/tags-info.wav" "$wav/tags-after-data.wav"
# 20 valid bits in three bytes, and 12 in two: extensible headers written
# here (no tool at hand writes them), the samples cut to the depth and left
# where the container puts them, at the top. flac reads both, so the FLAC
# fixtures of these depths and the expected samples come from it.
padded_wav() { # <raw source> <channels> <rate> <container bytes> <valid bits> <output>
  python3 -I -c '
import struct, sys
source, channels, rate, size, valid, output = sys.argv[1:]
channels, rate, size, valid = int(channels), int(rate), int(size), int(valid)
data = bytearray(open(source, "rb").read())
drop = size * 8 - valid
for at in range(0, len(data), size):
    value = int.from_bytes(data[at:at + size], "little", signed=True) >> drop << drop
    data[at:at + size] = value.to_bytes(size, "little", signed=True)
guid = struct.pack("<H", 1) + bytes([0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113])
mask = 3 if channels == 2 else 4
fmt = struct.pack("<HHIIHHHHI", 0xFFFE, channels, rate, rate * channels * size, channels * size, size * 8, 22, valid, mask) + guid
body = b"WAVE" + b"fmt " + struct.pack("<I", len(fmt)) + fmt + b"data" + struct.pack("<I", len(data)) + bytes(data)
open(output, "wb").write(b"RIFF" + struct.pack("<I", len(body)) + body)' "$@"
}
sox "$work/s24.wav" -t raw -e signed -b 24 "$work/s24.raw"
padded_wav "$work/s24.raw" 2 48000 3 20 "$wav/extensible-20-in-24.wav"
flac -s -f -5 "$wav/extensible-20-in-24.wav" -o "$work/s20.flac"
sox "$work/m16.wav" -t raw -e signed -b 16 "$work/m16.raw"
padded_wav "$work/m16.raw" 1 22050 2 12 "$wav/extensible-12-in-16.wav"
flac -s -f -5 "$wav/extensible-12-in-16.wav" -o "$work/m12.flac"

expect "$wav" pcm16-stereo.wav 2 16 44100 s16le pcm_s16le
expect "$wav" pcm16-mono.wav 1 16 22050 s16le pcm_s16le
expect "$wav" pcm8-mono.wav 1 8 22050 s8 pcm_s8
expect "$wav" pcm8-stereo-odd.wav 2 8 44100 s8 pcm_s8
expect "$wav" pcm24-stereo.wav 2 24 48000 s24le pcm_s24le
expect "$wav" pcm32-stereo.wav 2 32 48000 s32le pcm_s32le
expect "$wav" float32-stereo.wav 2 f32 48000 f32le pcm_f32le
expect "$wav" float64-stereo.wav 2 f64 48000 f64le pcm_f64le
expect "$wav" extensible-5.1.wav 6 16 48000 s16le pcm_s16le
expect "$wav" extensible-5.1-side-24.wav 6 24 48000 s24le pcm_s24le
expect "$wav" rf64.wav 2 16 44100 s16le pcm_s16le
expect "$wav" streamed-unknown-length.wav 2 16 44100 s16le pcm_s16le
expect "$wav" tags-info.wav 2 16 44100 s16le pcm_s16le
expect "$wav" bext.wav 2 16 44100 s16le pcm_s16le
expect "$wav" tags-after-data.wav 2 16 44100 s16le pcm_s16le
# ffmpeg gives padded samples back left-justified; ours are right-justified
# at their own depth, which is what a FLAC stream's signature is taken
# over: flac encoded these two, and its signature is the expectation.
echo "extensible-20-in-24.wav 2 20 48000 $(metaflac --show-total-samples "$work/s20.flac") $(metaflac --show-md5sum "$work/s20.flac")" >> "$wav/expected.txt"
echo "extensible-12-in-16.wav 1 12 22050 $(metaflac --show-total-samples "$work/m12.flac") $(metaflac --show-md5sum "$work/m12.flac")" >> "$wav/expected.txt"

# --- AIFF ------------------------------------------------------------------
sox "$work/s16.wav" "$aiff/pcm16-stereo.aiff"
sox "$work/m16.wav" -b 8 "$aiff/pcm8-mono-odd.aiff" trim 0 1001s
sox "$work/s24.wav" "$aiff/pcm24-stereo.aiff"
sox "$work/s24.wav" -b 32 "$aiff/pcm32-stereo.aiff"
sox "$work/six.wav" "$aiff/six-channels.aiff"
ffmpeg -v error -y -i "$work/s16.wav" -c:a pcm_s16le "$aiff/sowt.aifc"
ffmpeg -v error -y -i "$work/s24.wav" -c:a pcm_f32be "$aiff/float32.aifc"
ffmpeg -v error -y -i "$work/s24.wav" -c:a pcm_f64be "$aiff/float64.aifc"
ffmpeg -v error -y -i "$work/s16.wav" -c:a pcm_s16be -metadata title="A Title" -metadata author="An Author" \
  -metadata copyright="1997 Someone" -metadata comment="A comment" "$aiff/tags-text.aiff"
ffmpeg -v error -y -i "$work/s16.wav" -c:a pcm_s16be -write_id3v2 1 -metadata title="Tïtle 東京" \
  -metadata artist="An Artist" -metadata album="An Album" -metadata genre="Jazz" \
  -metadata album_artist="Various" "$aiff/tags-id3.aiff"
# A WAV with an id3 chunk: ffmpeg writes none, so the tag ffmpeg wrote into
# the AIFF is set, as it is, after the samples of a WAV.
python3 -I -c '
import struct, sys
aiff = open(sys.argv[1], "rb").read()
at, tag = 12, None
while at + 8 <= len(aiff):
    size = struct.unpack(">I", aiff[at + 4:at + 8])[0]
    if aiff[at:at + 4] == b"ID3 ":
        tag = aiff[at + 8:at + 8 + size]
    at += 8 + size + (size & 1)
wav = open(sys.argv[2], "rb").read()
chunk = b"id3 " + struct.pack("<I", len(tag)) + tag + (b"\0" if len(tag) & 1 else b"")
body = wav[8:] + chunk
open(sys.argv[3], "wb").write(b"RIFF" + struct.pack("<I", len(body)) + body)' "$aiff/tags-id3.aiff" "$work/s16.wav" "$wav/tags-id3.wav"
expect "$wav" tags-id3.wav 2 16 44100 s16le pcm_s16le
sox "$work/m16.wav" -r 11127 "$aiff/odd-rate.aiff"

expect "$aiff" pcm16-stereo.aiff 2 16 44100 s16le pcm_s16le
expect "$aiff" pcm8-mono-odd.aiff 1 8 22050 s8 pcm_s8
expect "$aiff" pcm24-stereo.aiff 2 24 48000 s24le pcm_s24le
expect "$aiff" pcm32-stereo.aiff 2 32 48000 s32le pcm_s32le
expect "$aiff" six-channels.aiff 6 16 48000 s16le pcm_s16le
expect "$aiff" sowt.aifc 2 16 44100 s16le pcm_s16le
expect "$aiff" float32.aifc 2 f32 48000 f32le pcm_f32le
expect "$aiff" float64.aifc 2 f64 48000 f64le pcm_f64le
expect "$aiff" tags-text.aiff 2 16 44100 s16le pcm_s16le
expect "$aiff" tags-id3.aiff 2 16 44100 s16le pcm_s16le
expect "$aiff" odd-rate.aiff 1 16 11127 s16le pcm_s16le

# --- FLAC ------------------------------------------------------------------
# Written by the reference encoder; expected by the reference decoder.
# flac_case <name> <source> <channels> <bits> <rate> <encoder options...>
flac_case() {
  local name=$1 source=$2 channels=$3 bits=$4 rate=$5
  shift 5
  flac -s -f "$@" "$source" -o "$flac_dir/$name.flac"
  flac_expect "$name" "$channels" "$bits" "$rate"
}

flac_expect() {
  local name=$1 bytes frames md5
  flac -s -d -f --force-raw-format --endian=little --sign=signed "$flac_dir/$name.flac" -o "$work/$name.raw"
  bytes=$(( ($3 + 7) / 8 * $2 ))
  frames=$(( $(stat -c %s "$work/$name.raw") / bytes ))
  md5="$(md5sum < "$work/$name.raw" | cut -d' ' -f1)"
  echo "$name.flac $2 $3 $4 $frames $md5" >> "$flac_dir/expected.txt"
}

sox "$work/m16.wav" -b 8 "$work/m8.wav"
sox "$work/s24.wav" -b 32 "$work/s32.wav"
synth "$work/eight.wav" 48000 8 16 0.05
synth "$work/odd-rate.wav" 12345 2 16 0.2
synth "$work/s16-long.wav" 44100 2 16 0.4
# 16-bit samples in three bytes: eight wasted bits.
sox "$work/s16.wav" -b 24 "$work/wasted.wav"
# Silence, then a constant, then sound: constant subframes.
sox -R -n -r 44100 -c 2 -b 16 "$work/silence.wav" trim 0 0.1
sox "$work/silence.wav" "$work/s16.wav" "$work/quiet-then-loud.wav"
# Full-scale white noise: nothing predicts it (verbatim subframes), and in
# 24 bits its Rice parameters pass 14 (the 5-bit form).
sox -R -n -r 44100 -c 2 -b 16 "$work/noise16.wav" synth 0.1 whitenoise
sox -R -n -r 48000 -c 2 -b 24 "$work/noise24.wav" synth 0.1 whitenoise vol 0.3

flac_case level0 "$work/s16.wav" 2 16 44100 -0
flac_case level1-adaptive-stereo "$work/s16.wav" 2 16 44100 -1
flac_case level2-mid-side "$work/s16.wav" 2 16 44100 -2
flac_case level3 "$work/s16.wav" 2 16 44100 -3
flac_case level5 "$work/s16.wav" 2 16 44100 -5
flac_case level8 "$work/s16-long.wav" 2 16 44100 -8
flac_case level8-exhaustive "$work/s16.wav" 2 16 44100 -8 -e -p
flac_case mono16 "$work/m16.wav" 1 16 22050 -5
flac_case mono8 "$work/m8.wav" 1 8 22050 -5
flac_case stereo24 "$work/s24.wav" 2 24 48000 -5
flac_case stereo24-96k "$work/s24-96.wav" 2 24 96000 -8
flac_case stereo32 "$work/s32.wav" 2 32 48000 -5
flac_case six-channels "$work/six.wav" 6 16 48000 -5
flac_case eight-channels "$work/eight.wav" 8 16 48000 -5
flac_case odd-rate "$work/odd-rate.wav" 2 16 12345 -5
flac_case block-16 "$work/m16.wav" 1 16 22050 -5 -b 16 --lax
flac_case block-192 "$work/s16.wav" 2 16 44100 -5 -b 192
flac_case block-1000 "$work/s16.wav" 2 16 44100 -5 -b 1000
flac_case block-65535 "$work/s16-long.wav" 2 16 44100 -5 -b 65535 --lax
flac_case order-32 "$work/s16-long.wav" 2 16 44100 -8 -l 32 --lax
flac_case partition-order-12 "$work/s16-long.wav" 2 16 44100 -5 -b 4096 -r 12 --lax
flac_case wasted-bits "$work/wasted.wav" 2 24 44100 -5
flac_case silence-then-sound "$work/quiet-then-loud.wav" 2 16 44100 -5
flac_case noise-verbatim "$work/noise16.wav" 2 16 44100 -5
flac_case noise-rice2 "$work/noise24.wav" 2 24 48000 -5
# flac writes no raw file at these depths: its own verified signature
# (flac -t) is the expectation.
for odd in "stereo20 s20 2 20 48000" "mono12 m12 1 12 22050"; do
  set -- $odd
  cp "$work/$2.flac" "$flac_dir/$1.flac"
  flac -s -t "$flac_dir/$1.flac"
  echo "$1.flac $3 $4 $5 $(metaflac --show-total-samples "$flac_dir/$1.flac") $(metaflac --show-md5sum "$flac_dir/$1.flac")" >> "$flac_dir/expected.txt"
done
# Written to a pipe: no length, no MD5, no seek table.
flac -s -5 --force-raw-format --endian=little --sign=signed --channels=2 --bps=16 --sample-rate=44100 - -c \
  < <(sox "$work/s16.wav" -t raw -e signed -b 16 -) > "$flac_dir/piped-unknown-length.flac"
flac_expect piped-unknown-length 2 16 44100
# Tags, two pictures, a cue sheet, an application block, padding, a seek table.
python3 -I -c '
import struct, sys, zlib
def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
row = b"\x00" + b"\xff\x80\x00" * 2
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0))
png += chunk(b"IDAT", zlib.compress(row * 2)) + chunk(b"IEND", b"")
sys.stdout.buffer.write(png)' > "$work/cover.png"
flac -s -f -5 --seekpoint=0.05s --padding=64 \
  --tag="TITLE=A Title" --tag="ARTIST=First" --tag="ARTIST=Second" --tag="ALBUM=An Album" \
  --tag="TRACKNUMBER=3/12" --tag="DATE=1997-08-02" --tag="GENRE=Jazz" --tag="COMMENT=A comment" \
  --tag="COPYRIGHT=1997 Someone" --tag="ALBUMARTIST=Various" --tag="replaygain_track_gain=-6.50 dB" \
  --picture="3|image/png|front||$work/cover.png" --picture="4|image/png|back||$work/cover.png" \
  "$work/s16.wav" -o "$flac_dir/tags-and-pictures.flac"
flac_expect tags-and-pictures 2 16 44100
# A speaker mask that is not the one six channels imply.
ffmpeg -v error -y -i "$work/six.wav" -c:a pcm_s16le -af "pan=5.1(side)|c0=c0|c1=c1|c2=c2|c3=c3|c4=c4|c5=c5" "$work/side.wav"
flac -s -f -5 "$work/side.wav" -o "$flac_dir/speaker-mask.flac"
flac_expect speaker-mask 6 16 48000
# An ID3v2 tag set before the stream, as some taggers leave one.
python3 -I -c '
import sys
tag = b"ID3\x04\x00\x00" + bytes([0, 0, 0, 21]) + b"TIT2" + bytes([0, 0, 0, 11, 0, 0, 3]) + b"Before all"
sys.stdout.buffer.write(tag + open(sys.argv[1], "rb").read())' "$flac_dir/level5.flac" > "$flac_dir/id3-before-stream.flac"
flac_expect id3-before-stream 2 16 44100

du -sh "$wav" "$aiff" "$flac_dir"
