#!/usr/bin/env bash
# Matroska and WebM remuxing (and MPEG-TS into Matroska): streams copied
# from one container to another without decoding. Sourced by
# bench/run.sh. Ours beside ffmpeg (`-map 0 -c copy`) and MKVToolNix
# (mkvmerge, mkvextract), each spawned and timed the same way; the gate
# of a row is the faster of the two. The Rust crates that read Matroska
# or a transport stream (matroska-demuxer, webm-iterable, mpeg2ts:
# bench/src/pairs/media.rs) do not remux, so they are extra rows, each
# saying what it does.
#
# The commands of a row are run in turn, five rounds, and the median
# of each is reported (`alternated`): the machine is shared, and a
# disturbance then falls on every command alike. Everything is a copy
# on one thread, so the pair is pinned to one core (the default).
#
#   bench/run.sh mkv-remux                    the timed rows
#   bench/run.sh mkv-remux 1000000            a tenth of the length, to try the script
#   SUBLIME_BENCH_CHECK=1 bench/run.sh mkv-remux
#                                             no timing: each direction's output
#                                             put to ffmpeg, mkvmerge, mkvinfo, opusinfo

# shellcheck source=/dev/null
source bench/pairs/audio-corpus.bash
# shellcheck source=/dev/null
source bench/pairs/media-inputs.bash

table_header="| Target | Ours | Reference 1 | Reference 2 | Result |"
table_sep="|---|---|---|---|---|"
bench_runs_note="five alternated rounds (one extra row on the performance cores, named in it)"
if [ -n "${SUBLIME_BENCH_CHECK:-}" ]; then
  table_header="| Direction | Check | Result | Seen |"
  table_sep="|---|---|---|---|"
  bench_runs_note="none: checks only"
fi

copy=(ffmpeg -hide_banner -loglevel error -y)

mkv_inputs() {
  local media="$data/media"
  mkdir -p "$media"
  # The lengths that give about 1 GB of each film and 500 MB of
  # transport stream; a smaller `rows` shortens them all alike.
  film_seconds="$(( 1210 * rows / 10000000 ))"
  web_seconds="$(( 900 * rows / 10000000 ))"
  ts_seconds="$(( 570 * rows / 10000000 ))"
  cut_start="$(( film_seconds * 60 / 121 ))"
  cut_end="$(( film_seconds * 120 / 121 ))"
  echo "== making the inputs" >&2
  gen "$media/film-h264.mkv" media_h264 "$film_seconds" "$media/film-h264.mkv"
  gen "$media/film-vp9.webm" media_vp9 "$web_seconds" "$media/film-vp9.webm"
  gen "$media/film-vp9.mkv" "${copy[@]}" -i "$media/film-vp9.webm" -map 0 -c copy "$media/film-vp9.mkv"
  gen "$media/film-h264.ts" "${copy[@]}" -i "$media/film-h264.mkv" -map 0 -c copy -t "$ts_seconds" -f mpegts "$media/film-h264.ts"
  h264="$media/film-h264.mkv"
  vp9_webm="$media/film-vp9.webm"
  vp9_mkv="$media/film-vp9.mkv"
  ts="$media/film-h264.ts"
}

