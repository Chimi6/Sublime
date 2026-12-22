#!/usr/bin/env bash
# The audio pairs' test material: real recordings, public domain or CC0
# (two more are free for test use only and say so), fetched once from the
# Internet Archive into $data/audio and never committed. Sourced by
# wav-flac.sh and wav-aiff.sh. DOCS/benchmarks/wav-flac.md lists each
# recording with its performer, licence and page.
#
# A line: name, SHA-256 of the file fetched, URL. The name says what the
# recording is and its format (bits and kHz).
audio_recordings="
classical-16-44 3a738c260ef88f7715f048ea344579eb0185e8c192da9e318a576acd9e85a07e https://archive.org/download/musopen-chopin-complete-works-flac/Cello%20Sonata%20in%20G%20Minor%2C%20Op.%2065%20-%20II.%20Scherzo.flac
rock-16-44 7aba915b05545601f968d967394547a0fdc058bef8593a9cb398b10634486662 https://archive.org/download/gt427PureCamomileJam-PureCamomileJam/01Rebellion.flac
surf-16-44 fb2914804d6f9d539e4edf4cac04e926718e67557e6dda4bdcd97ec936c827a6 https://archive.org/download/krypto002/02_Investigation.wav
electronic-16-44 cd9681bbebf3bb97a73c5675b39bd4825219d442d686bb34e4c076b0fd33cb68 https://archive.org/download/ascent/03-the_notorious_oak_hill_youth_center_in_laurel.flac
jazz-16-44 0825f245459b2fbbf16e35c49143a372d1baa5a1cf95ac64f2b80755af058ba6 https://archive.org/download/hr038/02.wav
speech-16-44 604ba8783095c8d024ba9f5cb9220a9daae77cba13426c8982a8385e53cf8eba https://archive.org/download/LeviticusKJV/03001_Leviticus_1.wav
orchestra-24-48 e021adf61b9cfdd090bcfc13aa5d802848e6f0a244f2c03fd7e1cc0ef2850d23 https://archive.org/download/musopen-dvd-in-lossless-flac-format/Beethoven%20-%20Symphony%20No%203%20Eroica/Symphony%20No.%203%20in%20E%20Flat%20Major%20Eroica%2C%20Op.%2055%20-%20III.%20Scherzo%20Allegro%20vivace.flac
rock-24-44 c703a0cbf874dabf42b1af5f87f3a79b7724a81ea255d1a8a81821526318d7b5 https://archive.org/download/Monplaisir-HeatOfTheSummer/Monplaisir%20-%20Monplaisir%20-%20Heat%20of%20the%20Summer%20-%2004%20Stage%201%20Level%2024.flac
piano-24-96 ea6b2443f39a017ca9ca7306287a02c0e6df078c711b0a5dbe33adcb2784d89f https://archive.org/download/OpenGoldbergVariations/Kimiko%20Ishizaka%20-%20J.S.%20Bach-%20-Open-%20Goldberg%20Variations%2C%20BWV%20988%20%28Piano%29%20-%2001%20Aria.flac
live-rock-24-96 2bab854da3f2b99430d89964ddc447ba4537e3c6a302f4dfde355f2f93092dec https://archive.org/download/BradCordleMemorial/bcm2018-03-04t01.flac
"

# The recordings' names, in the order above.
audio_names() {
  echo "$audio_recordings" | awk 'NF == 3 {print $1}'
}

# Makes every recording's WAV ($data/audio/<name>.wav), and the two long
# inputs the timed rows use: `cd` (the five 16-bit 44.1 kHz stereo
# recordings end to end, about 220 MB) and `hires` (the two 24-bit 96 kHz
# ones, about 290 MB).
audio_corpus() {
  for tool in flac sox curl sha256sum; do
    have "$tool" || { echo "the audio corpus needs $tool" >&2; return 1; }
  done
  mkdir -p "$data/audio"
  local name sha url
  while read -r name sha url; do
    [ -n "$name" ] || continue
    gen "$data/audio/$name.wav" bash bench/pairs/audio-fetch.bash "$url" "$sha" "$data/audio/$name.wav"
  done <<< "$audio_recordings"
  local audio="$data/audio"
  gen "$audio/cd.wav" sox "$audio/classical-16-44.wav" "$audio/rock-16-44.wav" "$audio/surf-16-44.wav" \
    "$audio/electronic-16-44.wav" "$audio/jazz-16-44.wav" "$audio/cd.wav"
  gen "$audio/hires.wav" sox "$audio/piano-24-96.wav" "$audio/live-rock-24-96.wav" "$audio/hires.wav"
}

# alternated <rounds> <names...> : times several commands in turn, <rounds>
# times over, rather than each three times in a row: on a machine that is
# not quiet, a disturbance then falls on every command alike instead of on
# whichever was running. Each name is an array `cmd_<name>` holding a
# command (empty: a tool that is not installed); `timed_<name>` is left as
# `time_cmd` prints (name, median seconds, peak memory of the last run), or
# `missing`.
alternated() {
  local rounds="$1"; shift
  local name round line median
  for name in "$@"; do
    eval "samples_$name=()"
  done
  for ((round = 0; round < rounds; round++)); do
    for name in "$@"; do
      local -n command="cmd_$name"
      if [ "${#command[@]}" -gt 0 ]; then
        line="$(bench_runs=1 time_cmd "$name" "${command[@]}")"
        eval "samples_$name+=(\"$(seconds_of "$line")\")"
        eval "rss_$name=\"$(rss_of "$line")\""
      fi
      unset -n command
    done
  done
  for name in "$@"; do
    local -n samples="samples_$name"
    if [ "${#samples[@]}" = 0 ]; then
      eval "timed_$name=missing"
    else
      median="$(printf '%s\n' "${samples[@]}" | sort -n | sed -n "$(( (${#samples[@]} + 1) / 2 ))p")"
      eval "timed_$name=\"$name $median \$rss_$name\""
    fi
    unset -n samples
  done
}

# Cells of a results table: MB/s or MB from what `alternated` left, or
# what a missing tool leaves.
cell() {
  if [ "$1" = missing ]; then echo "$tool_missing"; else mbps "$2" "$(seconds_of "$1")"; fi
}
memory_cell() {
  if [ "$1" = missing ]; then echo "$tool_missing"; else rss_mb "$(rss_of "$1")"; fi
}
# faster <ours> <reference> : PASS when ours took no longer.
faster() { pass "$(echo "$(seconds_of "$1") <= $(seconds_of "$2")" | bc -l)"; }
leaner() { pass "$(echo "$(rss_of "$1") <= $(rss_of "$2")" | bc -l)"; }
