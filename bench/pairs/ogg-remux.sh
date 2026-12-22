#!/usr/bin/env bash
# Ogg remuxing: Opus and FLAC packets moved between Ogg (`.opus`,
# `.ogg`, `.oga`), Matroska audio (`.mka`) and FLAC files without
# decoding. Sourced by bench/run.sh. Ours beside ffmpeg (`-c copy`),
# the `ogg` crate (PacketReader to PacketWriter, compiled into the bench
# binary: bench/src/pairs/media.rs) where both ends are Ogg, and
# MKVToolNix (mkvmerge, mkvextract) where one end is Matroska; the gate
# of a row is the faster of the references that ran. `flac --ogg` and
# `flac -d` decode and encode again, which is another job, and are not
# run.
#
# The commands of a row are run in turn, five rounds, and the median
# of each is reported (`alternated`): the machine is shared, and a
# disturbance then falls on every command alike. Everything is a copy
# on one thread, so the pair is pinned to one core (the default).
#
#   bench/run.sh ogg-remux                    the timed rows
#   bench/run.sh ogg-remux 1000000            a tenth of the length, to try the script
#   SUBLIME_BENCH_CHECK=1 bench/run.sh ogg-remux
#                                             no timing: each direction's output
#                                             put to ffmpeg, opusinfo, ogginfo, flac -t, mkvmerge

# shellcheck source=/dev/null
source bench/pairs/audio-corpus.bash
# shellcheck source=/dev/null
source bench/pairs/media-inputs.bash

table_header="| Target | Ours | Reference 1 | Reference 2 | Result |"
table_sep="|---|---|---|---|---|"
bench_runs_note="five alternated rounds"
if [ -n "${SUBLIME_BENCH_CHECK:-}" ]; then
  table_header="| Direction | Check | Result | Seen |"
  table_sep="|---|---|---|---|"
  bench_runs_note="none: checks only"
fi

copy=(ffmpeg -hide_banner -loglevel error -y)

ogg_inputs() {
  local media="$data/media"
  mkdir -p "$media"
  # The lengths that give about 300 MB of each; a smaller `rows`
  # shortens them alike. The cut is ten minutes, from ten minutes in,
  # or a quarter of a shorter file.
  podcast_minutes="$(( 620 * rows / 10000000 ))"
  album_minutes="$(( 89 * rows / 10000000 ))"
  [ "$podcast_minutes" -ge 1 ] || podcast_minutes=1
  [ "$album_minutes" -ge 1 ] || album_minutes=1
  cut_start=600
  [ "$podcast_minutes" -ge 20 ] || cut_start="$(( podcast_minutes * 15 ))"
  cut_end="$(( cut_start * 2 ))"
  echo "== making the inputs" >&2
  gen "$media/podcast.opus" media_opus "$podcast_minutes" "$media/podcast.opus"
  gen "$media/podcast.ogg" cp "$media/podcast.opus" "$media/podcast.ogg"
  gen "$media/podcast.mka" "${copy[@]}" -i "$media/podcast.opus" -c copy "$media/podcast.mka"
  gen "$media/album.flac" media_flac "$album_minutes" "$media/album.flac"
  gen "$media/album.oga" "${copy[@]}" -i "$media/album.flac" -c copy -f ogg "$media/album.oga"
  opus="$media/podcast.opus"
  ogg="$media/podcast.ogg"
  mka="$media/podcast.mka"
  flac="$media/album.flac"
  oga="$media/album.oga"
}

