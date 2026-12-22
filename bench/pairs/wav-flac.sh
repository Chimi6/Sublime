#!/usr/bin/env bash
# WAV <-> FLAC pair. Sourced by bench/run.sh. The inputs are real
# recordings (bench/pairs/audio-corpus.bash): `cd`, five 16-bit 44.1 kHz
# recordings end to end, and `hires`, two at 24 bits and 96 kHz. Encode is
# timed at each effort against the reference encoder at the level it
# stands beside (fast: flac -0, balanced: flac -5, max: flac -8), ffmpeg's
# FLAC encoder at the same level, and the flacenc crate (one setting, shown
# on the balanced rows). Decode is timed against flac -d, ffmpeg, and the
# claxon and symphonia crates. Each is timed twice: on one core, and on
# the performance cores, where ours uses every core and flac is given
# `-j` for as many. The commands of a row are run in turn, three rounds
# (`alternated`), and the median of each is reported. The size rows compare the streams: flac is run with
# --no-padding and --no-seektable, which ours does not write either.

table_header="| Target | Ours | flac | ffmpeg | Rust crates | Result |"
table_sep="|---|---|---|---|---|---|"
# What the line under the table says of the runs (`alternated`).
bench_runs_note="three alternated rounds (each row names its cores: the fastest one, or the performance cores)"

# shellcheck source=/dev/null
source bench/pairs/audio-corpus.bash

flac_level() {
  case "$1" in
    fast) echo 0 ;;
    balanced) echo 5 ;;
    max) echo 8 ;;
  esac
}

size_of() { wc -c < "$1" | tr -d ' '; }
percent() { awk "BEGIN{printf \"%.2f\", 100 * $1 / $2}"; }

