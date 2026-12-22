#!/usr/bin/env bash
# Pages <-> docx. Sourced by bench/run.sh. Inputs and goals come from the
# pages-json pair: no other tool reads or writes the modern Pages format, so
# the reference column holds the goals every Pages pair shares. Word is a
# compressed package, so Pages -> docx counts the input plus the output's
# uncompressed bytes, and docx -> Pages the input's uncompressed bytes
# (DOCS/benchmarks/README.md). The Word files docx -> Pages reads are the
# ones Pages -> docx just wrote.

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
    ours="$(time_cmd ours "$sublime" -q convert "$input" "$data/out-$name.docx" --to docx)"
    # The way back reads it under a name `time_cmd` does not remove.
    mv "$data/out-$name.docx" "$data/$name.docx"
    local out_bytes seconds rss
    out_bytes="$(unzip -l "$data/$name.docx" | tail -1 | awk '{print $1}')"
    seconds="$(seconds_of "$ours")"; rss="$(rss_of "$ours")"
    row "pages -> docx, ${name} ($(mb "$bytes") MB in + $(mb "$out_bytes") MB out): throughput (MB/s of input plus uncompressed output)" "$(mbps "$((bytes + out_bytes))" "$seconds")" "goal: ${pages_goal_mbps}" "$(pass "$(echo "$(mbps "$((bytes + out_bytes))" "$seconds") >= $pages_goal_mbps" | bc -l)")"
    row "pages -> docx, ${name}: throughput (MB/s of input) [extra]" "$(mbps "$bytes" "$seconds")" "recorded" "n/a"
    row "pages -> docx, ${name}: peak memory (MB)" "$(rss_mb "$rss")" "goal: <= $(rss_mb "$pages_goal_rss_kb")" "$(pass "$(echo "$rss <= $pages_goal_rss_kb" | bc -l)")"
  done
  for name in styled prose; do
    local input="$data/$name.docx" bytes in_bytes ours seconds rss
    bytes="$(wc -c < "$input" | tr -d ' ')"
    in_bytes="$(unzip -l "$input" | tail -1 | awk '{print $1}')"
    ours="$(time_cmd ours "$sublime" -q convert "$input" "$data/out-$name.pages" --to pages)"
    seconds="$(seconds_of "$ours")"; rss="$(rss_of "$ours")"
    row "docx -> pages, ${name} ($(mb "$in_bytes") MB uncompressed): throughput (MB/s of uncompressed input)" "$(mbps "$in_bytes" "$seconds")" "goal: ${pages_goal_mbps}" "$(pass "$(echo "$(mbps "$in_bytes" "$seconds") >= $pages_goal_mbps" | bc -l)")"
    row "docx -> pages, ${name}: throughput (MB/s of input) [extra]" "$(mbps "$bytes" "$seconds")" "recorded" "n/a"
    row "docx -> pages, ${name}: peak memory (MB)" "$(rss_mb "$rss")" "goal: <= $(rss_mb "$pages_goal_rss_kb")" "$(pass "$(echo "$rss <= $pages_goal_rss_kb" | bc -l)")"
  done
}
