#!/usr/bin/env bash
# Stream copies between MP4, MOV and M4A (nothing is decoded). Sourced by
# bench/run.sh. The input is made here with ffmpeg: its test picture with
# noise over it (so the encoder cannot make it small) and a sine tone,
# 1920 by 1080 at 30 frames a second, H.264 and AAC, as many seconds as
# make about `rows` megabytes (bench/run.sh mp4-remux 1024: a gigabyte),
# with the index after the media as ffmpeg leaves it; the MOV is ffmpeg's
# copy of it. Four jobs: MOV to MP4, MP4 to M4A (the audio alone), MP4 to
# itself with the index moved to the front, and reading the index alone.
#
# References: `ffmpeg -c copy`, with `-movflags +faststart` where ours
# puts the index first (its second pass is part of the job), and without
# as a column of its own; MP4Box (GPAC), which also interleaves and puts
# the index first; and the Rust crates `mp4` (its reader into its writer,
# a sample at a time: the crate's own copy example) and `mp4parse` (a
# parser: the index only). Every output is checked before it is timed:
# ffmpeg must decode it without an error and read from it the packets it
# reads from the input (`-c copy -f streamhash`).
#
# The file is read once before the runs so that every tool reads it from
# the page cache; the outputs go to the same disk. The commands of a row
# run in turn, five rounds (`alternated`), and the median is reported.

table_header="| Target | Ours | ffmpeg -c copy | MP4Box | Rust crates | Result |"
table_sep="|---|---|---|---|---|---|"
bench_runs_note="five alternated rounds, the input in the page cache, a sync before each run"
# Each run writes up to a gigabyte: what the run before it wrote is flushed
# first, outside the time, or the kernel's write throttling decides the row.
bench_before_run=sync

# shellcheck source=/dev/null
source bench/pairs/audio-corpus.bash

# The megabytes of input: bench/run.sh's second argument (its default of
# ten million rows means "not given").
megabytes="$rows"
[ "$megabytes" = 10000000 ] && megabytes=1024

stream_hashes() { # <file> <selectors...>
  local file="$1"; shift
  ffmpeg -v error -i "$file" "$@" -c copy -f streamhash -hash md5 - < /dev/null 2>&1 | sed 's/^[0-9]*,//' | sort
}
# verify <output> <reference input> <selectors...> : the output decodes and
# holds the input's packets.
verify() {
  local output="$1" input="$2"; shift 2
  local errors
  errors="$(ffmpeg -v error -i "$output" -f null - < /dev/null 2>&1 | head -n 3)"
  if [ -n "$errors" ]; then
    echo "== WARNING: ffmpeg cannot decode $output cleanly: $errors" >&2
    return 1
  fi
  if [ "$(stream_hashes "$output" "$@")" != "$(stream_hashes "$input" "$@")" ]; then
    echo "== WARNING: $output does not hold the packets of $input" >&2
    return 1
  fi
}