run_pair() {
  echo "== fetching and decoding the recordings" >&2
  audio_corpus || return 1
  local audio="$data/audio"
  local threads
  threads="$(echo "${fast_set:-0}" | tr ',' '\n' | wc -l | tr -d ' ')"
  [ -n "$fast_set" ] || threads="$(nproc)"
  local shape
  for shape in cd hires; do
    gen "$audio/$shape.flac" flac --silent --force -5 -o "$audio/$shape.flac" "$audio/$shape.wav"
  done

  echo "== running" >&2
  local effort level wav bytes crate_cell
  for shape in cd hires; do
    wav="$audio/$shape.wav"
    bytes="$(size_of "$wav")"
    for effort in fast balanced max; do
      level="$(flac_level "$effort")"
      for bench_pin in core set; do
        local jobs=() where="one core" note=""
        if [ "$bench_pin" = set ]; then
          jobs=(-j "$threads"); where="the performance cores"; note=" -j $threads"
        fi
        cmd_ours=("$sublime" -q convert --effort "$effort" "$wav" "$data/out-ours.flac")
        cmd_flac=(flac --silent --force "-$level" ${jobs[@]+"${jobs[@]}"} --no-padding --no-seektable -o "$data/out-flac.flac" "$wav")
        cmd_ffmpeg=()
        have ffmpeg && cmd_ffmpeg=(ffmpeg -v error -y -i "$wav" -c:a flac -compression_level "$level" "$data/out-ffmpeg.flac")
        cmd_crate=()
        [ "$effort" = balanced ] && cmd_crate=("$bench" wav-flac flacenc "$wav" "$data/out-crate.flac")
        alternated 3 ours flac ffmpeg crate
        crate_cell="n/a (one setting: see balanced)"
        [ "$timed_crate" = missing ] || crate_cell="$(cell "$timed_crate" "$bytes") (flacenc)"
        row "wav -> flac, ${effort}, ${shape} ($(mb "$bytes") MB), ${where}: throughput (MB/s of input)" \
          "$(cell "$timed_ours" "$bytes")" "$(cell "$timed_flac" "$bytes") (-$level$note)" "$(cell "$timed_ffmpeg" "$bytes")" "$crate_cell" \
          "$(faster "$timed_ours" "$timed_flac")"
        [ "$timed_crate" = missing ] || crate_cell="$(memory_cell "$timed_crate") (flacenc)"
        row "wav -> flac, ${effort}, ${shape}, ${where}: peak memory (MB)" \
          "$(memory_cell "$timed_ours")" "$(memory_cell "$timed_flac") (-$level$note)" "$(memory_cell "$timed_ffmpeg")" "$crate_cell" \
          "$(leaner "$timed_ours" "$timed_flac")"
        rm -f "$data"/out-*.flac
      done
    done
  done

  # What each recording is compressed to, at each effort: the size of the
  # FLAC as a share of the WAV. Smaller is better; the line is flac's.
  bench_pin=set
  local name ours_size flac_size ffmpeg_cell
  for name in $(audio_names); do
    wav="$audio/$name.wav"
    bytes="$(size_of "$wav")"
    for effort in fast balanced max; do
      level="$(flac_level "$effort")"
      "$sublime" -q convert --effort "$effort" "$wav" "$data/out-ours.flac"
      flac --silent --force "-$level" --no-padding --no-seektable -o "$data/out-flac.flac" "$wav"
      ours_size="$(size_of "$data/out-ours.flac")"
      flac_size="$(size_of "$data/out-flac.flac")"
      ffmpeg_cell="$tool_missing"
      if have ffmpeg; then
        ffmpeg -v error -y -i "$wav" -c:a flac -compression_level "$level" "$data/out-ffmpeg.flac"
        ffmpeg_cell="$(percent "$(size_of "$data/out-ffmpeg.flac")" "$bytes")"
      fi
      crate_cell="n/a (one setting: see balanced)"
      if [ "$effort" = balanced ]; then
        "$bench" wav-flac flacenc "$wav" "$data/out-crate.flac"
        crate_cell="$(percent "$(size_of "$data/out-crate.flac")" "$bytes") (flacenc)"
      fi
      row "wav -> flac, ${effort}, ${name} ($(mb "$bytes") MB): size (% of the WAV)" \
        "$(percent "$ours_size" "$bytes")" "$(percent "$flac_size" "$bytes") (-$level)" "$ffmpeg_cell" "$crate_cell" \
        "$(pass "$(echo "$ours_size <= $flac_size" | bc -l)")"
      rm -f "$data"/out-*.flac
    done
  done

  local flac_file flac_bytes codec
  for shape in cd hires; do
    wav="$audio/$shape.wav"
    bytes="$(size_of "$wav")"
    flac_file="$audio/$shape.flac"
    flac_bytes="$(size_of "$flac_file")"
    codec=pcm_s16le
    [ "$shape" = hires ] && codec=pcm_s24le
    for bench_pin in core set; do
      local where="one core"
      [ "$bench_pin" = set ] && where="the performance cores"
      cmd_ours=("$sublime" -q convert "$flac_file" "$data/out-ours.wav")
      cmd_flac=(flac --silent --force --decode -o "$data/out-flac.wav" "$flac_file")
      cmd_ffmpeg=()
      have ffmpeg && cmd_ffmpeg=(ffmpeg -v error -y -i "$flac_file" -c:a "$codec" "$data/out-ffmpeg.wav")
      cmd_claxon=("$bench" wav-flac claxon "$flac_file" "$data/out-claxon.wav")
      cmd_symphonia=("$bench" wav-flac symphonia "$flac_file" "$data/out-symphonia.wav")
      alternated 3 ours flac ffmpeg claxon symphonia
      row "flac -> wav, ${shape} ($(mb "$flac_bytes") MB, $(mb "$bytes") MB of samples), ${where}: throughput (MB/s of decoded samples)" \
        "$(cell "$timed_ours" "$bytes")" "$(cell "$timed_flac" "$bytes") (-d)" "$(cell "$timed_ffmpeg" "$bytes")" \
        "$(cell "$timed_claxon" "$bytes") (claxon), $(cell "$timed_symphonia" "$bytes") (symphonia)" \
        "$(faster "$timed_ours" "$timed_flac")"
      row "flac -> wav, ${shape}, ${where}: peak memory (MB)" \
        "$(memory_cell "$timed_ours")" "$(memory_cell "$timed_flac") (-d)" "$(memory_cell "$timed_ffmpeg")" \
        "$(memory_cell "$timed_claxon") (claxon), $(memory_cell "$timed_symphonia") (symphonia)" \
        "$(leaner "$timed_ours" "$timed_flac")"
      if ! cmp -s "$data/out-ours.wav" "$data/out-flac.wav"; then
        echo "== WARNING: ours and flac -d decoded $shape to different files" >&2
      fi
      rm -f "$data"/out-*.wav
    done
  done
  # Both kinds of row are in the table: the line under it names the last.
  bench_pin=set
}