run_pair() {
  mkv_inputs
  if [ -n "${SUBLIME_BENCH_CHECK:-}" ]; then check_pair; return; fi
  local bytes ours_size
  echo "== running" >&2
  load_line "before"

  # mkv -> mkv: the file written again with a fresh index.
  bytes="$(size_of "$h264")"
  media_warm "$h264"
  cmd_ours=("$sublime" convert -q "$h264" "$data/out-ours.mkv")
  set_command ffmpeg "${copy[@]}" -i "$h264" -map 0 -c copy "$data/out-ffmpeg.mkv"
  set_command mkvmerge mkvmerge -q -o "$data/out-mkvmerge.mkv" "$h264"
  cmd_pipe=(bash -c '"$0" convert -q "$1" - --to mkv | cat > "$2"' "$sublime" "$h264" "$data/out-pipe.mkv")
  cmd_demuxer=("$bench" mkv-remux mkv-demux "$h264")
  cmd_elements=("$bench" mkv-remux webm-tags "$h264")
  cmd_rewrite=("$bench" mkv-remux webm-rewrite "$h264" "$data/out-rewrite.mkv")
  alternated 5 ours ffmpeg mkvmerge pipe demuxer elements rewrite
  standard_rows "mkv -> mkv" "h264+aac" "$bytes" ffmpeg mkvmerge
  row "[extra] mkv -> mkv, h264+aac ($(mb "$bytes") MB), ours into a pipe (\`- --to mkv | cat > file\`): throughput (MB/s of input)" \
    "$(cell "$timed_pipe" "$bytes")" "$(labelled "$(cell "$timed_ffmpeg" "$bytes")" "ffmpeg, to a file")" \
    "$(labelled "$(cell "$timed_mkvmerge" "$bytes")" "mkvmerge, to a file")" "n/a"
  row "[extra] mkv -> mkv, h264+aac, ours into a pipe: peak memory (MB)" \
    "$(memory_cell "$timed_pipe")" "$(labelled "$(memory_cell "$timed_ffmpeg")" "ffmpeg, to a file")" \
    "$(labelled "$(memory_cell "$timed_mkvmerge")" "mkvmerge, to a file")" "n/a"
  row "[extra] mkv, h264+aac ($(mb "$bytes") MB), the Rust crates beside our remux: throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes") (remux)" "$(cell "$timed_demuxer" "$bytes") (matroska-demuxer, demux only)" \
    "$(cell "$timed_elements" "$bytes") (webm-iterable, elements read only), $(cell "$timed_rewrite" "$bytes") (webm-iterable, elements written back: not a remux)" "n/a"
  row "[extra] mkv, h264+aac, the Rust crates beside our remux: peak memory (MB)" \
    "$(memory_cell "$timed_ours") (remux)" "$(memory_cell "$timed_demuxer") (matroska-demuxer, demux only)" \
    "$(memory_cell "$timed_elements") (webm-iterable, elements read only), $(memory_cell "$timed_rewrite") (webm-iterable, elements written back: not a remux)" "n/a"
  size_row "mkv -> mkv, h264+aac" "$bytes" mkv ffmpeg mkvmerge
  rm -f "$data"/out-*

  # The same three on the performance cores: ffmpeg reads, writes and
  # schedules on threads of its own, which one core makes take turns.
  bench_pin=set
  alternated 5 ours ffmpeg mkvmerge
  row "[extra] mkv -> mkv, h264+aac ($(mb "$bytes") MB), the performance cores: throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes")" "$(labelled "$(cell "$timed_ffmpeg" "$bytes")" ffmpeg)" \
    "$(labelled "$(cell "$timed_mkvmerge" "$bytes")" mkvmerge)" "n/a"
  bench_pin=core
  rm -f "$data"/out-*

  # webm -> mkv.
  bytes="$(size_of "$vp9_webm")"
  media_warm "$vp9_webm"
  cmd_ours=("$sublime" convert -q "$vp9_webm" "$data/out-ours.mkv")
  set_command ffmpeg "${copy[@]}" -i "$vp9_webm" -map 0 -c copy "$data/out-ffmpeg.mkv"
  set_command mkvmerge mkvmerge -q -o "$data/out-mkvmerge.mkv" "$vp9_webm"
  cmd_demuxer=("$bench" mkv-remux mkv-demux "$vp9_webm")
  cmd_elements=("$bench" mkv-remux webm-tags "$vp9_webm")
  cmd_rewrite=("$bench" mkv-remux webm-rewrite "$vp9_webm" "$data/out-rewrite.webm")
  alternated 5 ours ffmpeg mkvmerge demuxer elements rewrite
  standard_rows "webm -> mkv" "vp9+opus" "$bytes" ffmpeg mkvmerge
  row "[extra] webm, vp9+opus ($(mb "$bytes") MB), the Rust crates beside our remux: throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes") (remux)" "$(cell "$timed_demuxer" "$bytes") (matroska-demuxer, demux only)" \
    "$(cell "$timed_elements" "$bytes") (webm-iterable, elements read only), $(cell "$timed_rewrite" "$bytes") (webm-iterable, elements written back: not a remux)" "n/a"
  row "[extra] webm, vp9+opus, the Rust crates beside our remux: peak memory (MB)" \
    "$(memory_cell "$timed_ours") (remux)" "$(memory_cell "$timed_demuxer") (matroska-demuxer, demux only)" \
    "$(memory_cell "$timed_elements") (webm-iterable, elements read only), $(memory_cell "$timed_rewrite") (webm-iterable, elements written back: not a remux)" "n/a"
  size_row "webm -> mkv, vp9+opus" "$bytes" mkv ffmpeg mkvmerge
  rm -f "$data"/out-*

  # mkv -> webm.
  bytes="$(size_of "$vp9_mkv")"
  media_warm "$vp9_mkv"
  cmd_ours=("$sublime" convert -q "$vp9_mkv" "$data/out-ours.webm")
  set_command ffmpeg "${copy[@]}" -i "$vp9_mkv" -map 0 -c copy "$data/out-ffmpeg.webm"
  set_command mkvmerge mkvmerge -q --webm -o "$data/out-mkvmerge.webm" "$vp9_mkv"
  alternated 5 ours ffmpeg mkvmerge
  standard_rows "mkv -> webm" "vp9+opus" "$bytes" ffmpeg mkvmerge
  size_row "mkv -> webm, vp9+opus" "$bytes" webm ffmpeg mkvmerge
  rm -f "$data"/out-*

  # webm -> opus: the sound alone, as an Ogg Opus file.
  bytes="$(size_of "$vp9_webm")"
  media_warm "$vp9_webm"
  cmd_ours=("$sublime" convert -q --track audio "$vp9_webm" "$data/out-ours.opus")
  set_command ffmpeg "${copy[@]}" -i "$vp9_webm" -vn -c copy "$data/out-ffmpeg.opus"
  set_command mkvextract mkvextract -q "$vp9_webm" tracks "1:$data/out-mkvextract.opus"
  alternated 5 ours ffmpeg mkvextract
  standard_rows "webm -> opus (\`--track audio\`)" "vp9+opus" "$bytes" ffmpeg mkvextract
  size_row "webm -> opus, vp9+opus" "$bytes" opus ffmpeg mkvextract
  rm -f "$data"/out-*

  # ts -> mkv.
  bytes="$(size_of "$ts")"
  media_warm "$ts"
  cmd_ours=("$sublime" convert -q "$ts" "$data/out-ours.mkv")
  set_command ffmpeg "${copy[@]}" -i "$ts" -map 0 -c copy "$data/out-ffmpeg.mkv"
  set_command mkvmerge mkvmerge -q -o "$data/out-mkvmerge.mkv" "$ts"
  cmd_pes=("$bench" mkv-remux ts-pes "$ts")
  alternated 5 ours ffmpeg mkvmerge pes
  standard_rows "ts -> mkv" "h264+aac" "$bytes" ffmpeg mkvmerge
  row "[extra] ts, h264+aac ($(mb "$bytes") MB), the Rust crate beside our remux: throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes") (remux)" "$(cell "$timed_pes" "$bytes") (mpeg2ts, PES packets read only)" "n/a" "n/a"
  row "[extra] ts, h264+aac, the Rust crate beside our remux: peak memory (MB)" \
    "$(memory_cell "$timed_ours") (remux)" "$(memory_cell "$timed_pes") (mpeg2ts, PES packets read only)" "n/a" "n/a"
  size_row "ts -> mkv, h264+aac" "$bytes" mkv ffmpeg mkvmerge
  rm -f "$data"/out-*

  # A cut: ours reads from the start and discards, ffmpeg and mkvmerge
  # go to the place by the index.
  bytes="$(size_of "$h264")"
  media_warm "$h264"
  cmd_ours=("$sublime" convert -q --start "$cut_start" --end "$cut_end" "$h264" "$data/out-ours.mkv")
  set_command ffmpeg "${copy[@]}" -ss "$cut_start" -to "$cut_end" -i "$h264" -map 0 -c copy "$data/out-ffmpeg.mkv"
  set_command mkvmerge mkvmerge -q -o "$data/out-mkvmerge.mkv" --split "parts:${cut_start}s-${cut_end}s" "$h264"
  alternated 5 ours ffmpeg mkvmerge
  row "[extra] mkv -> mkv, ${cut_start} s to ${cut_end} s of h264+aac ($(mb "$bytes") MB) (\`--start ${cut_start} --end ${cut_end}\`): throughput (MB/s of the whole input)" \
    "$(cell "$timed_ours" "$bytes")" "$(labelled "$(cell "$timed_ffmpeg" "$bytes")" "ffmpeg -ss -to")" \
    "$(labelled "$(cell "$timed_mkvmerge" "$bytes")" "mkvmerge --split parts:")" "n/a"
  row "[extra] mkv -> mkv, ${cut_start} s to ${cut_end} s of h264+aac: peak memory (MB)" \
    "$(memory_cell "$timed_ours")" "$(labelled "$(memory_cell "$timed_ffmpeg")" "ffmpeg -ss -to")" \
    "$(labelled "$(memory_cell "$timed_mkvmerge")" "mkvmerge --split parts:")" "n/a"
  size_row "mkv -> mkv, ${cut_start} s to ${cut_end} s of h264+aac" "$bytes" mkv ffmpeg mkvmerge
  rm -f "$data"/out-*
  load_line "after"
}

