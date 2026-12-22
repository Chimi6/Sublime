#!/usr/bin/env bash
# WAV <-> AIFF pair. Sourced by bench/run.sh. The inputs are the audio
# corpus's two long files (bench/pairs/audio-corpus.bash): `cd`, 16-bit
# 44.1 kHz stereo, and `hires`, 24-bit 96 kHz; the AIFF inputs are sox's.
# The conversion is a byte swap between two headers, so the numbers are
# mostly reading and writing. References: sox and ffmpeg, and for the
# crates hound (WAV only: it copies the WAV, without the swap) and
# symphonia reading the AIFF into hound. The commands of a row are run in
# turn, five rounds (`alternated`), and the median of each is reported.

table_header="| Target | Ours | sox | ffmpeg | Rust crates | Result |"
table_sep="|---|---|---|---|---|---|"
# What the line under the table says of the runs (`alternated`).
bench_runs_note="five alternated rounds"

# shellcheck source=/dev/null
source bench/pairs/audio-corpus.bash

run_pair() {
  echo "== fetching and decoding the recordings" >&2
  audio_corpus || return 1
  local audio="$data/audio"
  local shape
  for shape in cd hires; do
    gen "$audio/$shape.aiff" sox "$audio/$shape.wav" "$audio/$shape.aiff"
  done

  echo "== running" >&2
  local wav aiff bytes codec
  for shape in cd hires; do
    wav="$audio/$shape.wav"
    aiff="$audio/$shape.aiff"
    bytes="$(wc -c < "$wav" | tr -d ' ')"
    codec=pcm_s16
    [ "$shape" = hires ] && codec=pcm_s24

    cmd_ours=("$sublime" -q convert "$wav" "$data/out-ours.aiff")
    cmd_sox=(sox "$wav" "$data/out-sox.aiff")
    cmd_ffmpeg=()
    have ffmpeg && cmd_ffmpeg=(ffmpeg -v error -y -i "$wav" -c:a "${codec}be" "$data/out-ffmpeg.aiff")
    cmd_crate=("$bench" wav-aiff hound-copy "$wav" "$data/out-crate.wav")
    alternated 5 ours sox ffmpeg crate
    row "wav -> aiff, ${shape} ($(mb "$bytes") MB): throughput (MB/s of input)" \
      "$(cell "$timed_ours" "$bytes")" "$(cell "$timed_sox" "$bytes")" "$(cell "$timed_ffmpeg" "$bytes")" "$(cell "$timed_crate" "$bytes") (hound, wav to wav)" \
      "$(faster "$timed_ours" "$timed_sox")"
    row "wav -> aiff, ${shape}: peak memory (MB)" \
      "$(memory_cell "$timed_ours")" "$(memory_cell "$timed_sox")" "$(memory_cell "$timed_ffmpeg")" "$(memory_cell "$timed_crate") (hound, wav to wav)" \
      "$(leaner "$timed_ours" "$timed_sox")"
    rm -f "$data"/out-*

    cmd_ours=("$sublime" -q convert "$aiff" "$data/out-ours.wav")
    cmd_sox=(sox "$aiff" "$data/out-sox.wav")
    cmd_ffmpeg=()
    have ffmpeg && cmd_ffmpeg=(ffmpeg -v error -y -i "$aiff" -c:a "${codec}le" "$data/out-ffmpeg.wav")
    cmd_crate=("$bench" wav-aiff symphonia "$aiff" "$data/out-crate.wav")
    alternated 5 ours sox ffmpeg crate
    row "aiff -> wav, ${shape} ($(mb "$bytes") MB): throughput (MB/s of input)" \
      "$(cell "$timed_ours" "$bytes")" "$(cell "$timed_sox" "$bytes")" "$(cell "$timed_ffmpeg" "$bytes")" "$(cell "$timed_crate" "$bytes") (symphonia + hound)" \
      "$(faster "$timed_ours" "$timed_sox")"
    row "aiff -> wav, ${shape}: peak memory (MB)" \
      "$(memory_cell "$timed_ours")" "$(memory_cell "$timed_sox")" "$(memory_cell "$timed_ffmpeg")" "$(memory_cell "$timed_crate") (symphonia + hound)" \
      "$(leaner "$timed_ours" "$timed_sox")"
    rm -f "$data"/out-*
  done
}