run_pair() {
  ogg_inputs
  if [ -n "${SUBLIME_BENCH_CHECK:-}" ]; then check_pair; return; fi
  local bytes
  echo "== running" >&2
  load_line "before"

  # opus -> ogg, ogg -> opus, opus -> opus: one Ogg Opus stream written
  # again. The three differ in the names only; each is a path of its own.
  local from to input
  for from in opus ogg; do
    for to in ogg opus; do
      [ "$from" = ogg ] && [ "$to" = ogg ] && continue
      input="$opus"
      [ "$from" = ogg ] && input="$ogg"
      bytes="$(size_of "$input")"
      media_warm "$input"
      cmd_ours=("$sublime" convert -q "$input" "$data/out-ours.$to")
      set_command ffmpeg "${copy[@]}" -i "$input" -c copy "$data/out-ffmpeg.$to"
      cmd_ogg_crate=("$bench" ogg-remux ogg-remux "$input" "$data/out-ogg_crate.$to")
      alternated 5 ours ffmpeg ogg_crate
      standard_rows "$from -> $to" "opus podcast" "$bytes" ffmpeg ogg_crate
      size_row "$from -> $to, opus podcast" "$bytes" "$to" ffmpeg ogg_crate
      rm -f "$data"/out-*
    done
  done

  # Without the tags.
  bytes="$(size_of "$opus")"
  media_warm "$opus"
  cmd_ours=("$sublime" convert -q --strip-metadata "$opus" "$data/out-ours.opus")
  set_command ffmpeg "${copy[@]}" -i "$opus" -map_metadata -1 -c copy "$data/out-ffmpeg.opus"
  alternated 5 ours ffmpeg
  row "[extra] opus -> opus, opus podcast ($(mb "$bytes") MB), \`--strip-metadata\`: throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes")" "$(labelled "$(cell "$timed_ffmpeg" "$bytes")" "ffmpeg -map_metadata -1")" "n/a" "n/a"
  row "[extra] opus -> opus, opus podcast, \`--strip-metadata\`: peak memory (MB)" \
    "$(memory_cell "$timed_ours")" "$(labelled "$(memory_cell "$timed_ffmpeg")" "ffmpeg -map_metadata -1")" "n/a" "n/a"
  rm -f "$data"/out-*

  # A cut to the sample: ours reads from the start and discards, ffmpeg
  # goes to the place by bisection and starts at a page.
  cmd_ours=("$sublime" convert -q --start "$cut_start" --end "$cut_end" "$opus" "$data/out-ours.opus")
  set_command ffmpeg "${copy[@]}" -ss "$cut_start" -to "$cut_end" -i "$opus" -c copy "$data/out-ffmpeg.opus"
  alternated 5 ours ffmpeg
  row "[extra] opus -> opus, ${cut_start} s to ${cut_end} s of the opus podcast ($(mb "$bytes") MB) (\`--start ${cut_start} --end ${cut_end}\`): throughput (MB/s of the whole input)" \
    "$(cell "$timed_ours" "$bytes")" "$(labelled "$(cell "$timed_ffmpeg" "$bytes")" "ffmpeg -ss -to")" "n/a" "n/a"
  row "[extra] opus -> opus, ${cut_start} s to ${cut_end} s of the opus podcast: peak memory (MB)" \
    "$(memory_cell "$timed_ours")" "$(labelled "$(memory_cell "$timed_ffmpeg")" "ffmpeg -ss -to")" "n/a" "n/a"
  rm -f "$data"/out-*

  # opus -> mkv (Matroska audio) and back.
  cmd_ours=("$sublime" convert -q "$opus" "$data/out-ours.mka")
  set_command ffmpeg "${copy[@]}" -i "$opus" -c copy "$data/out-ffmpeg.mka"
  set_command mkvmerge mkvmerge -q -o "$data/out-mkvmerge.mka" "$opus"
  alternated 5 ours ffmpeg mkvmerge
  standard_rows "opus -> mkv (\`.mka\`)" "opus podcast" "$bytes" ffmpeg mkvmerge
  size_row "opus -> mkv, opus podcast" "$bytes" mka ffmpeg mkvmerge
  rm -f "$data"/out-*

  bytes="$(size_of "$mka")"
  media_warm "$mka"
  cmd_ours=("$sublime" convert -q "$mka" "$data/out-ours.opus")
  set_command ffmpeg "${copy[@]}" -i "$mka" -c copy "$data/out-ffmpeg.opus"
  set_command mkvextract mkvextract -q "$mka" tracks "0:$data/out-mkvextract.opus"
  alternated 5 ours ffmpeg mkvextract
  standard_rows "mkv (\`.mka\`) -> opus" "opus podcast" "$bytes" ffmpeg mkvextract
  size_row "mkv -> opus, opus podcast" "$bytes" opus ffmpeg mkvextract
  rm -f "$data"/out-*

  # flac -> ogg (Ogg FLAC) and back, and Ogg FLAC written again.
  bytes="$(size_of "$flac")"
  media_warm "$flac"
  cmd_ours=("$sublime" convert -q "$flac" "$data/out-ours.oga")
  set_command ffmpeg "${copy[@]}" -i "$flac" -c copy -f ogg "$data/out-ffmpeg.oga"
  alternated 5 ours ffmpeg
  standard_rows "flac -> ogg (\`.oga\`)" "flac album" "$bytes" ffmpeg none
  size_row "flac -> ogg, flac album" "$bytes" oga ffmpeg none
  rm -f "$data"/out-*

  bytes="$(size_of "$oga")"
  media_warm "$oga"
  cmd_ours=("$sublime" convert -q "$oga" "$data/out-ours.flac")
  set_command ffmpeg "${copy[@]}" -i "$oga" -c copy -f flac "$data/out-ffmpeg.flac"
  alternated 5 ours ffmpeg
  standard_rows "ogg (\`.oga\`) -> flac" "flac album" "$bytes" ffmpeg none
  size_row "ogg -> flac, flac album" "$bytes" flac ffmpeg none
  rm -f "$data"/out-*

  cmd_ours=("$sublime" convert -q "$oga" "$data/out-ours.oga")
  set_command ffmpeg "${copy[@]}" -i "$oga" -c copy -f ogg "$data/out-ffmpeg.oga"
  cmd_ogg_crate=("$bench" ogg-remux ogg-remux "$oga" "$data/out-ogg_crate.oga")
  alternated 5 ours ffmpeg ogg_crate
  standard_rows "ogg -> ogg (\`.oga\`)" "flac album" "$bytes" ffmpeg ogg_crate
  size_row "ogg -> ogg, flac album" "$bytes" oga ffmpeg ogg_crate
  rm -f "$data"/out-*
  load_line "after"
}

