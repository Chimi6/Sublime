#!/usr/bin/env bash
# WAV <-> MP3: quality for size, speed and memory against LAME, and the
# decoder against lame, ffmpeg, mpg123 and the minimp3 and symphonia
# crates. Run by hand from the repository root:
#
#   bash bench/pairs/wav-mp3.bash <recordings> <sublime> <sublime-bench> [scratch]
#
# <recordings> holds the corpus's WAVs (bench/pairs/audio-corpus.bash makes
# them in bench/data/audio); those at 48 kHz or less are used, since MP3
# holds no more and neither encoder is asked to resample. Prints the
# tables of DOCS/benchmarks/wav-mp3.md and mp3-wav.md as Markdown.
#
# Quality: each recording is encoded by both encoders at each setting,
# decoded by `lame --decode` (which cuts the padding, so the result lines
# up with the original sample for sample), and scored against the original
# by `sublime-bench wav-mp3 score` (see bench/src/pairs/wav_mp3.rs for what
# the score is and is not). Six jobs at a time.
#
# Speed: three rounds, the encoders in turn within each round, the median
# of each; on one core (taskset) and, for ours, on every core. Memory is
# the peak resident size of the last round.
set -u
recordings="$1"
sublime="$2"
bench="$3"
scratch="${4:-${TMPDIR:-/tmp}/wav-mp3-$$}"
mkdir -p "$scratch"
core="${BENCH_CORE:-2}"

