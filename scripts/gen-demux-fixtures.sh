#!/usr/bin/env bash
# Makes the demuxer fixtures in tests/fixtures/demux and, beside each, the
# <name>.expected that tests/demux_suite.rs and wasm/demux.mjs hold the
# sample index to. Needs ffmpeg and ffprobe with libx264, libx265,
# libsvtav1, libvpx-vp9 and python3. The fixtures are committed; run this
# only to add a case, and review the diff.
#
# Every file is three seconds or less of ffmpeg's test picture (64 by 64)
# and a sine tone, encoded and muxed by ffmpeg: a writer that is not ours.
# The expected file records what two other readers say of every packet:
# ffprobe (-show_packets with the edit list left alone: pts, dts,
# duration, size, position, key flag) and ffmpeg's trace_headers bitstream
# filter (the NAL unit types, reference flags and recovery points of
# H.264 and HEVC, the frame headers of AV1 and VP9), from which
# scripts/demux-expected.py works out the flags our index must give.
set -euo pipefail
cd "$(dirname "$0")/.."
out=tests/fixtures/demux
mkdir -p "$out"
rm -f "$out"/*

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
# The encoders' libraries print as they start; what ffmpeg says is shown
# only when it fails.
ff() {
  if ! ffmpeg -v error -y -bitexact "$@" < /dev/null > "$work/log" 2>&1; then
    cat "$work/log" >&2
    return 1
  fi
}
video=(-f lavfi -i "testsrc=size=64x64:rate=12:duration=3")
audio=(-f lavfi -i "sine=frequency=440:sample_rate=22050:duration=3")
aac=(-c:a aac -b:a 24k)
bit=(-fflags +bitexact -flags:v +bitexact -flags:a +bitexact)

# H.264 with B-frames and open groups: after the first, every key
# picture is a recovery point, not an IDR picture, and the two B
# pictures after it are shown before it. ffmpeg lists them all as sync
# samples. AAC beside it (priming, an edit list); the index first.
ff "${video[@]}" "${audio[@]}" -c:v libx264 -preset veryfast -crf 38 -pix_fmt yuv420p \
  -x264-params "open-gop=1:keyint=12:min-keyint=12:bframes=2:scenecut=0" \
  "${aac[@]}" "${bit[@]}" -movflags +faststart "$out/h264-open.mp4"
# The same pictures in closed groups, in fragments.
ff "${video[@]}" "${audio[@]}" -c:v libx264 -preset veryfast -crf 38 -pix_fmt yuv420p \
  -x264-params "keyint=12:min-keyint=12:bframes=2:scenecut=0" \
  "${aac[@]}" "${bit[@]}" -movflags +frag_keyframe+empty_moov+default_base_moof "$out/h264-fragmented.mp4"
# HEVC, 10 bits, HDR10 (PQ, BT.2020, a mastering display and light
# levels), open groups: clean random access pictures with skipped
# leading pictures.
ff "${video[@]}" -c:v libx265 -preset veryfast -crf 40 -pix_fmt yuv420p10le -tag:v hvc1 \
  -x265-params "log-level=error:open-gop=1:keyint=12:min-keyint=12:bframes=2:scenecut=0:hdr10=1:repeat-headers=0:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400" \
  -color_primaries bt2020 -color_trc smpte2084 -colorspace bt2020nc \
  "${bit[@]}" "$out/hevc-hdr10.mp4"
# AV1 and VP9 in MP4.
ff "${video[@]}" -c:v libsvtav1 -preset 12 -crf 50 -g 12 -pix_fmt yuv420p \
  -svtav1-params "lp=1" "${bit[@]}" "$out/av1.mp4"
ff "${video[@]}" -c:v libvpx-vp9 -deadline realtime -cpu-used 8 -crf 50 -b:v 0 -g 12 -pix_fmt yuv420p \
  "${bit[@]}" "$out/vp9.mp4"
# A phone's recording: QuickTime, turned a quarter, a creation time,
# where and on what it was made, and the sound starting a little after
# the picture (an edit list that starts with a gap; ffmpeg states AAC's
# priming in an MP4 file's edit list, as h264-open.mp4 has it, and not in
# a QuickTime file's).
ff "${video[@]}" -itsoffset 0.25 "${audio[@]}" -c:v libx264 -preset veryfast -crf 38 -pix_fmt yuv420p \
  -x264-params "keyint=12:min-keyint=12:bframes=0:scenecut=0" "${aac[@]}" "${bit[@]}" "$work/upright.mov"
ff -display_rotation:v:0 -90 -i "$work/upright.mov" -c copy \
  -metadata creation_time=2026-06-01T12:00:00Z -metadata make=Lime -metadata model="Phone 1" \
  -metadata location="+48.8577+002.2950/" "${bit[@]}" "$out/phone.mov"
# Frames of several lengths: two of every three dropped after the first
# five, each kept one lasting until the next.
ff -f lavfi -i "testsrc=size=64x64:rate=12:duration=3" -vf "select='lt(n,5)+not(mod(n,3))'" -fps_mode vfr \
  -c:v libx264 -preset veryfast -crf 38 -pix_fmt yuv420p -x264-params "keyint=12:bframes=0:scenecut=0" \
  "${bit[@]}" "$out/h264-vfr.mp4"
# A wide pixel and a clean aperture is not something ffmpeg writes; the
# pixel's shape alone.
ff -f lavfi -i "testsrc=size=64x64:rate=12:duration=1" -vf "setsar=4/3" \
  -c:v libx264 -preset veryfast -crf 38 -pix_fmt yuv420p -x264-params "keyint=12:bframes=0" \
  "${bit[@]}" "$out/h264-wide-pixel.mp4"
# Eight frames as another encoder would code them (CAVLC, one reference,
# one B-frame): the piece around a cut that wasm/muxer.mjs joins to groups
# copied out of h264-fragmented.mp4, whose parameter sets differ.
ff -f lavfi -i "testsrc=size=64x64:rate=12" -frames:v 8 \
  -c:v libx264 -preset veryfast -crf 38 -pix_fmt yuv420p \
  -x264-params "cabac=0:ref=1:bframes=1:keyint=12:scenecut=0" "${bit[@]}" "$out/h264-edge.mp4"

for file in "$out"/*.mp4 "$out"/*.mov; do
  python3 scripts/demux-expected.py "$file" > "${file%.*}.expected"
done
ls -l "$out"