# The checks. Sound decodes fast, so every output is decoded whole.
check_pair() {
  local out="$data/out-check" wanted from to input span bytes_wanted
  load_line "before the checks"
  wanted="$(stream_hashes "$opus")"

  for from in opus ogg; do
    for to in ogg opus; do
      [ "$from" = ogg ] && [ "$to" = ogg ] && continue
      input="$opus"
      [ "$from" = ogg ] && input="$ogg"
      "$sublime" convert -q "$input" "$out.$to"
      check_hashes "$from -> $to, opus podcast" "the input's" "$wanted" "$(stream_hashes "$out.$to")"
      check_ogg "$from -> $to, opus podcast" "$out.$to" opusinfo
      check_ogg "$from -> $to, opus podcast" "$out.$to" ogginfo
      check_decodes "$from -> $to, opus podcast" "$out.$to" "the whole output"
      rm -f "$out"*
    done
  done

  "$sublime" convert -q --strip-metadata "$opus" "$out.opus"
  check_hashes "opus -> opus, \`--strip-metadata\`" "the input's" "$wanted" "$(stream_hashes "$out.opus")"
  check_ogg "opus -> opus, \`--strip-metadata\`" "$out.opus" opusinfo
  check_row "opus -> opus, \`--strip-metadata\`" "no tag of the input is left (ffprobe format_tags and stream_tags)" \
    "$([ -z "$(media_tags "$out.opus")" ] && echo 1 || echo 0)" \
    "input: $(media_tags "$opus"); output: $(media_tags "$out.opus")"
  rm -f "$out"*

  # The cut, to the sample: decoded to one channel of 16 bits, it is
  # two bytes a sample at 48 kHz.
  span="$(( cut_end - cut_start ))"
  bytes_wanted="$(( span * 48000 * 2 ))"
  "$sublime" convert -q --start "$cut_start" --end "$cut_end" "$opus" "$out.opus"
  "${copy[@]}" -ss "$cut_start" -to "$cut_end" -i "$opus" -c copy "$out-ffmpeg.opus"
  local ours_bytes ffmpeg_bytes
  ours_bytes="$(ffmpeg -v error -i "$out.opus" -f s16le -ac 1 - | wc -c | tr -d ' ')" || true
  ffmpeg_bytes="$(ffmpeg -v error -i "$out-ffmpeg.opus" -f s16le -ac 1 - | wc -c | tr -d ' ')" || true
  check_row "opus -> opus, ${cut_start} s to ${cut_end} s" "decodes to exactly $(( span * 48000 )) samples" \
    "$([ "$ours_bytes" = "$bytes_wanted" ] && echo 1 || echo 0)" \
    "ours $(( ours_bytes / 2 )) samples; ffmpeg's cut (\`-ss -to -c copy\`) $(( ffmpeg_bytes / 2 )) samples"
  check_ogg "opus -> opus, ${cut_start} s to ${cut_end} s" "$out.opus" opusinfo
  check_decodes "opus -> opus, ${cut_start} s to ${cut_end} s" "$out.opus" "the whole cut"
  rm -f "$out"*

  "$sublime" convert -q "$opus" "$out.mka"
  check_hashes "opus -> mkv, opus podcast" "the input's" "$wanted" "$(stream_hashes "$out.mka")"
  check_matroska "opus -> mkv, opus podcast" "$out.mka"
  check_decodes "opus -> mkv, opus podcast" "$out.mka" "the whole output"
  rm -f "$out"*

  "$sublime" convert -q "$mka" "$out.opus"
  check_hashes "mkv -> opus, opus podcast" "the input's" "$(stream_hashes "$mka")" "$(stream_hashes "$out.opus")"
  check_ogg "mkv -> opus, opus podcast" "$out.opus" opusinfo
  check_decodes "mkv -> opus, opus podcast" "$out.opus" "the whole output"
  rm -f "$out"*

  wanted="$(stream_hashes "$flac")"
  "$sublime" convert -q "$flac" "$out.oga"
  check_hashes "flac -> ogg, flac album" "the input's" "$wanted" "$(stream_hashes "$out.oga")"
  check_ogg "flac -> ogg, flac album" "$out.oga" ogginfo
  check_decodes "flac -> ogg, flac album" "$out.oga" "the whole output"
  check_flac "flac -> ogg, flac album" "$out.oga" --ogg
  rm -f "$out"*

  "$sublime" convert -q "$oga" "$out.flac"
  check_hashes "ogg -> flac, flac album" "the input's" "$(stream_hashes "$oga")" "$(stream_hashes "$out.flac")"
  check_decodes "ogg -> flac, flac album" "$out.flac" "the whole output"
  check_flac "ogg -> flac, flac album" "$out.flac"
  rm -f "$out"*

  "$sublime" convert -q "$oga" "$out.oga"
  check_hashes "ogg -> ogg, flac album" "the input's" "$(stream_hashes "$oga")" "$(stream_hashes "$out.oga")"
  check_ogg "ogg -> ogg, flac album" "$out.oga" ogginfo
  check_decodes "ogg -> ogg, flac album" "$out.oga" "the whole output"
  check_flac "ogg -> ogg, flac album" "$out.oga" --ogg
  rm -f "$out"*
  load_line "after the checks"
}

# media_tags <file> : the tags ffprobe finds, other than the encoder's
# name, on one line.
media_tags() {
  ffprobe -v error -show_entries format_tags:stream_tags -of default=nw=1 "$1" \
    | grep -viE '^TAG:(encoder|vendor)' | paste -sd' ' - || true
}

# check_flac <direction> <file> [--ogg] : `flac -t` decodes it and
# checks the frames (and the MD5, where the stream description has one).
check_flac() {
  local said
  if ! have flac; then check_row "$1" "flac -t passes" 0 "$tool_missing"; return; fi
  if said="$(flac --test --silent ${3:+"$3"} "$2" 2>&1)" && [ -z "$said" ]; then
    check_row "$1" "flac -t passes" 1 "nothing printed"
  else
    check_row "$1" "flac -t passes" 0 "$(echo "$said" | grep -v '^$' | head -n 2 | paste -sd' ' - | tr '|' '/')"
  fi
}