names=()
for wav in "$recordings"/*.wav; do
  [ "$(soxi -r "$wav")" -le 48000 ] && names+=("$(basename "$wav" .wav)")
done

# one <name> <encoder> <label> <options...>: "name encoder label kbps nmr disturbed snr segsnr"
one() {
  local name="$1" encoder="$2" label="$3"
  shift 3
  local wav="$recordings/$name.wav" out="$scratch/$name-$encoder-$label"
  if [ "$encoder" = ours ]; then
    "$sublime" -q convert "$@" "$wav" "$out.mp3" 2> /dev/null
  else
    lame --quiet "$@" "$wav" "$out.mp3"
  fi
  lame --quiet --decode "$out.mp3" "$out.wav"
  local seconds kbps score
  seconds="$(soxi -D "$wav")"
  kbps="$(awk "BEGIN{printf \"%.1f\", $(wc -c < "$out.mp3") * 8 / $seconds / 1000}")"
  score="$("$bench" wav-mp3 score "$wav" "$out.wav" | awk '{print $2, $4, $6, $8}')"
  echo "$name $encoder $label $kbps $score"
  rm -f "$out.mp3" "$out.wav"
}
export -f one
export recordings sublime bench scratch

quality() {
  local jobs="$scratch/jobs.txt"
  : > "$jobs"
  local name
  for name in "${names[@]}"; do
    {
      echo "$name ours V0 --quality 100"
      echo "$name ours V2 --quality 80"
      echo "$name ours V5 --quality 50"
      echo "$name lame V0 -V0"
      echo "$name lame V2 -V2"
      echo "$name lame V5 -V5"
      for rate in 128 192 320; do
        echo "$name ours $rate --bitrate $rate"
        echo "$name lame $rate -b $rate"
      done
    } >> "$jobs"
  done
  xargs -P 6 -L 1 bash -c 'one "$@"' _ < "$jobs" | sort > "$scratch/quality.txt"
  echo "| Setting | Ours: kbps | LAME: kbps | Ours: NMR (dB) | LAME: NMR (dB) | Ours: SNR (dB) | LAME: SNR (dB) | Disturbed frames, ours / LAME (%) |"
  echo "|---|---|---|---|---|---|---|---|"
  local label
  for label in V0 V2 V5 128 192 320; do
    awk -v label="$label" '
      $3 == label { n[$2]++; k[$2] += $4; m[$2] += $5; d[$2] += $6; s[$2] += $7 }
      END {
        printf "| %s | %.1f | %.1f | %.2f | %.2f | %.2f | %.2f | %.1f / %.1f |\n", label,
          k["ours"] / n["ours"], k["lame"] / n["lame"], m["ours"] / n["ours"], m["lame"] / n["lame"],
          s["ours"] / n["ours"], s["lame"] / n["lame"], d["ours"] / n["ours"], d["lame"] / n["lame"]
      }' "$scratch/quality.txt"
  done
  echo
  echo "| Recording | Setting | Ours: kbps, NMR | LAME: kbps, NMR |"
  echo "|---|---|---|---|"
  for label in V2 192; do
    for name in "${names[@]}"; do
      awk -v label="$label" -v name="$name" '
        $1 == name && $3 == label { k[$2] = $4; m[$2] = $5 }
        END { printf "| %s | %s | %.1f, %.2f | %.1f, %.2f |\n", name, label, k["ours"], m["ours"], k["lame"], m["lame"] }' "$scratch/quality.txt"
    done
  done
}

# timed <command...>: "seconds kilobytes" of one run.
timed() {
  /usr/bin/time -f "%e %M" -o "$scratch/time.txt" "$@" > /dev/null 2>&1
  cat "$scratch/time.txt"
}

# rounds <variable prefix...>: runs each command array three times in turn
# and leaves "median-seconds kilobytes" in result_<prefix>.
rounds() {
  local prefix round
  for prefix in "$@"; do eval "runs_$prefix=()"; done
  for round in 1 2 3; do
    for prefix in "$@"; do
      eval "runs_$prefix+=(\"\$(timed \"\${cmd_$prefix[@]}\")\")"
    done
  done
  for prefix in "$@"; do
    eval "result_$prefix=\"\$(printf '%s\n' \"\${runs_$prefix[@]}\" | sort -n | sed -n 2p)\""
  done
}

megabytes() { awk "BEGIN{printf \"%.1f\", $1 / 1048576}"; }
rate_of() { awk "BEGIN{printf \"%.1f MB/s\", $2 / 1048576 / $1}"; }
memory_of() { awk "BEGIN{printf \"%.1f MB\", $1 / 1024}"; }

speed() {
  local wav="$1" bytes
  bytes="$(wc -c < "$wav")"
  echo "| Target ($(basename "$wav"), $(megabytes "$bytes") MB) | Ours, one core | LAME, one core | ffmpeg (libmp3lame), one core | Ours, every core |"
  echo "|---|---|---|---|---|"
  local label ours lame ffmpeg_option
  for label in V2 V5 V0 192; do
    case "$label" in
      V0) ours=(--quality 100); lame=(-V0); ffmpeg_option=(-q:a 0) ;;
      V2) ours=(--quality 80); lame=(-V2); ffmpeg_option=(-q:a 2) ;;
      V5) ours=(--quality 50); lame=(-V5); ffmpeg_option=(-q:a 5) ;;
      *) ours=(--bitrate "$label"); lame=(-b "$label"); ffmpeg_option=(-b:a "${label}k") ;;
    esac
    cmd_ours=(taskset -c "$core" "$sublime" -q convert "${ours[@]}" "$wav" "$scratch/speed-ours.mp3")
    cmd_lame=(taskset -c "$core" lame --quiet "${lame[@]}" "$wav" "$scratch/speed-lame.mp3")
    cmd_ffmpeg=(taskset -c "$core" ffmpeg -v error -y -i "$wav" -c:a libmp3lame "${ffmpeg_option[@]}" "$scratch/speed-ffmpeg.mp3")
    cmd_all=("$sublime" -q convert "${ours[@]}" "$wav" "$scratch/speed-all.mp3")
    rounds ours lame ffmpeg all
    echo "| wav -> mp3, $label: throughput | $(rate_of ${result_ours% *} "$bytes") | $(rate_of ${result_lame% *} "$bytes") | $(rate_of ${result_ffmpeg% *} "$bytes") | $(rate_of ${result_all% *} "$bytes") |"
    echo "| wav -> mp3, $label: peak memory | $(memory_of ${result_ours#* }) | $(memory_of ${result_lame#* }) | $(memory_of ${result_ffmpeg#* }) | $(memory_of ${result_all#* }) |"
    cmp -s "$scratch/speed-ours.mp3" "$scratch/speed-all.mp3" || echo "| wav -> mp3, $label | THE BYTES DIFFER BETWEEN ONE CORE AND EVERY CORE | | | |"
  done
  for effort in fast max; do
    cmd_ours=(taskset -c "$core" "$sublime" -q convert --effort "$effort" "$wav" "$scratch/speed-ours.mp3")
    cmd_lame=(taskset -c "$core" lame --quiet -V2 "$wav" "$scratch/speed-lame.mp3")
    rounds ours lame
    echo "| wav -> mp3, V2, --effort $effort: throughput | $(rate_of ${result_ours% *} "$bytes") | $(rate_of ${result_lame% *} "$bytes") (-V2) | | |"
  done
}

decode() {
  local wav="$1" mp3="$scratch/decode.mp3" bytes
  lame --quiet -V2 "$wav" "$mp3"
  bytes="$(wc -c < "$wav")"
  echo "| Target ($(basename "$wav") at -V2, $(megabytes "$(wc -c < "$mp3")") MB to $(megabytes "$bytes") MB) | Ours | lame --decode | ffmpeg | mpg123 | minimp3 (crate) | symphonia (crate) |"
  echo "|---|---|---|---|---|---|---|"
  cmd_ours=(taskset -c "$core" "$sublime" -q convert "$mp3" "$scratch/decode-ours.wav")
  cmd_lame=(taskset -c "$core" lame --quiet --decode "$mp3" "$scratch/decode-lame.wav")
  cmd_ffmpeg=(taskset -c "$core" ffmpeg -v error -y -i "$mp3" "$scratch/decode-ffmpeg.wav")
  cmd_mpg123=(taskset -c "$core" mpg123 -q -w "$scratch/decode-mpg123.wav" "$mp3")
  cmd_minimp3=(taskset -c "$core" "$bench" wav-mp3 minimp3 "$mp3" "$scratch/decode-minimp3.wav")
  cmd_symphonia=(taskset -c "$core" "$bench" wav-mp3 symphonia "$mp3" "$scratch/decode-symphonia.wav")
  rounds ours lame ffmpeg mpg123 minimp3 symphonia
  echo "| mp3 -> wav: throughput (MB/s of output) | $(rate_of ${result_ours% *} "$bytes") | $(rate_of ${result_lame% *} "$bytes") | $(rate_of ${result_ffmpeg% *} "$bytes") | $(rate_of ${result_mpg123% *} "$bytes") | $(rate_of ${result_minimp3% *} "$bytes") | $(rate_of ${result_symphonia% *} "$bytes") |"
  echo "| mp3 -> wav: peak memory | $(memory_of ${result_ours#* }) | $(memory_of ${result_lame#* }) | $(memory_of ${result_ffmpeg#* }) | $(memory_of ${result_mpg123#* }) | $(memory_of ${result_minimp3#* }) | $(memory_of ${result_symphonia#* }) |"
  echo
  echo "Ours against each other decoder, sample for sample (16-bit steps):"
  local other
  for other in lame ffmpeg mpg123; do
    echo "- $other: $("$bench" wav-mp3 accuracy "$scratch/decode-$other.wav" "$scratch/decode-ours.wav")"
  done
}

case "${5:-all}" in
  quality) quality ;;
  speed) speed "$recordings/${BENCH_SPEED:-rock-1644}.wav" ;;
  decode) decode "$recordings/${BENCH_SPEED:-rock-1644}.wav" ;;
  *)
    echo "load: $(uptime)"
    quality
    echo
    speed "$recordings/${BENCH_SPEED:-rock-1644}.wav"
    echo
    decode "$recordings/${BENCH_SPEED:-rock-1644}.wav"
    echo "load: $(uptime)"
    ;;
esac
rm -rf "$scratch"
