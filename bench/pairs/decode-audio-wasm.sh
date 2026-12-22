#!/usr/bin/env bash
# `decodeAudio` in the module on long files, by hand under node, for
# DOCS/benchmarks/decode-audio-wasm.md:
#
#   bench/pairs/decode-audio-wasm.sh <directory> [rounds]
#
# Makes, once, in <directory>: an hour of stereo 44.1 kHz sound (a sweep
# under noise) as a WAV, and from it with the command line (our own
# encoders) an MP3 at the default quality (LAME's -V2) and a FLAC. Then decodes each whole, and a
# minute from the middle, in a process of its own pinned to one
# performance core (the lowest numbered core of the highest top
# frequency, as bench/run.sh pins), with the fast module
# (`sublime-fast.wasm`, scripts/check-wasm.sh builds it). Each line is the
# harness's JSON followed by the process's wall time and largest resident
# size.
set -euo pipefail
cd "$(dirname "$0")/../.."
directory=${1:?a directory for the hour of sound}
rounds=${2:-3}
module=wasm/target/wasm32-unknown-unknown/fast/sublime_wasm.wasm
mkdir -p "$directory"

cpu=$(for file in /sys/devices/system/cpu/cpu[0-9]*/cpufreq/cpuinfo_max_freq; do
  [ -r "$file" ] || continue
  number="${file#/sys/devices/system/cpu/cpu}"
  echo "$(cat "$file") ${number%%/*}"
done | sort -k1,1nr -k2,2n | awk 'NR == 1 {print $2}')
pin=()
if [ -n "$cpu" ] && command -v taskset >/dev/null 2>&1; then
  pin=(taskset -c "$cpu")
fi
echo "pinned to cpu ${cpu:-none}"
timed() { /usr/bin/time -f "    wall %e s, resident %M KB" "${pin[@]}" "$@"; }

wav="$directory/hour.wav"
if [ ! -f "$wav" ]; then
  node -e '
    const fs = require("node:fs");
    const rate = 44100, channels = 2, seconds = 3600;
    const frames = rate * seconds, dataBytes = frames * channels * 2;
    const out = fs.openSync(process.argv[1], "w");
    const header = Buffer.alloc(44);
    header.write("RIFF", 0); header.writeUInt32LE(36 + dataBytes, 4); header.write("WAVEfmt ", 8);
    header.writeUInt32LE(16, 16); header.writeUInt16LE(1, 20); header.writeUInt16LE(channels, 22);
    header.writeUInt32LE(rate, 24); header.writeUInt32LE(rate * channels * 2, 28);
    header.writeUInt16LE(channels * 2, 32); header.writeUInt16LE(16, 34); header.write("data", 36);
    header.writeUInt32LE(dataBytes, 40);
    fs.writeSync(out, header);
    let seed = 1, phase = 0;
    const block = 1 << 16, samples = new Int16Array(block * channels);
    for (let at = 0; at < frames; at += block) {
      const count = Math.min(block, frames - at);
      for (let index = 0; index < count; index += 1) {
        const time = (at + index) / rate;
        phase += 2 * Math.PI * (220 + 880 * ((time % 60) / 60)) / rate;
        seed = (seed * 1103515245 + 12345) >>> 0;
        const noise = (seed / 4294967296 - 0.5) * 0.1;
        const value = 0.4 * Math.sin(phase) + noise;
        samples[index * 2] = Math.round(value * 32767);
        samples[index * 2 + 1] = Math.round((0.4 * Math.sin(phase * 1.5) + noise) * 32767);
      }
      fs.writeSync(out, new Uint8Array(samples.buffer, 0, count * channels * 2));
    }
    fs.closeSync(out);
  ' "$wav"
fi
for target in mp3 flac; do
  if [ ! -f "$directory/hour.$target" ]; then
    echo "== making hour.$target with the command line"
    /usr/bin/time -f "    wall %e s" target/release/sublime convert -q "$wav" "$directory/hour.$target"
  fi
done

for file in hour.mp3 hour.flac hour.wav; do
  echo "== $file ($(stat -c %s "$directory/$file") bytes)"
  for round in $(seq "$rounds"); do
    cat "$directory/$file" > /dev/null
    timed node bench/pairs/decode-audio-wasm.mjs "$module" "$directory/$file"
    timed node bench/pairs/decode-audio-wasm.mjs "$module" "$directory/$file" 1800 1860
  done
done
