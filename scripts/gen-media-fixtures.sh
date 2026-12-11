#!/usr/bin/env bash
# Makes the media container fixtures in tests/fixtures/mp4 and the
# expected.txt beside them, which tests/media_suite.rs reads. Needs ffmpeg
# and ffprobe with libx264, libx265, libsvtav1, libvpx-vp9, libopus and
# libmp3lame. The fixtures are committed; run this only to add a case, and
# review the diff.
#
# Every file is a second or less of ffmpeg's test picture (64 by 64) and a
# sine tone, encoded and muxed by ffmpeg: a writer that is not ours.
# expected.txt records, for each file, what ffmpeg reads back from it: for
# every stream its kind, codec, packet count and the MD5 of its packets'
# bytes as a stream copy hands them over (`-c copy -f streamhash`), then the
# rotation ffprobe reports for the picture. Our demuxer must find the same
# packets; a file we write from one must give ffmpeg the same hashes.
set -euo pipefail
cd "$(dirname "$0")/.."
out=tests/fixtures/mp4
mkdir -p "$out"
rm -f "$out"/*
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

ff() { ffmpeg -v error -y -bitexact "$@" < /dev/null; }
video=(-f lavfi -i "testsrc=size=64x64:rate=12:duration=1")
audio=(-f lavfi -i "sine=frequency=440:sample_rate=22050:duration=1")
x264=(-c:v libx264 -preset veryfast -crf 38 -g 6 -bf 2 -pix_fmt yuv420p)
aac=(-c:a aac -b:a 24k)
bit=(-fflags +bitexact -flags:v +bitexact -flags:a +bitexact)

# The usual file: H.264 with B-frames (composition offsets, an edit list)
# and AAC, the index after the media as ffmpeg leaves it, and before.
ff "${video[@]}" "${audio[@]}" "${x264[@]}" "${aac[@]}" "${bit[@]}" "$out/h264-aac.mp4"
ff "${video[@]}" "${audio[@]}" "${x264[@]}" "${aac[@]}" "${bit[@]}" -movflags +faststart "$out/h264-aac-faststart.mp4"
# Fragmented, both ways a fragment says where its data is.
ff "${video[@]}" "${audio[@]}" "${x264[@]}" "${aac[@]}" "${bit[@]}" \
  -movflags +frag_keyframe+empty_moov+default_base_moof "$out/h264-aac-fragmented.mp4"
ff "${video[@]}" "${audio[@]}" "${x264[@]}" "${aac[@]}" "${bit[@]}" \
  -movflags +frag_keyframe+empty_moov -frag_duration 300000 "$out/h264-aac-fragmented-base-offset.mp4"
# QuickTime, with uncompressed audio (a constant track) and with AAC.
ff "${video[@]}" "${audio[@]}" "${x264[@]}" -c:a pcm_s16le "${bit[@]}" "$out/h264-pcm.mov"
ff "${video[@]}" "${audio[@]}" "${x264[@]}" "${aac[@]}" "${bit[@]}" "$out/h264-aac.mov"
ff "${audio[@]}" -c:a pcm_s24be "${bit[@]}" "$out/pcm24be.mov"
# The other video codecs.
ff "${video[@]}" "${audio[@]}" -c:v libx265 -preset ultrafast -crf 40 -x265-params log-level=error:keyint=6 -tag:v hvc1 \
  "${aac[@]}" "${bit[@]}" "$out/hevc-aac.mp4"
ff "${video[@]}" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=1" -c:v libsvtav1 -preset 12 -crf 55 -g 6 \
  -svtav1-params lp=1 -c:a libopus -b:a 16k "${bit[@]}" "$out/av1-opus.mp4" 2> /dev/null
ff "${video[@]}" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=1" -c:v libvpx-vp9 -deadline realtime -cpu-used 8 \
  -crf 50 -b:v 0 -g 6 -c:a libopus -b:a 16k "${bit[@]}" "$out/vp9-opus.mp4"
# The other audio codecs.
ff "${video[@]}" "${audio[@]}" "${x264[@]}" -c:a libmp3lame -b:a 32k "${bit[@]}" "$out/h264-mp3.mp4"
ff "${video[@]}" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=1" "${x264[@]}" -c:a ac3 -b:a 64k "${bit[@]}" "$out/h264-ac3.mp4"
ff "${audio[@]}" -c:a flac -strict -2 "${bit[@]}" "$out/flac.mp4"
ff "${audio[@]}" -c:a alac "${bit[@]}" "$out/alac.m4a"
# Tags and cover art; the place a clip was shot, as iTunes-style and as
# QuickTime's own atoms and keys.
ff -f lavfi -i "testsrc=size=32x32:rate=1:duration=1" -frames:v 1 "$work/cover.png"
ff "${audio[@]}" -i "$work/cover.png" -map 0:a -map 1:v "${aac[@]}" -c:v copy -disposition:v attached_pic \
  -metadata title="A Title" -metadata artist="An Artist" -metadata album="An Album" -metadata track="3/12" \
  -metadata date="1997-08-02" -metadata genre="Jazz" -metadata comment="A comment" "${bit[@]}" "$out/aac-tags-cover.m4a"
ff "${video[@]}" "${audio[@]}" "${x264[@]}" "${aac[@]}" -metadata title="Shot somewhere" \
  -metadata location="+48.8577+002.2950/" -metadata make="A Maker" -metadata model="A Model" "${bit[@]}" "$out/gps.mov"
ff "${video[@]}" "${audio[@]}" "${x264[@]}" "${aac[@]}" -metadata title="Shot somewhere" \
  -metadata location="+48.8577+002.2950/" -metadata com.apple.quicktime.make="A Maker" \
  -movflags +use_metadata_tags "${bit[@]}" "$out/gps-keys.mov"
ff "${video[@]}" "${audio[@]}" "${x264[@]}" "${aac[@]}" -metadata title="Shot somewhere" \
  -metadata location="+48.8577+002.2950/" "${bit[@]}" "$out/gps.mp4"
# A picture players turn; two audio tracks; a subtitle track; a phone's file.
ff -display_rotation 90 -i "$out/h264-aac.mp4" -c copy "${bit[@]}" "$out/rotated-270.mp4"
ff "${video[@]}" "${audio[@]}" -f lavfi -i "sine=frequency=880:sample_rate=22050:duration=1" -map 0 -map 1 -map 2 \
  "${x264[@]}" "${aac[@]}" -metadata:s:a:1 language=fra "${bit[@]}" "$out/two-audio.mp4"
printf '1\n00:00:00,100 --> 00:00:00,800\nHello\n' > "$work/sub.srt"
ff "${video[@]}" "${audio[@]}" -i "$work/sub.srt" -map 0 -map 1 -map 2 "${x264[@]}" "${aac[@]}" -c:s mov_text \
  "${bit[@]}" "$out/subtitle.mp4"
ff "${video[@]}" -f lavfi -i "sine=frequency=440:sample_rate=8000:duration=1" "${x264[@]}" -profile:v baseline -bf 0 \
  -c:a aac -b:a 12k -ac 1 "${bit[@]}" "$out/phone.3gp"
# Audio that starts late: an empty edit before it.
ff "${video[@]}" -itsoffset 0.25 "${audio[@]}" "${x264[@]}" "${aac[@]}" "${bit[@]}" "$out/audio-late.mp4"

{
  echo "# Made by scripts/gen-media-fixtures.sh. A line a file: its name, the"
  echo "# picture's rotation as ffprobe reports it (clockwise degrees a player"
  echo "# turns it, 0 when none), then for each stream"
  echo "# kind:codec:packets:MD5 of its packets' bytes."
} > "$out/expected.txt"
for file in "$out"/*.m*  "$out"/*.3gp; do
  name="$(basename "$file")"
  rotation="$(ffprobe -v error -select_streams v:0 -show_entries stream_side_data=rotation -of csv=p=0 "$file" | head -n 1 | tr -d ',')"
  # ffprobe gives the counter-clockwise angle of the matrix.
  rotation=$(( (360 - ${rotation:-0}) % 360 ))
  line="$name $rotation"
  count="$(ffprobe -v error -show_entries format=nb_streams -of csv=p=0 "$file")"
  for ((index = 0; index < count; index++)); do
    kind="$(ffprobe -v error -select_streams "$index" -show_entries stream=codec_type -of csv=p=0 "$file" | tr -d ',')"
    codec="$(ffprobe -v error -select_streams "$index" -show_entries stream=codec_name -of csv=p=0 "$file" | tr -d ',')"
    packets="$(ffprobe -v error -count_packets -select_streams "$index" -show_entries stream=nb_read_packets -of csv=p=0 "$file" | tr -d ',')"
    md5="$(ffmpeg -v error -i "$file" -map "0:$index" -c copy -f streamhash -hash md5 - < /dev/null | sed 's/.*MD5=//')"
    line="$line $kind:$codec:$packets:$md5"
  done
  echo "$line" >> "$out/expected.txt"
done
ls -l "$out" | awk '{ total += $5 } END { print total " bytes of fixtures" }'
