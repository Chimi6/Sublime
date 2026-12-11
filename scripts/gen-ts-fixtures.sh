#!/usr/bin/env bash
# Makes the transport stream fixtures in tests/fixtures/ts and the
# expected listing beside each (<name>.txt), which tests/mpegts.rs reads.
# Needs ffmpeg and ffprobe (8.x, with libx264, libx265 and libmp3lame) and
# python3. The fixtures are committed; run this only to add a case, and
# review the diff. Encoders are not bit-exact from one build to the next,
# so a rerun changes every file.
#
# Every stream is two seconds of ffmpeg's test picture (320x240, 25 frames
# a second) and a sine, at bit rates low enough to keep each file small.
#
# A listing is what ffmpeg itself reads from the file:
#   stream <index> <PID> <video|audio> <codec> <width> <height> <rate> <channels> <language>
#   private <index> <size> <md5>
#   packet <index> <pts> <dts> <K or _> <size> <md5>
# with one packet line for each packet, in the file's order. pts, dts and
# the key frame flag are ffprobe's reading of the transport stream, in
# 90 kHz ticks as the stream states them. size and md5 are of the same
# packet after ffmpeg has copied the streams into Matroska with the
# access unit delimiters taken out: Matroska stores what the media hub
# does (NAL units behind four-byte lengths, AAC without its ADTS header),
# so the bytes of every packet can be compared, not only their count.
# private is the codec configuration ffmpeg wrote into that Matroska
# (its CodecPrivate), for the streams that have one.
set -euo pipefail
cd "$(dirname "$0")/.."
out=tests/fixtures/ts
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
rm -f "$out"/*.ts "$out"/*.m2ts "$out"/*.txt

picture=(-f lavfi -i "testsrc2=size=320x240:rate=25")
sound48=(-f lavfi -i "sine=frequency=440:sample_rate=48000")
sound44=(-f lavfi -i "sine=frequency=440:sample_rate=44100")
quiet=(-hide_banner -loglevel error -nostdin -y)
length=(-t 2)

# listing <file> <delimiter NAL type, or none>
listing() {
  local file="$1" delimiter="$2" name
  name="$(basename "${file%.*}")"
  local filter=()
  if [ "$delimiter" != none ]; then
    filter=(-bsf:v "filter_units=remove_types=$delimiter")
  fi
  ffmpeg "${quiet[@]}" -i "$file" -map 0 -c copy "${filter[@]}" "$work/$name.mkv"
  ffprobe -v error -show_entries \
    stream=index,id,codec_type,codec_name,width,height,sample_rate,channels:stream_tags=language \
    -of json "$file" > "$work/$name.streams.json"
  ffprobe -v error -show_entries packet=stream_index,pts,dts,flags \
    -of json "$file" > "$work/$name.ts.json"
  ffprobe -v error -show_data_hash md5 \
    -show_entries packet=stream_index,pts,size,data_hash:stream=index,extradata_size,extradata_hash \
    -of json "$work/$name.mkv" > "$work/$name.mkv.json"
  python3 - "$work/$name" > "$out/$name.txt" <<'PY'
import json
import sys
from collections import defaultdict

base = sys.argv[1]
streams = json.load(open(base + ".streams.json"))["streams"]
ours = json.load(open(base + ".ts.json"))["packets"]
copy = json.load(open(base + ".mkv.json"))
copied = copy["packets"]
for stream in copy["streams"]:
    if "extradata_hash" in stream:
        md5 = stream["extradata_hash"].split(":")[1]
        print("private", stream["index"], stream["extradata_size"], md5)
for stream in streams:
    language = stream.get("tags", {}).get("language", "-")
    print(
        "stream",
        stream["index"],
        int(stream["id"], 16),
        stream["codec_type"],
        stream["codec_name"],
        stream.get("width", 0),
        stream.get("height", 0),
        stream.get("sample_rate", 0),
        stream.get("channels", 0),
        language,
    )
# The copy holds the same packets stream by stream, though Matroska may
# interleave the streams differently: pair them in each stream's order.
by_stream = defaultdict(list)
for packet in copied:
    by_stream[packet["stream_index"]].append(packet)
taken = defaultdict(int)
for packet in ours:
    index = packet["stream_index"]
    twin = by_stream[index][taken[index]]
    taken[index] += 1
    key = "K" if packet["flags"].startswith("K") else "_"
    md5 = twin["data_hash"].split(":")[1]
    print("packet", index, packet["pts"], packet["dts"], key, twin["size"], md5)
for index, packets in by_stream.items():
    assert taken[index] == len(packets), "the copy has packets the stream has not"
PY
}

# H.264 without B-frames and AAC, with a language on the sound.
ffmpeg "${quiet[@]}" "${picture[@]}" "${sound48[@]}" "${length[@]}" \
  -c:v libx264 -preset veryfast -bf 0 -g 25 -b:v 120k -pix_fmt yuv420p \
  -c:a aac -b:a 32k -ac 2 -metadata:s:a:0 language=eng \
  -f mpegts "$out/h264-aac.ts"
listing "$out/h264-aac.ts" 9

# HEVC and AC-3 (as DVB carries it: a private stream with a descriptor).
ffmpeg "${quiet[@]}" "${picture[@]}" "${sound48[@]}" "${length[@]}" \
  -c:v libx265 -preset veryfast -x265-params "log-level=error:keyint=25" -b:v 100k \
  -pix_fmt yuv420p -c:a ac3 -b:a 64k -ac 2 -metadata:s:a:0 language=fra \
  -f mpegts "$out/hevc-ac3.ts"
listing "$out/hevc-ac3.ts" 35

# H.264 with B-frames (decode order is not display order) and MP3 at
# 44.1 kHz (a frame is not a whole number of ticks).
ffmpeg "${quiet[@]}" "${picture[@]}" "${sound44[@]}" "${length[@]}" \
  -c:v libx264 -preset veryfast -bf 2 -g 25 -b:v 120k -pix_fmt yuv420p \
  -x264-params "colorprim=bt709:transfer=bt709:colormatrix=bt709" \
  -c:a libmp3lame -b:a 48k -ac 2 \
  -f mpegts "$out/h264-bframes-mp3.ts"
listing "$out/h264-bframes-mp3.ts" 9

# MPEG-2 video and MPEG audio layer II.
ffmpeg "${quiet[@]}" "${picture[@]}" "${sound48[@]}" "${length[@]}" \
  -c:v mpeg2video -g 12 -bf 2 -q:v 24 -pix_fmt yuv420p \
  -c:a mp2 -b:a 64k -ac 2 \
  -f mpegts "$out/mpeg2-mp2.ts"
listing "$out/mpeg2-mp2.ts" none

# M2TS: 192-byte packets, and AC-3 under its ATSC stream type.
ffmpeg "${quiet[@]}" "${picture[@]}" "${sound48[@]}" "${length[@]}" \
  -c:v libx264 -preset veryfast -bf 2 -g 25 -b:v 120k -pix_fmt yuv420p \
  -c:a ac3 -b:a 64k -ac 2 \
  -f mpegts -mpegts_m2ts_mode 1 "$out/h264-ac3.m2ts"
listing "$out/h264-ac3.m2ts" 9

# Sound alone: AAC at 44.1 kHz, mono.
ffmpeg "${quiet[@]}" "${sound44[@]}" "${length[@]}" \
  -c:a aac -b:a 32k -ac 1 \
  -f mpegts "$out/aac.ts"
listing "$out/aac.ts" none

# Sound alone: E-AC-3.
ffmpeg "${quiet[@]}" "${sound48[@]}" "${length[@]}" \
  -c:a eac3 -b:a 48k -ac 2 \
  -f mpegts "$out/eac3.ts"
listing "$out/eac3.ts" none

ls -l "$out"
