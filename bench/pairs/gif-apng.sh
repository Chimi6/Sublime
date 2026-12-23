#!/usr/bin/env bash
# Animations: GIF and APNG. Sourced by bench/run.sh. Inputs, all made here
# but the first: four seconds of Big Buck Bunny (its 640 by 360 clip from
# test-videos.co.uk, CC BY 3.0) at 480 by 270 and 12.5 frames a second,
# ffmpeg's mandelbrot zoom (400 by 300) and its test pattern (480 by 270),
# each as an APNG and, by our writer, as a GIF.
#
# Decoding is timed inside the harness (every frame composed, one at a
# time), against the `image` crate; the conversions as whole processes
# against ffmpeg (palettegen and paletteuse for GIF) and gifski, when it is
# on the PATH or at $GIFSKI. What each encoder's GIF is worth is measured by
# bench/pairs/gif-quality.py: its size, and its distance from the source.

# Our PNG writer deflates on threads, and gifski works on all it is given.
bench_pin=set

run_pair() {
  local gifski="${GIFSKI:-gifski}"
  local clip="$data/bunny.mp4"
  [ -f "$clip" ] || curl -sSfL -o "$clip" https://test-videos.co.uk/vids/bigbuckbunny/mp4/h264/360/Big_Buck_Bunny_360_10s_1MB.mp4
  local quiet=(ffmpeg -v error -nostdin -y)
  gen "$data/bunny.apng" "${quiet[@]}" -i "$clip" -t 4 -vf "fps=12.5,scale=480:-2:flags=lanczos" -plays 0 -f apng "$data/bunny.apng"
  gen "$data/mandel.apng" "${quiet[@]}" -f lavfi -i "mandelbrot=s=400x300:r=12.5:maxiter=300" -t 3 -plays 0 -pix_fmt rgb24 -f apng "$data/mandel.apng"
  gen "$data/pattern.apng" "${quiet[@]}" -f lavfi -i "testsrc2=s=480x270:r=10" -t 3 -plays 0 -pix_fmt rgb24 -f apng "$data/pattern.apng"
  local shape kind
  for shape in bunny mandel pattern; do
    "$sublime" -q convert "$data/$shape.apng" "$data/$shape.gif" || [ $? = 2 ]
    for kind in gif apng; do
      local file="$data/$shape.$kind" ours crates bytes
      ours="$("$bench" gif-apng frames-ours "$file")"
      crates="$("$bench" gif-apng frames-crates "$file")"
      bytes="$(echo "$ours" | awk '{print $2}')"
      local our_seconds crate_seconds
      our_seconds="$(echo "$ours" | awk '{print $3 / 1000}')"
      crate_seconds="$(echo "$crates" | awk '{print $3 / 1000}')"
      row "$kind frames, $shape ($(echo "$ours" | awk '{print $1}') frames, $(mb "$bytes") MB of pixels): decode throughput (MB/s of RGBA)" "$(mbps "$bytes" "$our_seconds")" "$(mbps "$bytes" "$crate_seconds") (image)" "$(pass "$(echo "$our_seconds <= $crate_seconds" | bc -l)")"
    done
    local ours theirs ski=()
    ours="$(time_cmd ours "$sublime" -q convert "$data/$shape.apng" "$data/out-$shape.gif")"
    theirs="$(time_cmd ffmpeg "${quiet[@]}" -i "$data/$shape.apng" -vf "split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=diff_mode=rectangle" "$data/out-$shape-ffmpeg.gif")"
    row "apng -> gif, $shape: wall time (s)" "$(seconds_of "$ours")" "$(seconds_of "$theirs") (ffmpeg, one palette)" "$(pass "$(echo "$(seconds_of "$ours") <= $(seconds_of "$theirs")" | bc -l)")"
    row "apng -> gif, $shape: peak memory (MB)" "$(rss_mb "$(rss_of "$ours")")" "$(rss_mb "$(rss_of "$theirs")") (ffmpeg)" "$(pass "$(echo "$(rss_of "$ours") <= $(rss_of "$theirs")" | bc -l)")"
    ours="$(time_cmd ours "$sublime" -q convert "$data/$shape.gif" "$data/out-$shape.apng")"
    theirs="$(time_cmd ffmpeg "${quiet[@]}" -i "$data/$shape.gif" -plays 0 -f apng "$data/out-$shape-ffmpeg.apng")"
    row "gif -> apng, $shape: wall time (s)" "$(seconds_of "$ours")" "$(seconds_of "$theirs") (ffmpeg)" "$(pass "$(echo "$(seconds_of "$ours") <= $(seconds_of "$theirs")" | bc -l)")"
    row "gif -> apng, $shape: output size (MB)" "$(mb "$(wc -c < "$data/out-$shape.apng")")" "$(mb "$(wc -c < "$data/out-$shape-ffmpeg.apng")") (ffmpeg)" "$(pass "$(($(wc -c < "$data/out-$shape.apng") <= $(wc -c < "$data/out-$shape-ffmpeg.apng")))")"
  done
  python3 bench/pairs/gif-quality.py "$sublime" "$(have "$gifski" && echo "$gifski")" "$data"/{bunny,mandel,pattern}.apng
}
