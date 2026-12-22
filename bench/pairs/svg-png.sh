#!/usr/bin/env bash
# SVG -> PNG pair. Sourced by bench/run.sh. Two generated drawings: 5,000
# curved shapes with gradients, strokes and dashes over 2000 by 2000, and
# 200 cards with blurred shadows and text over 1600 by 6000. Reference: the
# resvg crate, its own rasterizer and PNG encoder, with the machine's fonts.
# An SVG at bench/data/stock.svg (or $SUBLIME_STOCK_SVG) adds a [stock] row.

# Our PNG writer works on every core it is given (see bench/run.sh).
bench_pin=set

run_pair() {
  gen "$data/dense.svg" "$bench" svg-png gen-dense 5000 "$data/dense.svg"
  gen "$data/cards.svg" "$bench" svg-png gen-cards 200 "$data/cards.svg"
  local stock="${SUBLIME_STOCK_SVG:-$data/stock.svg}"
  local shapes="dense cards"
  [ -f "$stock" ] && shapes="dense cards stock"

  echo "== running" >&2
  for shape in $shapes; do
    local svg ours crates tag=""
    svg="$data/$shape.svg"
    [ "$shape" = stock ] && { svg="$stock"; tag=" [stock]"; }
    ours="$(time_cmd ours "$sublime" -q convert "$svg" "$data/out-$shape-ours.png")"
    crates="$(time_cmd crates "$bench" svg-png crates "$svg" "$data/out-$shape-crates.png")"
    row "svg -> png, ${shape}: time (s)$tag" "$(seconds_of "$ours")" "$(seconds_of "$crates") (resvg)" "$(pass "$(echo "$(seconds_of "$ours") <= $(seconds_of "$crates")" | bc -l)")"
    row "svg -> png, ${shape}: peak memory (MB)$tag" "$(rss_mb "$(rss_of "$ours")")" "$(rss_mb "$(rss_of "$crates")") (resvg)" "$(pass "$(echo "$(rss_of "$ours") <= $(rss_of "$crates")" | bc -l)")"
    row "svg -> png, ${shape}: output size (MB) [extra]" "$(mb "$(wc -c < "$data/out-$shape-ours.png" | tr -d ' ')")" "$(mb "$(wc -c < "$data/out-$shape-crates.png" | tr -d ' ')") (png)" "n/a"
    rm -f "$data/out-$shape-"*
  done
}
