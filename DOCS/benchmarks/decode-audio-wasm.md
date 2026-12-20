# Audio decoded a chunk at a time in the module

**Latest** (2026-12-19, `perf/audio-decode`: ten minutes of Opus decode 1.30 to 1.45 times as fast as in 1.5.0 and AAC 1.28 times, in the fast module; see the last block. Before, `feat/decode-audio`, the fast module under node 26, pinned to one performance core): `decodeAudio` decodes an hour of stereo MP3 (61.5 MB) in 5.2 to 5.3 s, about 690 times real time, an hour of FLAC (330 MB) in 2.0 s and an hour of 16-bit WAV (635 MB) in 0.47 s, never holding more than 2 MiB of the file; the module's memory ends at 5.6 to 5.9 MB whatever the file. A minute from the middle takes 0.14 s of MP3 (32.5 MB read: the frame headers before it), 0.07 s of FLAC (8.1 MB read) and 0.02 s of WAV (12.6 MB).

## Purpose

What `sublime.decodeAudio` costs on files of an hour, the length
LimeKit's Audio Studio opens: the time to decode them whole and to
decode a minute from their middle, and the memory it takes. The page
used `decodeAudioData`, which holds the whole file as floats at the
context's rate (1.27 GB for this hour at 44.1 kHz, more at 48 kHz) and
decodes it at once before showing anything.

## Reference

None that runs the same way: `decodeAudioData` is a browser's and was
not measured. The hour's PCM is 1.27 GB as 32-bit floats; that is the
line the memory below stands against.

## Method

`bench/pairs/decode-audio-wasm.sh temp/bench 2`. It writes an hour of
stereo 44.1 kHz 16-bit sound (a sweep from 220 to 1,100 Hz every minute
under noise at -26 dB) as `hour.wav`, and from it with the command line
(our own encoders, at their defaults) `hour.mp3` (LAME's `-V2`, a Xing
frame with the frame count; 13.7 s to encode) and `hour.flac` (1.2 s).
Each decode runs in a process of its own (`bench/pairs/decode-audio-wasm.mjs`,
the fast module, `sublime-fast.wasm` as `scripts/check-wasm.sh` builds
it) under `taskset -c 8`, the input in the page cache: `probeAudio`,
then `decodeAudio` behind `{ size, read }` (node's `readSync` into one
buffer used again, as the loader reads a `Blob`), chunks of 65,536
frames handed to a callback that looks at one sample and lets the chunk
go. "Module" is the size of its `WebAssembly.Memory` before and after;
"process" the largest resident size `time` saw, node's own 75 MB
included.

## Results

### 2026-12-19, `feat/decode-audio`

Two rounds; where they differ, both are given.

| File | Whole: time (real time) | First chunk | Read, most held | Module before, after | Process | A minute from 30:00: time, read |
|---|---|---|---|---|---|---|
| `hour.mp3` (61,503,145 bytes) | 5.18 to 5.28 s (681 to 695x) | 15 to 16 ms | the file once (60 reads), 2,097,152 | 1.8 MB, 5.7 MB | 153 to 165 MB | 0.136 to 0.138 s, 32.5 MB |
| `hour.flac` (330,078,510 bytes) | 2.00 to 2.01 s (1,790x) | 6 ms | the file once (316 reads), 2,097,152 | 1.8 MB, 5.8 MB | 149 to 160 MB | 0.069 s, 8.1 MB |
| `hour.wav` (635,040,044 bytes) | 0.465 s (7,740x) | 1 to 4 ms | the file once (607 reads), 2,097,152 | 1.8 MB, 5.8 MB | 160 to 161 MB | 0.017 s, 12.6 MB |

- 158,760,000 frames in 2,423 chunks for each whole file, 2,646,000 in
  41 for each minute; `probeAudio` took 2.8 to 3.3 ms and read the
  file's first megabyte.
- The module holds two slices of 1 MiB at most (the step under way and
  the one before), and a chunk of 65,536 frames (512 KB); nothing in it
  grows with the file.
- The process's 150 to 165 MB is node's 75 MB, the chunks handed to the
  callback and not yet collected, and the read buffer.
- A minute of MP3 reads the file up to it: the frames are counted from
  their headers, undecoded, from the start (exact; the Xing table of
  contents is a hundred points). FLAC bisects to it (the file has no
  seek table) and WAV computes where it is.

commit: 0fdd8b5, with the modules built by `scripts/check-wasm.sh`
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K, files on btrfs on an NVMe drive
load average at the start of the run: 4.36 8.15 6.51 (the machine was in use)

Not measured: a browser, where a `File` is read through `Blob.slice`
and a BYOB reader, and `decodeAudioData` beside it; a phone.

### 2026-12-19, `perf/audio-decode`: the Opus and AAC decoders

The fast module of 1.5.0 (04a241a, built by `scripts/check-wasm.sh`'s
commands) against this branch's, `decodeAudio` of a whole file by
`bench/pairs/decode-audio-wasm.mjs` under node 26, pinned to core 2, the
two modules in turn within each round (three rounds for opus-128k and
Vorbis, five for the others); the harness's decode time, the median. The
files are those of `DOCS/benchmarks/ogg-wav.md` (9 min 38 s of music)
and `aac-music.m4a` of `DOCS/benchmarks/aac-wav.md`. The machine was
shared (load average 5 to 20 over the rounds; the AAC rounds moved by
half, the others by a few percent).

| File | 1.5.0 | This branch | Speed-up |
|---|---|---|---|
| opus-128k (CELT) | 1.747 s (331x real time) | 1.202 s (481x) | 1.45x |
| opus-24k-speech (SILK, hybrid) | 1.389 s | 1.068 s | 1.30x |
| aac-music (AAC-LC, 128 kb/s) | 0.676 s | 0.529 s | 1.28x |
| vorbis-q5 | 0.637 s | 0.629 s | the same (not changed) |

Frames, bytes held (2 MiB at most) and the module's memory are the same
for both. The module decodes to floats, so AAC's change here is the
transform's (the long block in one pass, the FFT's twiddles in order),
not the rounding to 16 bits. The threaded module carries the same
decoders (its `decodeAudio` runs on the conversion worker) and was not
timed separately. Module sizes: `sublime.wasm` 4,016,236 -> 4,022,260
bytes (+6,024), fast 6,651,446 -> 6,664,787 (+13,341), threaded
6,301,630 -> 6,315,193 (+13,563), all within budget.
