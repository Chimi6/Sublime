#!/usr/bin/env bash
# Resize pair (`--scale`, `--width`). Sourced by bench/run.sh. Three
# shapes on a generated photograph (smooth light, hard-edged discs,
# stripes rising to a pixel's width, a little noise; resize gen-photo):
# a 6000 by 4000 PNG shrunk to a quarter (1500 by 1000) and to a 1024-wide
# thumbnail (1024 by 683), and a 500 by 500 PNG enlarged four times (2000
# by 2000), each PNG to PNG; and the quarter and the enlargement again as
# PPM to PPM [extra], where no codec's time hides the resampler's.
# References: ImageMagick (`magick in -resize ... out`, its default
# filter) and the image crate (`imageops::resize` with Lanczos3, its PNG
# and PNM codecs). Throughput counts source plus target pixel bytes.
# Quality [extra]: each output's PSNR against ImageMagick's Lanczos
# (`-filter Lanczos`) result of the same size, with the image crate's
# Triangle beside its Lanczos3.

# One core: the default. ImageMagick (OpenMP) and our PNG writer use the
# cores they are given; on one core each, the rows compare the work.

table_header="| Target | Ours | Reference 1 | Reference 2 | Result |"
table_sep="|---|---|---|---|---|"

# load: the 1-minute load average, for the record (the machine may be
# shared while the table is made).
load() { awk '{print $1}' /proc/loadavg 2>/dev/null || echo "n/a"; }

run_pair() {
  echo "== generating" >&2
  gen "$data/rphoto.png" "$bench" resize gen-photo 6000 4000 "$data/rphoto.png"
  gen "$data/rsmall.png" "$bench" resize gen-photo 500 500 "$data/rsmall.png"
  gen "$data/rphoto.ppm" "$sublime" -q convert "$data/rphoto.png" "$data/rphoto.ppm"
  gen "$data/rsmall.ppm" "$sublime" -q convert "$data/rsmall.png" "$data/rsmall.ppm"
  local load_start
  load_start="$(load)"

  echo "== running" >&2
  # shape, input stem, extension, our flags, ImageMagick's geometry, target size
  local shapes=(
    "quarter rphoto png --scale=0.25 25% 1500 1000"
    "thumbnail rphoto png --width=1024 1024x 1024 683"
    "enlarge-4x rsmall png --scale=4 400% 2000 2000"
    "quarter rphoto ppm --scale=0.25 25% 1500 1000"
    "enlarge-4x rsmall ppm --scale=4 400% 2000 2000"
  )
  local line shape stem extension flag geometry width height
  for line in "${shapes[@]}"; do
    read -r shape stem extension flag geometry width height <<< "$line"
    local input="$data/$stem.$extension"
    local extra=""
    [ "$extension" = ppm ] && extra=" [extra]"
    local source_size target_pixels source_pixels handled
    source_size="$("$bench" resize size "$input")"
    source_pixels=$(( $(echo "$source_size" | awk '{print $1 * $2 * 3}') ))
    target_pixels=$(( width * height * 3 ))
    handled=$(( source_pixels + target_pixels ))
    local ours="" magick="" crates=""
    # `--flag=value` is split for our command line.
    ours="$(time_cmd ours "$sublime" -q convert "$input" "$data/out-$shape-ours.$extension" "${flag%%=*}" "${flag#*=}")"
    if have magick; then
      magick="$(time_cmd magick magick "$input" -resize "$geometry" "$data/out-$shape-magick.$extension")"
    fi
    crates="$(time_cmd crates "$bench" resize crates lanczos3 "$input" "$data/out-$shape-crates.$extension" "$width" "$height")"
    local magick_rate="$tool_missing" magick_rss="$tool_missing" result_time result_rss
    result_time="$(pass "$(echo "$(seconds_of "$ours") <= $(seconds_of "$crates")" | bc -l)")"
    result_rss="$(pass "$(echo "$(rss_of "$ours") <= $(rss_of "$crates")" | bc -l)")"
    if [ -n "${magick:-}" ]; then
      magick_rate="$(mbps "$handled" "$(seconds_of "$magick")") (ImageMagick)"
      magick_rss="$(rss_mb "$(rss_of "$magick")") (ImageMagick)"
      result_time="$(pass "$(echo "$(seconds_of "$ours") <= $(seconds_of "$crates") && $(seconds_of "$ours") <= $(seconds_of "$magick")" | bc -l)")"
      result_rss="$(pass "$(echo "$(rss_of "$ours") <= $(rss_of "$crates") && $(rss_of "$ours") <= $(rss_of "$magick")" | bc -l)")"
    fi
    row "$extension -> $extension, ${shape} to ${width}x${height} ($(mb "$source_pixels") MB + $(mb "$target_pixels") MB of pixels): throughput (MB/s of source plus target pixels)${extra}" "$(mbps "$handled" "$(seconds_of "$ours")")" "$magick_rate" "$(mbps "$handled" "$(seconds_of "$crates")") (image, Lanczos3)" "$result_time"
    row "$extension -> $extension, ${shape}: peak memory (MB)${extra}" "$(rss_mb "$(rss_of "$ours")")" "$magick_rss" "$(rss_mb "$(rss_of "$crates")") (image, Lanczos3)" "$result_rss"
    if [ "$extension" = png ] && have magick; then
      local reference="$data/ref-$shape.png" triangle="$data/tri-$shape.png"
      magick "$input" -filter Lanczos -resize "${width}x${height}!" "$reference"
      "$bench" resize crates triangle "$input" "$triangle" "$width" "$height"
      local ours_psnr magick_psnr crates_psnr triangle_psnr
      ours_psnr="$("$bench" resize psnr "$reference" "$data/out-$shape-ours.png")"
      magick_psnr="$("$bench" resize psnr "$reference" "$data/out-$shape-magick.png")"
      crates_psnr="$("$bench" resize psnr "$reference" "$data/out-$shape-crates.png")"
      triangle_psnr="$("$bench" resize psnr "$reference" "$triangle")"
      row "png -> png, ${shape}: PSNR against ImageMagick's Lanczos (dB) [extra]" "$ours_psnr" "$magick_psnr (ImageMagick default)" "$crates_psnr (image, Lanczos3); $triangle_psnr (image, Triangle)" "n/a"
      rm -f "$reference" "$triangle"
    fi
    rm -f "$data/out-$shape-"*
  done
  row "machine load (1-minute load average, start and end of the run) [extra]" "$load_start, $(load)" "n/a" "n/a" "n/a"
}