# The checks. A whole film is not decoded (a gigabyte of video is
# minutes of decoding for each of six files): each direction's first 60
# seconds are cut by the same converter and that is decoded; the sound
# alone is decoded whole. The stream MD5s are of the whole files.
check_pair() {
  local out="$data/out-check" wanted got minute
  minute="$(( film_seconds < 60 ? film_seconds : 60 ))"
  load_line "before the checks"

  "$sublime" convert -q "$h264" "$out.mkv"
  wanted="$(stream_hashes "$h264")"
  check_hashes "mkv -> mkv, h264+aac" "the input's" "$wanted" "$(stream_hashes "$out.mkv")"
  check_matroska "mkv -> mkv, h264+aac" "$out.mkv"
  "$sublime" convert -q --end "$minute" "$h264" "$out-minute.mkv"
  check_decodes "mkv -> mkv, h264+aac" "$out-minute.mkv" "the first $minute s (\`--end $minute\`)"
  bash -c '"$0" convert -q "$1" - --to mkv | cat > "$2"' "$sublime" "$h264" "$out-pipe.mkv"
  check_hashes "mkv -> mkv into a pipe, h264+aac" "the input's" "$wanted" "$(stream_hashes "$out-pipe.mkv")"
  check_matroska "mkv -> mkv into a pipe, h264+aac" "$out-pipe.mkv"
  rm -f "$out"*

  "$sublime" convert -q "$vp9_webm" "$out.mkv"
  wanted="$(stream_hashes "$vp9_webm")"
  check_hashes "webm -> mkv, vp9+opus" "the input's" "$wanted" "$(stream_hashes "$out.mkv")"
  check_matroska "webm -> mkv, vp9+opus" "$out.mkv"
  "$sublime" convert -q --end "$minute" "$vp9_webm" "$out-minute.mkv"
  check_decodes "webm -> mkv, vp9+opus" "$out-minute.mkv" "the first $minute s (\`--end $minute\`)"
  rm -f "$out"*

  "$sublime" convert -q "$vp9_mkv" "$out.webm"
  check_hashes "mkv -> webm, vp9+opus" "the input's" "$(stream_hashes "$vp9_mkv")" "$(stream_hashes "$out.webm")"
  check_matroska "mkv -> webm, vp9+opus" "$out.webm"
  "$sublime" convert -q --end "$minute" "$vp9_mkv" "$out-minute.webm"
  check_decodes "mkv -> webm, vp9+opus" "$out-minute.webm" "the first $minute s (\`--end $minute\`)"
  rm -f "$out"*

  "$sublime" convert -q --track audio "$vp9_webm" "$out.opus"
  check_hashes "webm -> opus, vp9+opus" "the input's sound (\`-map 0:a\`)" "$(stream_hashes "$vp9_webm" -map 0:a)" "$(stream_hashes "$out.opus")"
  check_ogg "webm -> opus, vp9+opus" "$out.opus" opusinfo
  check_decodes "webm -> opus, vp9+opus" "$out.opus" "the whole output"
  rm -f "$out"*

  # A transport stream's packets are not Matroska's (start codes against
  # lengths, ADTS headers against none), so the hashes wanted are those
  # of ffmpeg's own ts -> mkv.
  "$sublime" convert -q "$ts" "$out.mkv"
  "${copy[@]}" -i "$ts" -map 0 -c copy "$out-ffmpeg.mkv"
  check_hashes "ts -> mkv, h264+aac" "those of ffmpeg's ts -> mkv" "$(stream_hashes "$out-ffmpeg.mkv")" "$(stream_hashes "$out.mkv")"
  check_hashes "ts -> mkv, h264+aac" "those of ffmpeg's ts -> mkv, sound only (\`-map 0:a\`)" "$(stream_hashes "$out-ffmpeg.mkv" -map 0:a)" "$(stream_hashes "$out.mkv" -map 0:a)"
  if have mkvmerge; then
    mkvmerge -q -o "$out-mkvmerge.mkv" "$ts" || true
    check_hashes "ts -> mkv, h264+aac" "those of mkvmerge's ts -> mkv" "$(stream_hashes "$out-mkvmerge.mkv")" "$(stream_hashes "$out.mkv")"
  fi
  check_matroska "ts -> mkv, h264+aac" "$out.mkv"
  "$sublime" convert -q --end "$minute" "$ts" "$out-minute.mkv"
  check_decodes "ts -> mkv, h264+aac" "$out-minute.mkv" "the first $minute s (\`--end $minute\`)"
  rm -f "$out"*

  # The cut: what it holds, beside what ffmpeg's cut holds.
  "$sublime" convert -q --start "$cut_start" --end "$cut_end" "$h264" "$out.mkv"
  "${copy[@]}" -ss "$cut_start" -to "$cut_end" -i "$h264" -map 0 -c copy "$out-ffmpeg.mkv"
  check_matroska "mkv -> mkv, ${cut_start} s to ${cut_end} s" "$out.mkv"
  check_decodes "mkv -> mkv, ${cut_start} s to ${cut_end} s" "$out.mkv" "the whole cut"
  check_row "mkv -> mkv, ${cut_start} s to ${cut_end} s" "length and packets, beside ffmpeg's cut (recorded, not a line)" 1 \
    "ours $(media_counts "$out.mkv"); ffmpeg $(media_counts "$out-ffmpeg.mkv")"
  rm -f "$out"*
  load_line "after the checks"
}
