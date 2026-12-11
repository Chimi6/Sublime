# The inputs of the container pairs (mkv-remux, ogg-remux): synthetic
# pictures and sound encoded once by ffmpeg at the length that gives the
# size wanted, under $data/media. Sourced by a pair script after
# bench/pairs/audio-corpus.bash (for `alternated`, `cell`, `memory_cell`).
# A remuxer does not look inside a packet, so what the pictures and the
# sound are matters only through the sizes of the packets and how many
# there are to a megabyte; both are made noisy so the encoders spend
# their bit rate and the packets are the sizes real ones are.
#
# Each is encoded whole. Repeating a short clip by stream copy
# (`ffmpeg -stream_loop`) is quicker and was tried first: the Opus file
# it writes has page positions that fall behind its packets at every
# repeat (opusinfo: "Sample count ahead of granule"), and no remux of a
# damaged file says much about a remuxer.

media_pictures="testsrc2=s=1280x720:r=30,noise=alls=14:allf=t"
media_sound() {
  echo "anoisesrc=c=pink:r=$1:a=0.2:seed=$2[n];sine=f=180:r=$1,tremolo=f=3:d=0.9[s];[n][s]amix=inputs=2,aformat=channel_layouts=stereo"
}

# media_h264 <seconds> <output.mkv> : 1280x720 at 30 frames a second,
# H.264 (x264 ultrafast, a key frame every 60, two B-frames) asked for
# 6.5 Mb/s, with AAC at 128 kb/s, in Matroska.
media_h264() {
  ffmpeg -v error -y -f lavfi -i "$media_pictures" -f lavfi -i "$(media_sound 48000 7)" \
    -t "$1" -c:v libx264 -preset ultrafast -bf 2 -g 60 -b:v 6500k -pix_fmt yuv420p \
    -c:a aac -b:a 128k -metadata title="Bench film" "$2"
}

# media_vp9 <seconds> <output.webm> : the same pictures as VP9 (libvpx
# at its realtime deadline, the quickest setting it has) asked for
# 6.5 Mb/s, with Opus asked for 96 kb/s, in WebM.
media_vp9() {
  ffmpeg -v error -y -f lavfi -i "$media_pictures" -f lavfi -i "$(media_sound 48000 7)" \
    -t "$1" -c:v libvpx-vp9 -deadline realtime -cpu-used 8 -row-mt 1 -g 60 -b:v 6500k -pix_fmt yuv420p \
    -c:a libopus -b:a 96k -metadata title="Bench film" "$2"
}

# media_opus <minutes> <output.opus> : sound that is not silence or one
# tone (pink noise under a tone switched on and off three times a
# second), Opus asked for 96 kb/s in 20 ms packets, with the tags a
# podcast carries.
media_opus() {
  ffmpeg -v error -y -f lavfi -i "$(media_sound 48000 11)" \
    -t "$(($1 * 60))" -c:a libopus -b:a 96k \
    -metadata title="Bench podcast" -metadata artist="Sublime bench" -metadata album="Synthetic" \
    -metadata date=2026 -metadata genre=Podcast "$2"
}

# media_flac <minutes> <output.flac> : the same kind of sound at 16 bits
# and 44.1 kHz, as FLAC (ffmpeg's encoder at its default level).
media_flac() {
  ffmpeg -v error -y -f lavfi -i "$(media_sound 44100 13)" \
    -t "$(($1 * 60))" -c:a flac -sample_fmt s16 \
    -metadata title="Bench FLAC" -metadata artist="Sublime bench" "$2"
}

# Reads files through once, so the first timed command does not pay for
# bringing them into the page cache.
media_warm() { cat "$@" > /dev/null; }

size_of() { wc -c < "$1" | tr -d ' '; }
percent() { awk "BEGIN{printf \"%.3f\", 100 * $1 / $2}"; }

