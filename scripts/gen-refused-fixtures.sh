#!/usr/bin/env bash
# Makes tests/fixtures/refused/: audio files of a codec there is no decoder
# for, which `decodeAudio` and `probeAudio` must name (`codec-unsupported`
# with `codec`) rather than call no audio. Needs ffmpeg. The fixtures are
# committed; run this only to add a case, and review the diff.
#
# - tone.mp2: MPEG-1 Layer II, 48 kHz stereo, 128 kb/s;
# - tone-mpeg2.mp2: MPEG-2 Layer II (half rate), 24 kHz mono, 32 kb/s;
# - id3-tone.mp2: tone.mp2 behind an ID3v2 tag;
# - tone-v1.wma, tone-v2.wma: WMA 1 and 2 in ASF. ffmpeg writes no WMA
#   Pro, Lossless or Voice; tests/decode_suite.rs makes those by changing
#   the codec id of tone-v2.wma.
set -euo pipefail
cd "$(dirname "$0")/.."
out=tests/fixtures/refused
mkdir -p "$out"
tone=(-f lavfi -i "sine=frequency=440:sample_rate=48000:duration=0.3")
quiet=(-v error -y)
common=(-map_metadata -1 -fflags +bitexact -flags:a +bitexact)
ffmpeg "${quiet[@]}" "${tone[@]}" "${common[@]}" -ac 2 -c:a mp2 -b:a 128k "$out/tone.mp2"
ffmpeg "${quiet[@]}" "${tone[@]}" "${common[@]}" -ar 24000 -ac 1 -c:a mp2 -b:a 32k "$out/tone-mpeg2.mp2"
# An ID3v2.4 tag of 64 bytes of padding, then the frames.
{ printf 'ID3\x04\x00\x00\x00\x00\x00\x40'; head -c 64 /dev/zero; cat "$out/tone.mp2"; } > "$out/id3-tone.mp2"
ffmpeg "${quiet[@]}" "${tone[@]}" "${common[@]}" -ac 2 -c:a wmav1 -b:a 64k "$out/tone-v1.wma"
ffmpeg "${quiet[@]}" "${tone[@]}" "${common[@]}" -ac 2 -c:a wmav2 -b:a 64k "$out/tone-v2.wma"
ls -l "$out"
