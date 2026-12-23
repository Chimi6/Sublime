#!/usr/bin/env bash
# Makes the Matroska, WebM and MPEG-TS demuxer fixtures in
# tests/fixtures/demux and, beside each, the <name>.expected that
# tests/demux_stream_suite.rs and wasm/demux.mjs hold the sample index
# and every packet's bytes to (scripts/demux-expected.py). Needs ffmpeg
# and ffprobe with libx264, libx265, libsvtav1, libvpx-vp9, libopus and
# libmp3lame, mkvmerge (MKVToolNix) and python3. The fixtures are
# committed; run this only to add a case, and review the diff. The MP4
# and MOV fixtures beside them are scripts/gen-demux-fixtures.sh's and
# are left alone.
#
# Every file is three seconds or less of ffmpeg's test picture (64 by 64)
# and a sine tone, written by ffmpeg or mkvmerge: writers that are not
# ours.
set -euo pipefail
cd "$(dirname "$0")/.."
out=tests/fixtures/demux
mkdir -p "$out"
rm -f "$out"/*.mkv "$out"/*.webm "$out"/*.ts

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
ff() {
  if ! ffmpeg -v error -y -bitexact "$@" < /dev/null > "$work/log" 2>&1; then
    cat "$work/log" >&2
    return 1
  fi
}
video=(-f lavfi -i "testsrc=size=64x64:rate=12:duration=3")
short=(-f lavfi -i "testsrc=size=64x64:rate=12:duration=2")
audio=(-f lavfi -i "sine=frequency=440:sample_rate=22050:duration=3")
audio48=(-f lavfi -i "sine=frequency=440:sample_rate=48000:duration=3")
aac=(-c:a aac -b:a 24k)
opus=(-c:a libopus -b:a 16k -ac 1)
bit=(-fflags +bitexact -flags:v +bitexact -flags:a +bitexact)
x264=(-c:v libx264 -preset veryfast -crf 38 -pix_fmt yuv420p)
open="open-gop=1:keyint=12:min-keyint=12:bframes=2:scenecut=0"
closed="keyint=12:min-keyint=12:bframes=2:scenecut=0"
vp9=(-c:v libvpx-vp9 -deadline realtime -cpu-used 8 -crf 50 -b:v 0 -g 12 -pix_fmt yuv420p)

# Matroska: H.264 with B-frames and open groups (recovery points the
# file calls key frames, leading pictures), AAC with its priming as a
# codec delay. SimpleBlocks, Cues, a stated frame length.
ff "${video[@]}" "${audio[@]}" "${x264[@]}" -x264-params "$open" "${aac[@]}" "${bit[@]}" "$out/h264-aac.mkv"
# The same file with the video's frames stored without their first two
# bytes (header stripping), no Cues and no sizes on its clusters.
python3 scripts/gen-demux-stripped.py "$out/h264-aac.mkv" "$out/h264-stripped.mkv" 1 2
# HEVC, 10 bits, HDR10, open groups, and Opus (a codec delay, and the
# last packet's padding to discard).
ff "${video[@]}" "${audio48[@]}" -c:v libx265 -preset veryfast -crf 40 -pix_fmt yuv420p10le \
  -x265-params "log-level=error:open-gop=1:keyint=12:min-keyint=12:bframes=2:scenecut=0:hdr10=1:repeat-headers=0:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400" \
  -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc \
  "${opus[@]}" "${bit[@]}" "$out/hevc-opus.mkv"
# WebM: VP9 and Opus; AV1 and Opus.
ff "${video[@]}" "${audio48[@]}" "${vp9[@]}" "${opus[@]}" "${bit[@]}" "$out/vp9-opus.webm"
ff "${video[@]}" "${audio48[@]}" -c:v libsvtav1 -preset 12 -crf 50 -g 12 -pix_fmt yuv420p \
  -svtav1-params "lp=1" "${opus[@]}" "${bit[@]}" "$out/av1-opus.webm"
# WebM as a live stream has it: written to a pipe, so no Cues, no seek
# head, no duration, and clusters of unknown size.
ffmpeg -v error -y -bitexact "${video[@]}" "${audio48[@]}" "${vp9[@]}" "${opus[@]}" "${bit[@]}" \
  -cluster_time_limit 500 -f webm pipe:1 < /dev/null > "$out/vp9-live.webm" 2> "$work/log"
# mkvmerge's files: MP3 and PCM in laced blocks (EBML lacing and
# fixed-size lacing as it chooses them, then Xiph lacing forced), and
# the second with BlockGroups for every block (reference blocks, block
# durations) and the video deflated.
ff "${short[@]}" -f lavfi -i "sine=frequency=440:sample_rate=22050:duration=2" \
  -f lavfi -i "sine=frequency=330:sample_rate=8000:duration=1" -map 0 -map 1 -map 2 \
  "${x264[@]}" -x264-params "$closed" -c:a:0 libmp3lame -b:a:0 32k -c:a:1 pcm_s16le "${bit[@]}" "$work/source.mkv"
mkvmerge -q -o "$out/laced.mkv" --engage no_variable_data --cluster-length 1000ms "$work/source.mkv"
mkvmerge -q -o "$out/laced-groups.mkv" --engage no_variable_data --engage lacing_xiph \
  --engage no_simpleblocks --compression 0:zlib --cluster-length 1000ms "$work/source.mkv"

# Sound that starts a second after the picture, with a codec delay.
ffmpeg -hide_banner -loglevel error -y -f lavfi -i "testsrc2=s=64x48:r=10:d=1.5" \
  -itsoffset 1 -f lavfi -i "sine=440:d=0.4:r=48000" -map 0:v -map 1:a -c:v libvpx-vp9 -b:v 30k -g 5 -keyint_min 5 \
  -c:a libopus -b:a 24k -fflags +bitexact -flags:v +bitexact -flags:a +bitexact "$out/late-opus.webm"

# MPEG-TS: H.264 with B-frames and open groups and AAC in ADTS; HEVC
# with open groups; and a stream whose 33-bit time stamps wrap a second
# into it.
ff "${short[@]}" "${audio[@]}" -t 2 "${x264[@]}" -x264-params "$open" "${aac[@]}" "${bit[@]}" "$out/h264-adts.ts"
ff "${short[@]}" "${audio[@]}" -t 2 -c:v libx265 -preset veryfast -crf 40 -pix_fmt yuv420p \
  -x265-params "log-level=error:open-gop=1:keyint=12:min-keyint=12:bframes=2:scenecut=0" \
  "${aac[@]}" "${bit[@]}" "$out/hevc-adts.ts"
ff "${short[@]}" "${audio[@]}" -t 2 "${x264[@]}" -x264-params "$closed" "${aac[@]}" "${bit[@]}" \
  -output_ts_offset 95441.3 "$out/h264-wrap.ts"

for file in "$out"/*.mkv "$out"/*.webm "$out"/*.ts; do
  expected="${file%.*}.expected"
  others=$(ls "${file%.*}".* | grep -v -e "^$file\$" -e '\.expected$' || true)
  if [ -n "$others" ]; then
    echo "$file shares its name with $others: one .expected cannot serve both" >&2
    exit 1
  fi
  python3 scripts/demux-expected.py "$file" > "$expected"
done
ls -l "$out"