# gate <ours> <reference...> : PASS when ours took no longer than the
# fastest of the references that ran (the tighter peer); n/a when none
# did. tight <ours> <reference...> is the same for peak memory.
gate() {
  local ours="$1" best="" reference; shift
  for reference in "$@"; do
    [ "$reference" = missing ] && continue
    if [ -z "$best" ] || [ "$(echo "$(seconds_of "$reference") < $best" | bc -l)" = 1 ]; then
      best="$(seconds_of "$reference")"
    fi
  done
  if [ -z "$best" ]; then echo "n/a"; else pass "$(echo "$(seconds_of "$ours") <= $best" | bc -l)"; fi
}
tight() {
  local ours="$1" best="" reference; shift
  for reference in "$@"; do
    [ "$reference" = missing ] && continue
    if [ -z "$best" ] || [ "$(rss_of "$reference")" -lt "$best" ]; then
      best="$(rss_of "$reference")"
    fi
  done
  if [ -z "$best" ]; then echo "n/a"; else pass "$(echo "$(rss_of "$ours") <= $best" | bc -l)"; fi
}

# labelled <cell> <tool> : "12.3 (tool)", or the cell alone when it is
# the words for a tool that is not installed.
labelled() {
  case "$1" in n/a*) echo "$1" ;; *) echo "$1 ($2)" ;; esac
}