run_pair() {
  local media="$data/media"
  mkdir -p "$media"
  local mp4="$media/clip-${megabytes}.mp4" mov="$media/clip-${megabytes}.mov"
  # 20 Mbit/s of picture and 160 kbit/s of sound: 2.52 MB a second.
  local seconds=$(( megabytes * 1000 / 2520 + 1 ))
  echo "== making the input (${seconds} s of 1080p, about ${megabytes} MB)" >&2
  gen "$mp4" ffmpeg -v error -y -f lavfi -i "testsrc2=size=1920x1080:rate=30,noise=alls=24:allf=t" \
    -f lavfi -i "sine=frequency=440:sample_rate=48000" -t "$seconds" \
    -c:v libx264 -preset ultrafast -b:v 20M -maxrate 20M -bufsize 40M -g 60 -bf 2 -pix_fmt yuv420p \
    -c:a aac -b:a 160k -ac 2 -metadata title="Bench clip" "$mp4" || return 1
  gen "$mov" ffmpeg -v error -y -i "$mp4" -c copy "$mov" || return 1
  local bytes
  bytes="$(wc -c < "$mp4" | tr -d ' ')"
  cat "$mp4" "$mov" > /dev/null

  local mp4box=""
  have MP4Box && mp4box=MP4Box

  echo "== checking each tool's output" >&2
  # A conversion that leaves a track out exits 2; a check that fails is
  # said and the run goes on.
  "$sublime" -q convert "$mov" "$data/out-ours.mp4" || true
  verify "$data/out-ours.mp4" "$mov" -map 0:v -map 0:a || true
  "$sublime" -q convert "$mp4" "$data/out-ours.m4a" || true
  verify "$data/out-ours.m4a" "$mp4" -map 0:a || true
  "$sublime" -q convert "$mp4" "$data/out-ours-fragmented.mp4" --layout fragmented || true
  verify "$data/out-ours-fragmented.mp4" "$mp4" -map 0:v -map 0:a || true
  "$bench" mp4-remux mp4-copy "$mp4" "$data/out-crate.mp4" || true
  verify "$data/out-crate.mp4" "$mp4" -map 0:v -map 0:a || true
  if [ -n "$mp4box" ]; then
    MP4Box -quiet -tmp "$data" -add "$mov" -new "$data/out-mp4box.mp4" > /dev/null 2>&1 || true
    verify "$data/out-mp4box.mp4" "$mov" -map 0:v -map 0:a || true
  fi
  rm -f "$data"/out-*

  echo "== running" >&2
  # MOV to MP4, the index first.
  cmd_ours=("$sublime" -q convert "$mov" "$data/out-ours.mp4")
  cmd_ffmpeg=(ffmpeg -v error -y -i "$mov" -c copy -movflags +faststart "$data/out-ffmpeg.mp4")
  cmd_plain=(ffmpeg -v error -y -i "$mov" -c copy "$data/out-plain.mp4")
  cmd_mp4box=()
  [ -n "$mp4box" ] && cmd_mp4box=(MP4Box -quiet -tmp "$data" -add "$mov" -new "$data/out-mp4box.mp4")
  cmd_crate=()
  alternated 5 ours ffmpeg plain mp4box
  row "mov -> mp4, index first ($(mb "$bytes") MB): throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes")" "$(cell "$timed_ffmpeg" "$bytes") (+faststart); $(cell "$timed_plain" "$bytes") (index last)" \
    "$(cell "$timed_mp4box" "$bytes")" "n/a (the mp4 crate does not read this MOV)" "$(faster "$timed_ours" "$timed_ffmpeg")"
  row "mov -> mp4: peak memory (MB)" \
    "$(memory_cell "$timed_ours")" "$(memory_cell "$timed_ffmpeg") (+faststart); $(memory_cell "$timed_plain") (index last)" \
    "$(memory_cell "$timed_mp4box")" "n/a" "$(leaner "$timed_ours" "$timed_ffmpeg")"
  rm -f "$data"/out-*

  # The same with ours writing the index last and in pieces: one pass each.
  cmd_ours=("$sublime" -q convert "$mov" "$data/out-ours.mp4" --layout end)
  cmd_pieces=("$sublime" -q convert "$mov" "$data/out-pieces.mp4" --layout fragmented)
  cmd_ffmpeg=(ffmpeg -v error -y -i "$mov" -c copy "$data/out-ffmpeg.mp4")
  cmd_ffpieces=(ffmpeg -v error -y -i "$mov" -c copy -movflags +frag_keyframe+empty_moov+default_base_moof "$data/out-ffpieces.mp4")
  alternated 5 ours pieces ffmpeg ffpieces
  row "mov -> mp4, index last: throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes")" "$(cell "$timed_ffmpeg" "$bytes")" "n/a" "n/a" "$(faster "$timed_ours" "$timed_ffmpeg")"
  row "mov -> mp4, fragmented: throughput (MB/s of input)" \
    "$(cell "$timed_pieces" "$bytes")" "$(cell "$timed_ffpieces" "$bytes")" "n/a" "n/a" "$(faster "$timed_pieces" "$timed_ffpieces")"
  row "mov -> mp4, fragmented: peak memory (MB)" \
    "$(memory_cell "$timed_pieces")" "$(memory_cell "$timed_ffpieces")" "n/a" "n/a" "$(leaner "$timed_pieces" "$timed_ffpieces")"
  rm -f "$data"/out-*

  # The audio alone.
  cmd_ours=("$sublime" -q convert "$mp4" "$data/out-ours.m4a")
  cmd_ffmpeg=(ffmpeg -v error -y -i "$mp4" -vn -c copy -movflags +faststart "$data/out-ffmpeg.m4a")
  cmd_mp4box=()
  [ -n "$mp4box" ] && cmd_mp4box=(MP4Box -quiet -tmp "$data" -add "$mp4#audio" -new "$data/out-mp4box.m4a")
  alternated 5 ours ffmpeg mp4box
  row "mp4 -> m4a, the audio alone: throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes")" "$(cell "$timed_ffmpeg" "$bytes")" "$(cell "$timed_mp4box" "$bytes")" "n/a" "$(faster "$timed_ours" "$timed_ffmpeg")"
  row "mp4 -> m4a: peak memory (MB)" \
    "$(memory_cell "$timed_ours")" "$(memory_cell "$timed_ffmpeg")" "$(memory_cell "$timed_mp4box")" "n/a" "$(leaner "$timed_ours" "$timed_ffmpeg")"
  rm -f "$data"/out-*

  # MP4 to MP4: the index moved from the end to the front.
  cmd_ours=("$sublime" -q convert "$mp4" "$data/out-ours.mp4")
  cmd_ffmpeg=(ffmpeg -v error -y -i "$mp4" -c copy -movflags +faststart "$data/out-ffmpeg.mp4")
  cmd_mp4box=()
  [ -n "$mp4box" ] && cmd_mp4box=(MP4Box -quiet -tmp "$data" -inter 500 "$mp4" -out "$data/out-mp4box.mp4")
  cmd_crate=("$bench" mp4-remux mp4-copy "$mp4" "$data/out-crate.mp4")
  alternated 5 ours ffmpeg mp4box crate
  row "mp4 -> mp4, index moved first: throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes")" "$(cell "$timed_ffmpeg" "$bytes")" "$(cell "$timed_mp4box" "$bytes")" \
    "$(cell "$timed_crate" "$bytes") (mp4: reader into writer, index last)" "$(faster "$timed_ours" "$timed_ffmpeg")"
  row "mp4 -> mp4: peak memory (MB)" \
    "$(memory_cell "$timed_ours")" "$(memory_cell "$timed_ffmpeg")" "$(memory_cell "$timed_mp4box")" \
    "$(memory_cell "$timed_crate") (mp4)" "$(leaner "$timed_ours" "$timed_ffmpeg")"
  rm -f "$data"/out-*

  # The index alone: what a demuxer reads before the first packet.
  cmd_ours=("$bench" mp4-remux ours-index "$mp4")
  cmd_ffmpeg=(ffprobe -v error -show_entries stream=codec_name,nb_frames -of csv=p=0 -o "$data/out-ffprobe.txt" "$mp4")
  cmd_crate=("$bench" mp4-remux mp4parse-index "$mp4")
  cmd_whole=("$bench" mp4-remux mp4-index "$mp4")
  bench_before_run=""
  alternated 9 ours ffmpeg crate whole
  bench_before_run=sync
  milliseconds() {
    if [ "$1" = missing ]; then echo "$tool_missing"; else awk "BEGIN{printf \"%.1f\", $(seconds_of "$1") * 1000}"; fi
  }
  row "reading the index, index at the end (ms)" "$(milliseconds "$timed_ours")" "$(milliseconds "$timed_ffmpeg") (ffprobe)" "n/a" \
    "$(milliseconds "$timed_crate") (mp4parse); $(milliseconds "$timed_whole") (mp4)" "$(faster "$timed_ours" "$timed_crate")"
  row "reading the index: peak memory (MB)" "$(memory_cell "$timed_ours")" "$(memory_cell "$timed_ffmpeg") (ffprobe)" "n/a" \
    "$(memory_cell "$timed_crate") (mp4parse); $(memory_cell "$timed_whole") (mp4)" "$(leaner "$timed_ours" "$timed_crate")"
  echo "load: $(cut -d' ' -f1-3 /proc/loadavg 2>/dev/null || sysctl -n vm.loadavg)" >&2
}
