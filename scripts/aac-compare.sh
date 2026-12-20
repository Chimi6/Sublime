#!/usr/bin/env bash
# Measures the AAC decoder against ffmpeg's before any rounding: decodes
# each ADTS file given (all of tests/fixtures/aac when none is) to 32-bit
# floats with ours (the ignored test `dump_floats` in tests/aac_suite.rs)
# and with ffmpeg, and prints each channel's largest difference (in
# 16-bit steps too) and the signal to difference ratio. Needs ffmpeg and
# python3. The figures in DOCS/formats/aac.md come from it.
set -euo pipefail
cd "$(dirname "$0")/.."
export TMPDIR="${TMPDIR:-$PWD/temp/tmp}"
mkdir -p "$TMPDIR"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
if [ "$#" -eq 0 ]; then
  set -- tests/fixtures/aac/*.aac
fi
cargo test --release --quiet --test aac_suite --no-run 2>/dev/null
for input in "$@"; do
  name="$(basename "$input")"
  channels="$(ffprobe -v error -show_entries stream=channels -of csv=p=0 "$input")"
  SUBLIME_AAC_IN="$(realpath "$input")" SUBLIME_AAC_OUT="$work/ours" \
    cargo test --release --quiet --test aac_suite -- --ignored dump_floats >/dev/null 2>&1
  ffmpeg -v error -y -c:a aac -i "$input" -f f32le "$work/theirs"
  python3 - "$work/ours" "$work/theirs" "$channels" "$name" <<'EOF'
import array, math, sys
ours, theirs = array.array("f"), array.array("f")
ours.frombytes(open(sys.argv[1], "rb").read())
theirs.frombytes(open(sys.argv[2], "rb").read())
if sys.byteorder == "big":
    ours.byteswap()
    theirs.byteswap()
channels, name = int(sys.argv[3]), sys.argv[4]
# ffmpeg gives a single channel's HE-AAC as two equal channels: ours,
# one, is held to the first.
ours_channels = 1 if channels == 2 and len(ours) * 2 == len(theirs) else channels
frames = min(len(ours) // ours_channels, len(theirs) // channels)
note = "" if len(ours) // ours_channels == len(theirs) // channels else f" (lengths {len(ours) // ours_channels} and {len(theirs) // channels} frames)"
if ours_channels != channels:
    note += " (one channel, against ffmpeg's first of two)"
print(f"{name}: {frames} frames{note}")
for channel in range(ours_channels):
    worst = signal = noise = 0.0
    for frame in range(frames):
        mine = ours[frame * ours_channels + channel]
        reference = theirs[frame * channels + channel]
        apart = mine - reference
        worst = max(worst, abs(apart))
        signal += reference * reference
        noise += apart * apart
    ratio = "exact" if noise == 0 else f"{10 * math.log10(signal / noise):.1f} dB"
    print(f"  channel {channel}: largest difference {worst:.3e} ({worst * 32768:.4f} of a 16-bit step), signal to difference {ratio}")
EOF
done
