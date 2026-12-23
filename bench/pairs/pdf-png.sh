#!/usr/bin/env bash
# PDF -> PNG pair. Sourced by bench/run.sh. Three inputs at 150 dots an
# inch: this repository's changelog as a PDF of our own (text, every page),
# a page that is one picture of 15 megapixels (drawn at half its
# size), and bench/data/stock.pdf (or $SUBLIME_STOCK_PDF), every page.
# Reference: Poppler's pdftoppm, which writes the same pages as PNGs.

# Our PNG writer works on every core it is given (see bench/run.sh).
bench_pin=set

run_pair() {
  gen "$data/text.pdf" "$sublime" -q convert DOCS/CHANGELOG.md "$data/text.pdf" || true
  gen "$data/dense.svg" "$bench" svg-png gen-dense 5000 "$data/dense.svg"
  if [ ! -f "$data/scan.pdf" ]; then
    "$sublime" -q convert "$data/dense.svg" "$data/scan.jpg" --width 3400 --height 4400 --fit fill || true
    "$sublime" -q convert "$data/scan.jpg" "$data/scan.pdf" || true
  fi
  local stock="${SUBLIME_STOCK_PDF:-$data/stock.pdf}"
  local shapes="text scan"
  [ -f "$stock" ] && shapes="text scan stock"

  echo "== running" >&2
  for shape in $shapes; do
    local pdf ours poppler tag=""
    pdf="$data/$shape.pdf"
    local dpi=150
    [ "$shape" = stock ] && { pdf="$stock"; tag=" [stock]"; }
    # The picture has no size of its own: a point a pixel, drawn at half.
    [ "$shape" = scan ] && dpi=36
    for kind in ppm png; do
      mkdir -p "$data/poppler"
      local flag=""
      [ "$kind" = png ] && flag="-png"
      ours="$(time_cmd ours "$sublime" -q convert "$pdf" "$data/ours.$kind" --pages all --dpi $dpi)"
      poppler="$tool_missing"
      if have pdftoppm; then
        poppler="$(time_cmd poppler pdftoppm -r $dpi $flag "$pdf" "$data/poppler/page")"
        row "pdf -> ${kind}, ${shape}: time (s)$tag" "$(seconds_of "$ours")" "$(seconds_of "$poppler") (pdftoppm)" "$(pass "$(echo "$(seconds_of "$ours") <= $(seconds_of "$poppler")" | bc -l)")"
        row "pdf -> ${kind}, ${shape}: peak memory (MB)$tag" "$(rss_mb "$(rss_of "$ours")")" "$(rss_mb "$(rss_of "$poppler")") (pdftoppm)" "$(pass "$(echo "$(rss_of "$ours") <= $(rss_of "$poppler")" | bc -l)")"
      fi
      rm -rf "$data/ours" "$data/ours.$kind" "$data/poppler"
    done
  done
}
