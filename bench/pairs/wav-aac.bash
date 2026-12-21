#!/usr/bin/env bash
# WAV -> AAC: quality for size, speed and memory against ffmpeg's own AAC
# encoder (`-c:a aac`) and libfdk_aac (where ffmpeg has it). Run by hand
# from the repository root:
#
#   bash bench/pairs/wav-aac.bash <recordings> <sublime> <sublime-bench> [scratch] [quality|speed]
#
# <recordings> holds the corpus's WAVs (bench/pairs/audio-corpus.bash makes
# them in bench/data/audio); those at 48 kHz or less are used. Prints the
# tables of DOCS/benchmarks/wav-aac.md as Markdown.
#
# Quality: each recording is encoded into M4A by each encoder at each
# setting, decoded by ffmpeg (which cuts the priming as the edit list
# says; what it keeps of the padding at the end is cut by sox, so the
# result lines up with the original sample for sample), and scored
# against the original by `sublime-bench wav-mp3 score` (the same
# noise-to-mask proxy the MP3 encoder is judged by; see
# bench/src/pairs/wav_mp3.rs for what it is and is not). The bitrate is
# the audio packets' bytes over the recording's length (ffprobe), so the
# container's index and tags are not counted. Eight jobs at a time.
#
# Speed: three rounds, the encoders in turn within each round, the median
# of each, on one performance core (taskset). Memory is the peak resident
# size of the last round.
set -u
recordings="$1"
sublime="$2"
bench="$3"
scratch="${4:-${TMPDIR:-/tmp}/wav-aac-$$}"
mkdir -p "$scratch"
core="${BENCH_CORE:-2}"
has_fdk=0
ffmpeg -hide_banner -encoders 2> /dev/null | grep -q libfdk_aac && has_fdk=1

