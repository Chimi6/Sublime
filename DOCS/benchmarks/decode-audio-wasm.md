# Audio decoded a chunk at a time in the module

**MP3** (2026-12-20, `perf/mp3-decode`): `decodeAudio` of the hour's MP3 in a worker, the fast module, takes 2.26 to 2.33 s in headless Chrome 158 against `decodeAudioData`'s 4.79 to 9.85 s and this module's 6.26 to 6.56 s before; in Firefox 162, 2.67 to 2.90 s against 6.08 to 6.16 s and 7.50 to 8.47 s; under node, 2.10 to 2.16 s against 5.73 to 5.76 s. Faster than the browsers' own decoder by twice or more, in a fifth of its memory. See the first block.

**In browsers** (2026-12-19, `fix/decode-audio`, headless Chrome for Testing 158.0.8127.107 kept to the performance cores): an hour of stereo 44.1 kHz decoded by `decodeAudio` in a worker (the fast module) takes 6.1 s of MP3, 2.4 s of FLAC and 0.8 s of WAV, against `decodeAudioData` at the file's rate 4.5 to 4.8 s, 3.4 s and 2.1 s; copied into one `Float32Array` a channel and made an `AudioBuffer`, 6.9 s, 3.3 s and 1.7 s. `decodeAudio` peaks at 0.4 to 0.6 GB for the browser's processes against 3.1 to 3.8 GB for `decodeAudioData`. 1.5.0's loader never finished the FLAC or the WAV in a worker (its BYOB reads of the `Blob` stopped settling); the gap LimeKit saw in Chrome is the scheduler's (left to it on this loaded machine the same MP3 took 15 to 29 s; 10.4 s on the efficiency cores alone), not the loader's. Firefox 162: 6.9 s, 2.6 s and 1.2 s against `decodeAudioData`'s 6.0 s, 5.2 s and 8.3 s.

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

### 2026-12-20, `perf/mp3-decode`: the MP3 decoder

