#!/usr/bin/env bash
# Pages -> markdown. Sourced by bench/run.sh. Inputs and goals come from the
# pages-json pair: no other tool reads the modern Pages format, so the
# reference column holds the goals every Pages pair shares.

# shellcheck source=/dev/null
source "bench/pairs/pages-json.sh"

# A conversion here takes 15 to 40 ms on one thread, so each is timed 9
# times (on the fastest core, the harness's default), into an output
# named out-* so that each run writes a new file.

run_pair() {
  bench_runs=9
  pages_inputs
  echo "== running" >&2
  for name in styled prose; do
    local input="$data/$name.pages" bytes ours
    bytes="$(wc -c < "$input" | tr -d ' ')"
    ours="$(time_cmd ours "$sublime" -q convert "$input" "$data/out-$name.md" --to markdown)"
    pages_rows pages markdown "$name" "$bytes" "$ours"
  done
}