names=()
for wav in "$recordings"/*.wav; do
  [ "$(soxi -r "$wav")" -le 48000 ] && names+=("$(basename "$wav" .wav)")
done

# one <name> <encoder> <label> <options...>: "name encoder label kbps nmr disturbed snr segsnr"
one() {
  local name="$1" encoder="$2" label="$3"
  shift 3
  local wav="$recordings/$name.wav" out="$scratch/$name-$encoder-$label"
  case "$encoder" in
    ours) "$sublime" -q convert "$@" "$wav" "$out.m4a" 2> /dev/null ;;
    ffaac) ffmpeg -nostdin -v error -i "$wav" -c:a aac "$@" "$out.m4a" ;;
    fdk) ffmpeg -nostdin -v error -i "$wav" -c:a libfdk_aac "$@" "$out.m4a" ;;
  esac
  ffmpeg -nostdin -v error -i "$out.m4a" -c:a pcm_s16le "$out-long.wav"
  sox "$out-long.wav" "$out.wav" trim 0 "$(soxi -s "$wav")s"
  local seconds bytes kbps score
  seconds="$(soxi -D "$wav")"
  bytes="$(ffprobe -v error -select_streams a:0 -show_entries packet=size -of csv=p=0 "$out.m4a" | awk '{s += $1} END {print s}')"
  kbps="$(awk "BEGIN{printf \"%.1f\", $bytes * 8 / $seconds / 1000}")"
  score="$("$bench" wav-mp3 score "$wav" "$out.wav" | awk '{print $2, $4, $6, $8}')"
  echo "$name $encoder $label $kbps $score"
  rm -f "$out.m4a" "$out.wav" "$out-long.wav"
}
export -f one
export recordings sublime bench scratch

quality() {
  local jobs="$scratch/jobs.txt"
  : > "$jobs"
  local name rate
  for name in "${names[@]}"; do
    for rate in 96 128 192; do
      echo "$name ours $rate --bitrate $rate" >> "$jobs"
      echo "$name ffaac $rate -b:a ${rate}k" >> "$jobs"
      [ "$has_fdk" = 1 ] && echo "$name fdk $rate -b:a ${rate}k" >> "$jobs"
    done
    echo "$name ours q50 --quality 50" >> "$jobs"
    echo "$name ours q80 --quality 80" >> "$jobs"
    echo "$name ours q90 --quality 90" >> "$jobs"
    if [ "$has_fdk" = 1 ]; then
      echo "$name fdk v3 -vbr 3" >> "$jobs"
      echo "$name fdk v4 -vbr 4" >> "$jobs"
      echo "$name fdk v5 -vbr 5" >> "$jobs"
    fi
  done
  xargs -P 8 -L 1 bash -c 'one "$@"' _ < "$jobs" | sort > "$scratch/quality.txt"
  cp "$scratch/quality.txt" "${QUALITY_OUT:-$scratch/quality-kept.txt}"
  echo "| Setting | Encoder | kbps | NMR (dB) | SNR (dB) | Segmental SNR (dB) | Disturbed frames (%) |"
  echo "|---|---|---|---|---|---|---|"
  local label encoder
  for label in 96 128 192 q50 q80 q90 v3 v4 v5; do
    for encoder in ours ffaac fdk; do
      awk -v label="$label" -v encoder="$encoder" '
        $2 == encoder && $3 == label { n++; k += $4; m += $5; d += $6; s += $7; g += $8 }
        END {
          if (n > 0) printf "| %s | %s | %.1f | %.2f | %.2f | %.2f | %.1f |\n", label, encoder, k / n, m / n, s / n, g / n, d / n
        }' "$scratch/quality.txt"
    done
  done
  echo
  echo "| Recording | Setting | Ours: kbps, NMR | ffmpeg aac: kbps, NMR | libfdk_aac: kbps, NMR |"
  echo "|---|---|---|---|---|"
  for label in 128; do
    for name in "${names[@]}"; do
      awk -v label="$label" -v name="$name" '
        $1 == name && $3 == label { k[$2] = $4; m[$2] = $5 }
        END { printf "| %s | %s | %.1f, %.2f | %.1f, %.2f | %.1f, %.2f |\n", name, label, k["ours"], m["ours"], k["ffaac"], m["ffaac"], k["fdk"], m["fdk"] }' "$scratch/quality.txt"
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
  echo "| Target ($(basename "$wav"), $(megabytes "$bytes") MB), one core | Ours | ffmpeg aac | libfdk_aac |"
  echo "|---|---|---|---|"
  local label ours theirs
  for label in 128 192 q80 128-fast 128-max; do
    case "$label" in
      q80) ours=(--quality 80); theirs=(-b:a 160k) ;;
      128-fast) ours=(--bitrate 128 --effort fast); theirs=(-b:a 128k) ;;
      128-max) ours=(--bitrate 128 --effort max); theirs=(-b:a 128k) ;;
      *) ours=(--bitrate "$label"); theirs=(-b:a "${label}k") ;;
    esac
    cmd_ours=(taskset -c "$core" "$sublime" -q convert "${ours[@]}" "$wav" "$scratch/speed-ours.m4a")
    cmd_ffaac=(taskset -c "$core" ffmpeg -nostdin -v error -y -i "$wav" -c:a aac "${theirs[@]}" "$scratch/speed-ffaac.m4a")
    cmd_fdk=(taskset -c "$core" ffmpeg -nostdin -v error -y -i "$wav" -c:a libfdk_aac "${theirs[@]}" "$scratch/speed-fdk.m4a")
    if [ "$has_fdk" = 1 ]; then rounds ours ffaac fdk; else rounds ours ffaac; result_fdk="1 0"; fi
    echo "| $label: throughput (MB/s of WAV) | $(rate_of ${result_ours% *} "$bytes") | $(rate_of ${result_ffaac% *} "$bytes") | $(rate_of ${result_fdk% *} "$bytes") |"
    echo "| $label: peak memory | $(memory_of ${result_ours#* }) | $(memory_of ${result_ffaac#* }) | $(memory_of ${result_fdk#* }) |"
  done
}

case "${5:-all}" in
  quality) quality ;;
  speed) speed "$recordings/${BENCH_SPEED:-rock-1644}.wav" ;;
  *)
    echo "load: $(uptime)"
    quality
    echo
    speed "$recordings/${BENCH_SPEED:-rock-1644}.wav"
    echo "load: $(uptime)"
    ;;
esac
rm -rf "$scratch"