# standard_rows <direction> <shape> <input bytes> <reference 1> <reference 2> :
# the throughput row and the peak memory row of one direction, from what
# `alternated` left in `timed_ours` and `timed_<reference>`. A reference
# name of `none` leaves "n/a" in its column; an underscore in a name is
# printed as a space. The gate is the faster (or the leaner) of the
# references that ran.
standard_rows() {
  local direction="$1" shape="$2" bytes="$3" first="$4" second="$5"
  local first_timed=missing second_timed=missing
  local first_speed="n/a" second_speed="n/a" first_memory="n/a" second_memory="n/a"
  if [ "$first" != none ]; then
    eval "first_timed=\"\$timed_$first\""
    first_speed="$(labelled "$(cell "$first_timed" "$bytes")" "${first//_/ }")"
    first_memory="$(labelled "$(memory_cell "$first_timed")" "${first//_/ }")"
  fi
  if [ "$second" != none ]; then
    eval "second_timed=\"\$timed_$second\""
    second_speed="$(labelled "$(cell "$second_timed" "$bytes")" "${second//_/ }")"
    second_memory="$(labelled "$(memory_cell "$second_timed")" "${second//_/ }")"
  fi
  row "$direction, $shape ($(mb "$bytes") MB): throughput (MB/s of input)" \
    "$(cell "$timed_ours" "$bytes")" "$first_speed" "$second_speed" \
    "$(gate "$timed_ours" "$first_timed" "$second_timed")"
  row "$direction, $shape: peak memory (MB)" \
    "$(memory_cell "$timed_ours")" "$first_memory" "$second_memory" \
    "$(tight "$timed_ours" "$first_timed" "$second_timed")"
}

# set_command <name> <command...> : `cmd_<name>` for `alternated`, left
# empty (a missing tool) when the command's program is not installed.
set_command() {
  local name="$1"; shift
  local -n target="cmd_$name"
  target=()
  if have "$1"; then target=("$@"); fi
}

# size_row <direction> <input bytes> <extension> <reference 1> <reference 2> :
# what each tool's last timed run wrote (out-<name>.<extension>), as a
# share of the input. A reference of `none` has no file.
size_row() {
  local direction="$1" bytes="$2" extension="$3" first="$4" second="$5"
  local first_cell="$tool_missing" second_cell="$tool_missing"
  [ "$first" = none ] && first_cell="n/a"
  [ "$second" = none ] && second_cell="n/a"
  if [ -f "$data/out-$first.$extension" ]; then
    first_cell="$(percent "$(size_of "$data/out-$first.$extension")" "$bytes") (${first//_/ })"
  fi
  if [ -f "$data/out-$second.$extension" ]; then
    second_cell="$(percent "$(size_of "$data/out-$second.$extension")" "$bytes") (${second//_/ })"
  fi
  row "[extra] $direction: output size (% of the input)" \
    "$(percent "$(size_of "$data/out-ours.$extension")" "$bytes")" "$first_cell" "$second_cell" "n/a"
}

# media_counts <file> : its length and how many packets each stream has.
media_counts() {
  ffprobe -v error -count_packets -show_entries format=duration:stream=codec_name,nb_read_packets -of csv=p=0 "$1" | paste -sd' ' -
}

# load_line <when> : the machine's load averages, on standard error, for
# the results block (the machine is shared).
load_line() { echo "== load $1: $(uptime | sed 's/.*load average: //')" >&2; }

# The checks (SUBLIME_BENCH_CHECK=1 bench/run.sh <pair>): what each
# direction wrote, put to the tools that read it. Nothing is timed.

# stream_hashes <file> [ffmpeg options before -c copy] : the MD5 of each
# stream's packets as ffmpeg reads them, sorted, on one line.
stream_hashes() {
  local file="$1"; shift
  [ "$#" -gt 0 ] || set -- -map 0
  ffmpeg -v error -i "$file" "$@" -c copy -f streamhash -hash md5 - 2>&1 | sed 's/.*MD5=//' | sort | paste -sd' ' - || true
}
# check_row <direction> <check> <1 for pass> <what was seen>
check_row() {
  local result=FAIL
  [ "$3" = 1 ] && result=PASS
  echo "| $1 | $2 | $result | $4 |"
}
# check_decodes <direction> <file> [what the file is] : ffmpeg decodes
# every packet and says nothing.
check_decodes() {
  local said
  said="$(ffmpeg -v error -i "$2" -f null - 2>&1)" || true
  if [ -z "$said" ]; then
    check_row "$1" "ffmpeg decodes ${3:-the output} without a message" 1 "nothing printed"
  else
    check_row "$1" "ffmpeg decodes ${3:-the output} without a message" 0 \
      "$(echo "$said" | wc -l | tr -d ' ') lines, the first: $(echo "$said" | head -n 1 | tr '|' '/')"
  fi
}
# check_hashes <direction> <what is compared> <hashes wanted> <hashes got>
check_hashes() {
  if [ -n "$3" ] && [ "$3" = "$4" ]; then
    check_row "$1" "stream MD5s equal $2" 1 "$4"
  else
    check_row "$1" "stream MD5s equal $2" 0 "wanted $3, got $4"
  fi
}
# check_matroska <direction> <file> : mkvmerge identifies it with no
# errors and no warnings, and mkvinfo reads it.
check_matroska() {
  local counts lines
  if ! have mkvmerge; then check_row "$1" "mkvmerge -J: no errors, no warnings" 0 "$tool_missing"; return; fi
  counts="$(mkvmerge -J "$2" | python3 -c 'import json, sys
found = json.load(sys.stdin)
print(len(found["errors"]), "errors,", len(found["warnings"]), "warnings,", len(found["tracks"]), "tracks")
for line in found["errors"] + found["warnings"]:
    print(line)' | paste -sd';' -)" || true
  case "$counts" in
    "0 errors, 0 warnings,"*) check_row "$1" "mkvmerge -J: no errors, no warnings" 1 "$counts" ;;
    *) check_row "$1" "mkvmerge -J: no errors, no warnings" 0 "$(echo "$counts" | tr '|' '/')" ;;
  esac
  if lines="$(mkvinfo "$2" 2>&1)"; then
    check_row "$1" "mkvinfo reads it" 1 "$(echo "$lines" | wc -l | tr -d ' ') lines"
  else
    check_row "$1" "mkvinfo reads it" 0 "$(echo "$lines" | tail -n 1 | tr '|' '/')"
  fi
}
# check_ogg <direction> <file> <opusinfo|ogginfo> : the tool reads every
# page and reports no warning and no error; the row quotes the length.
check_ogg() {
  local tool="$3" said complaints length
  if ! have "$tool"; then check_row "$1" "$tool: no warnings, no errors" 0 "$tool_missing"; return; fi
  said="$("$tool" "$2" 2>&1)" || true
  complaints="$(echo "$said" | grep -ciE 'warning|error|invalid|corrupt|missing' || true)"
  length="$(echo "$said" | grep -i 'playback length' | sed 's/^[[:space:]]*//' | paste -sd';' -)"
  if [ "$complaints" = 0 ] && [ -n "$length" ]; then
    check_row "$1" "$tool: no warnings, no errors" 1 "$length"
  else
    check_row "$1" "$tool: no warnings, no errors" 0 \
      "$complaints lines of complaint, the first: $(echo "$said" | grep -iE 'warning|error|invalid|corrupt|missing' | head -n 1 | tr '|' '/'); $length"
  fi
}
