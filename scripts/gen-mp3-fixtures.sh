#!/usr/bin/env bash
# Makes the MP3 fixtures in tests/fixtures/mp3/lame, which tests/mp3_suite.rs
# reads: files LAME wrote, each beside what `lame --decode` makes of it
# (<name>.pcm: 16-bit little-endian samples, without the samples LAME added
# around the audio). Needs lame and sox. The fixtures are committed; run this
# only to add a case, and review the diff.
#
# The conformance streams beside them (tests/fixtures/mp3/conformance) are
# the Layer III streams of ISO/IEC 11172-4 and 13818-4 with the reference
# decoder's output, as minimp3 ships them (github.com/lieff/minimp3,
# vectors/); they are not made here.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
out=tests/fixtures/mp3/lame
mkdir -p "$out"
rm -f "$out"/*

# synth <file> <rate> <channels> <seconds>: plucked strings over brown noise.
synth() {
  local voices=()
  local notes=(C3 E4 G4 B2)
  for ((channel = 0; channel < $3; channel++)); do
    voices+=(pluck "${notes[channel % 4]}")
  done
  sox -R -n -r "$2" -c "$3" -b 16 "$1" synth "$4" "${voices[@]}" synth "$4" brownnoise mix vol 0.7
}

# make <name> <rate> <channels> <lame options...>
make() {
  local name="$1" rate="$2" channels="$3"
  shift 3
  synth "$work/$name.wav" "$rate" "$channels" 0.6
  lame --quiet "$@" "$work/$name.wav" "$out/$name.mp3"
  lame --quiet --decode -t "$out/$name.mp3" "$out/$name.pcm"
}

make cbr-128-44-joint 44100 2 -b 128 -m j
make cbr-64-48-mono 48000 1 -b 64
make cbr-320-32-stereo 32000 2 -b 320 -m s
make vbr-v2-44-joint 44100 2 -V 2
make vbr-v7-44-mono 44100 1 -V 7
make checked-96-44 44100 2 -b 96 -p
make free-format-44 44100 2 --freeformat -b 300
make mpeg2-22-stereo 22050 2 -b 64
make mpeg2-24-mono 24000 1 -V 5
make mpeg2-16-stereo 16000 2 -b 32
make mpeg25-12-stereo 12000 2 -b 32
make mpeg25-11-mono 11025 1 -V 6
make mpeg25-8-mono 8000 1 -b 16

# Tags: ID3v2 at the front with a picture, ID3v1 at the end.
synth "$work/tagged.wav" 44100 2 0.3
printf '\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0\x90wS\xde\0\0\0\x0cIDATx\x9cc\xf8\xcf\xc0\0\0\x03\x01\x01\0\xc9\xfe\x92\xef\0\0\0\0IEND\xaeB`\x82' > "$work/cover.png"
lame --quiet -b 128 --add-id3v2 --tt "A Title" --ta "An Artist" --tl "An Album" --ty 1999 \
  --tn 7/12 --tg Rock --tc "A comment" --ti "$work/cover.png" "$work/tagged.wav" "$out/tagged.mp3"
lame --quiet --decode -t "$out/tagged.mp3" "$out/tagged.pcm"
ls -la "$out"