The MP3 decoder made fast (`DOCS/benchmarks/mp3-wav.md` has what
changed and the command line's numbers): the fast module of this branch
against the same built from `feat/audio-1.6` (the 1.5.0 decoder), both
by `scripts/check-wasm.sh`'s commands, on the hour's MP3 of the browser
section below (`hour.mp3`, LAME at 192 kb/s, 86,401,611 bytes).

**Browsers** (`bench/pairs/decode-audio-browser/run.mjs temp/bench
<browser> 1 native,drop hour.mp3`, then `drop` with the module before
in its place; two rounds, in turn; `BENCH_CPUS=0-15`; load average 4
to 7, other agents' tests running):

| Browser | `decodeAudioData` | `decodeAudio` (`drop`), this branch | `decodeAudio`, before | Peak |
|---|---|---|---|---|
| Chrome for Testing 158.0.8127.107 | 9.85, 4.79 s | **2.26, 2.33 s** | 6.26, 6.56 s | 3.3 GB against 0.63 to 0.65 GB |
| Firefox 162.0.1 | 6.08, 6.16 s | **2.67, 2.90 s** | 7.50, 8.47 s | 2.4 GB against 0.87 to 0.88 GB |

`decodeAudioData` decodes on threads of the browser's (FFmpeg); the
module on one, the worker's. Its first round in Chrome came while the
machine's load was falling from 20.

**Node** (`bench/pairs/decode-audio-wasm.mjs`, pinned to core 2, the two
modules in turn, at a load average under 5): 2.10 to 2.16 s (1,670 to 1,710
times real time) against 5.73 to 5.76 s (2.7 times). Later rounds at a
load average of 20 to 180 kept the ratio (5.0 to 7.9 s against 15.2 to
22.5 s).

**Where the module's time goes** (`node --cpu-prof`, a build with its
name section and the decoder's stages kept out of line): Huffman
decoding 32%, the synthesis window 16%, the synthesis's cosine
transform 14%, the inverse transforms with their turns between rows and
columns 12% (and 6% more in the window and transform of rows),
scalefactors and requantisation 6%, the loader's JavaScript 5%.
Hand-written SIMD kernels for the window and for the last halvings of
the cosine transform gave nothing over the vectoriser's code
(`DOCS/benchmarks/wasm.md`, Rejected), so none is kept: what made the
module fast is the same as what made the command line fast, the
transforms written over rows of subbands and columns of steps that the
compiler runs four lanes at a time, here with `simd128`.

### 2026-12-19, `fix/decode-audio`: browsers

LimeKit measured 1.5.0 in Brave (flatpak, which runs wasm without the
trap handler, on a loaded machine) at 2 to 3 times `decodeAudioData`
(MP3 24.9 s against 11.5 s, FLAC 7.9 against 5.3, WAV 7.0 against
2.4), and Firefox at about it. This finds out where the time went in
Chrome itself and measures the fixes.

**Method.** `bench/pairs/decode-audio-browser/run.mjs temp/bench <browser>`
serves the page, the loaders, the modules and the files on 127.0.0.1
only (cross-origin isolated), and opens `page.html` once a case, a
fresh profile each, headless; it samples the proportional set size of
every process of the browser every 100 ms (the peak is in the tables:
the browser's own 0.25 to 0.4 GB included). The files are an hour of
stereo 44.1 kHz made with ffmpeg (a sweep and a tone under pink noise):
`hour.mp3` (LAME 192 kb/s, 86,401,611 bytes), `hour.flac` (452,081,605),
`hour.wav` (635,040,078). Each is fetched into a `Blob` first, not
timed. Cases: `native`, `decodeAudioData` on an `OfflineAudioContext`
at 44.1 kHz on the page, `arrayBuffer()` included; `drop`,
`decodeAudio` in a module worker on the fast module, each chunk let go;
`copy`, the same with every chunk copied into one `Float32Array` a
channel (sized from `probeAudio`), sent to the page and made an
`AudioBuffer` (`copyToChannel`), all timed; `page`, `decodeAudio` on the
page's own thread (the plain loader); `stages`, `drop` with each call
on the module timed apart; `threads-drop` and `threads-busy`, the
threaded loader from the page, the second with the page busy 40 ms of
every 50. `BENCH_LOADERS=<dir>` serves 1.5.0's loaders instead, and
`BENCH_CPUS=0-15` keeps the browser to the performance cores
(`taskset`): the machine was in use by other builds throughout (load
average 6 to 42), and left to the scheduler the same case varied
threefold.

**Where 1.5.0's time went in Chrome** (unpinned, the loaded machine):

| | `stages` | the module's steps | the rest: reads of the `Blob` and the loader |
|---|---|---|---|
| MP3 | 15.6 to 29.0 s | 12.3 to 27.3 s | 1.7 to 4.4 s (84 reads) |
| WAV | 13.2 s | 2.6 s | 10.5 s (607 reads) |

The module's steps, kept to the performance cores, take 6.1 s for the
MP3 (10.1 s on the efficiency cores alone; node, pinned, 6.5 to 8.7 s on
the same loaded machine): Chrome runs the module as fast as node does,
and the slowness was where the worker ran and what else ran there.
`--js-flags=--no-wasm-dynamic-tiering` changed nothing (14.9 to 19.7 s
of steps), so it is not the module waiting to be optimised. The reads
were the rest: each read of a `Blob` is a round trip to the browser's
process, 17 ms apiece on the loaded machine for the WAV, though 86 MB
read back to back took 0.07 to 0.17 s in any way (`arrayBuffer`, BYOB,
`FileReaderSync`, at 1 or 4 MiB: mode `reads`). And 1.5.0's BYOB reads
sometimes never settled: in a worker the FLAC stopped at chunk 2,332 of
2,423 and stayed there, the WAV likewise, and the WAV on the page; the
first try at blocks, still BYOB, stopped the MP3 on the page at chunk
498. `arrayBuffer()` and `FileReaderSync` have not stopped once in the
runs since (some forty).

**After** (`fix/decode-audio`: 4 MiB blocks read ahead, `FileReaderSync`
in a worker, `arrayBuffer()` on a page), Chrome kept to the performance
cores, two rounds:

| Hour of | `decodeAudioData` | `drop` (worker) | `copy` (to an `AudioBuffer`) | `page` | 1.5.0 `drop` | 1.5.0 `page` |
|---|---|---|---|---|---|---|
| MP3 | 4.53, 4.82 s; 3.1 GB | 6.13, 6.14 s; 0.53 GB | 6.87, 6.88 s; 3.9 to 4.1 GB | 6.12, 6.13 s; 0.45 GB | 6.46 s | 6.24 s |
| FLAC | 3.38, 3.47 s; 3.1 GB | 2.41, 2.43 s; 0.53 to 0.57 GB | 3.28, 3.32 s; 3.9 GB | 2.45, 2.46 s; 0.40 GB | never ended | 2.64 s |
| WAV | 2.05, 2.08 s; 3.6 to 3.8 GB | 0.78, 0.79 s; 0.51 to 0.54 GB | 1.69, 1.70 s; 4.0 GB | 0.77, 0.79 s; 0.40 GB | never ended | never ended |

- `stages` after: the MP3's reads and the loader 0.05 s of 6.3, the
  FLAC's 0.25 of 2.5, the WAV's 0.34 of 0.83 (160 reads of 4 MiB).
- `copy` is `drop` and the copies: about 0.4 s into the arrays, 0.3 s
  to make the `AudioBuffer`. Its memory is the two copies of the hour
  (1.27 GB each, the arrays and the `AudioBuffer`), as `decodeAudioData`
  holds one and its working.
- `decodeAudioData` decodes on threads of the browser's own (FFmpeg):
  for MP3 it is ahead, as LimeKit found; for FLAC and WAV `decodeAudio`
  is.

**Firefox** 162.0.1 (the flatpak, headless, kept to the performance
cores, one round), where a read of a `Blob` was always cheap:

| Hour of | `decodeAudioData` | `drop` (worker) | `copy` | `stages`: steps, the rest | 1.5.0 `drop` |
|---|---|---|---|---|---|
| MP3 | 5.96 s; 2.5 GB | 6.86 s; 0.94 GB | 8.03 s; 4.2 GB | 6.73 s, 0.07 s | 7.00 s |
| FLAC | 5.20 s; 2.5 GB | 2.58 s; 0.95 GB | 3.66 s; 4.5 GB | 2.29 s, 0.32 s | 2.57 s |
| WAV | 8.26 s; 3.0 GB | 1.21 s; 0.90 GB | 2.21 s; 4.4 GB | 0.71 s, 0.43 s | 1.09 s |

The same in both loaders, within the noise: Firefox's reads of a `Blob`
cost little whether a megabyte or four at a time, and its BYOB reads
never stalled.

**The threaded loader** (Chrome kept to the performance cores; 8
threads, 19 workers):

| Hour of | `threads-drop` before, after | `threads-busy` before, after | Peak before, after |
|---|---|---|---|
| MP3 | 6.34 s, 6.29 s | 30.4 s, 6.31 s | 0.45 to 0.57 GB, 0.46 to 0.66 GB |
| FLAC | 2.93 s, 2.49 s | 14.1 s, 4.81 s | 0.57 to 0.67 GB, 0.51 to 0.76 GB |

Under node (`taskset -c 16-23`, the hour's MP3, `openAsBlob`, which
node cannot send to a worker, so read on the page's side as the worker
asks): plain loader 9.2 s before, 8.9 s after, peak resident 182 and
164 MB; threaded 9.4 and 8.8 s, peak 368 and 375 MB over a baseline of
255 MB with its workers started; with the page's thread busy 40 ms of
every 50, 41.5 s before and 10.2 s after, peak 365 and 380 MB. The
threaded loader's extra memory is its workers (each an engine of its
own), not the decoding: the decoding holds 8 MiB of chunks at most in
flight and a 4 MiB block.

commit: the branch's `a43b370` (the loaders as committed there; the runs were made from the working tree before it, the same files) (and 1.5.0's loaders, `04a241a`, for
"before"), the modules built by `scripts/check-wasm.sh`
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K (performance cores 0 to 15), files on btrfs on an NVMe drive, 31 GB of memory of which 21 GB in use and 22 GB of swap
browsers: Google Chrome for Testing 158.0.8127.107; Mozilla Firefox 162.0.1 (flatpak)
load average during the runs: 6 to 42 (other builds)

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

Not measured here: a browser (the browsers section above, later); a phone.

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
