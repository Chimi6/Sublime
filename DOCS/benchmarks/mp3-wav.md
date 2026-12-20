# MP3 -> WAV

**Latest** (2026-12-20, `perf/mp3-decode`: our decoder writes WAV at 302.9 MB/s on one performance core against 1.5.0's 113.8 (2.66 times), minimp3's 228.5 (1.33 times), mpg123's 209.6 (1.45 times), ffmpeg's 139.1 and `lame --decode`'s 125.3: PASS. 2.57 G instructions and 0.72 G cycles of user space where 1.5.0 took 8.01 G and 2.15 G, minimp3 2.13 G and 0.81 G, mpg123 1.48 G and 0.92 G. The samples are within 0.035 of a 16-bit step of 1.5.0's, never more than a step, and as close to ffmpeg's and mpg123's as before; on every core the command line decodes an hour of MP3 to WAV in 0.50 s, 3.5 times its own speed on one core. How far this is from what the machine allows: `mp3-decode-limits.md`.)

## Purpose

The decoder of the MP3 pair (the encoder is `wav-mp3.md`): our own, for
MPEG-1, 2 and 2.5 Layer III. A decoder is judged on whether its output
is the reference decoder's, then on time and memory.

## Reference

Correctness: the reference decoder's output for the conformance streams
of ISO/IEC 11172-4 and 13818-4, as tests (`tests/mp3_suite.rs`,
`DOCS/formats/mp3.md`), and, here, three other decoders on a real file.
Speed: `mpg123` 1.34.1 and the `minimp3` crate (the C library through
its Rust binding, compiled into the bench binary) are the fast ones and
the pass line; `lame --decode` (LAME 3.100, an old mpglib inside),
`ffmpeg` 8.1.3 and the `symphonia` crate are listed beside them.

## Accuracy

The standard calls a decoder fully accurate when the root mean square
of its difference from the reference is under 2^-15 / sqrt(12) of full
scale (0.29 of a 16-bit step) and no sample is further than 2^-14 (two
steps). On the conformance streams ours is 0.01 to 0.11 of a step and
never more than one step away, against references that are themselves
rounded to 16 bits; the tests hold it to that. "Bits" below is the
depth at which the measured difference would be rounding alone (16 at
0.29 of a step): a figure for two 16-bit outputs compared with each
other, so it says the two agree, not how many bits either has.

## Inputs

`rock-1644` of the audio corpus (4 min 41 s, 16-bit 44.1 kHz stereo)
encoded by `lame -V2`: 6.6 MB of MP3, 47.3 MB of WAV.

## Method

`bash bench/pairs/wav-mp3.bash <recordings> <sublime> <sublime-bench>`
(its last table). Three rounds, the decoders in turn within a round,
the median; one core by `taskset`. Throughput is megabytes of WAV
written a second, the whole process. Every decoder writes a 16-bit WAV.
Ours, LAME's and (given LAME's description frame) ffmpeg's cut the
encoder's padding; mpg123 does too.

**Pass line.** mpg123 and minimp3, on one core.

From 2026-12-20 also `bash bench/pairs/mp3-decode.bash <file.mp3>
<sublime> <sublime-bench> [other-sublime]`: the decoders in turn within
each of nine rounds, pinned to one core, the median; then each three
times under `bench/pairs/counters.py` (user-space instructions and
cycles from the processor's counters, which a loaded machine moves
little), the median.

## Constraints

- One machine, with other work running on it; speeds are within perhaps
  10%.
- One file, one bitrate. A lower bitrate decodes faster per megabyte of
  output for every decoder.
- Our build has no SIMD written by hand and none is asked of the
  compiler beyond the target's baseline; mpg123 and minimp3 have
  hand-written SSE or AVX.

## Results

### 2026-12-20, `perf/mp3-decode`

Machine: Intel Core i7-13700K, Linux 7.2.7, rustc 1.100.1; the
decoders pinned to core 2 (a performance core). Other agents' builds
and tests ran throughout (load average 7 to 60); the table is a sitting
of nine rounds at a load average of 7 to 9 whose rounds agree within 3%
(one disturbed round in nine for minimp3 and lame). The cycles are from
a quieter sitting a minute before (the instructions are the same in
both); 1.5.0 is `feat/audio-1.6` at 04a241a's decoder (unchanged since
1.5.0), built the same way.

| Decoder | MB/s of WAV | User instructions | User cycles | Cycles a sample |
|---|---|---|---|---|
| ours, this branch | **302.9** | 2.568 G | 0.715 G | 28.9 |
| ours, 1.5.0 | 113.8 | 8.013 G | 2.148 G | 86.7 |
| minimp3 (crate) | 228.5 | 2.130 G | 0.814 G | 32.8 |
| mpg123 1.34.1 | 209.6 | 1.483 G | 0.921 G | 37.2 |
| ffmpeg 8.1.3 | 139.1 | 2.911 G | 1.266 G | 51.1 |
| lame --decode 3.100 | 125.3 | 4.459 G | 1.845 G | 74.4 |

**PASS**: 1.33 times minimp3, 1.45 times mpg123 (and 2.18 times ffmpeg,
2.42 times LAME, 2.66 times 1.5.0), on one core.

Ours against the others over the whole file (24,784,200 samples; the
same 12,392,100 frames from each):

| Against | Root mean square (16-bit steps) | Largest difference | Bits |
|---|---|---|---|
| ffmpeg | 0.0729 | 1 | 18.0 |
| mpg123 | 0.0477 | 1 | 18.6 |
| lame --decode | 0.4815 | 2 | 15.3 |
| 1.5.0 | 0.0354 | 1 | 19.0 |

What changed, each step measured alone (user-space instructions and
cycles on this file; every step but the inverse transform's FFT gives
1.5.0's samples to the bit):

| Step | Instructions | Cycles |
|---|---|---|
| 1.5.0 | 8.01 G | 2.16 G |
| The synthesis filter's 32-point cosine transform over a granule's 18 steps side by side, not once a step (it recursed on single values: a third of the time) | 4.55 G | 1.46 G |
| A sample rounded to 16 bits by the float's bits (`roundf` is a library call on the x86-64 baseline) | 3.77 G | 1.31 G |
| A Huffman pair's signs put on without a branch | 3.88 G | 1.11 G |
| The long inverse transform as a 9-point complex FFT on rows across the subbands (it was an 18 by 18 matrix, a subband at a time) | 3.24 G | 0.95 G |
| Rounding without a saturating conversion; the cube roots of the table found once they stop changing | 3.08 G | 0.89 G |
| The Huffman codes read from a word of bits held ahead | 3.14 G | 0.80 G |
| Two channels' (or a mono frame's two granules') matrixing at once over 36 lanes; the window keeps 33 of each step's 64 values and sums outputs `j` and `32 - j` together | 2.82 G | 0.78 G |
| `decodeAudio`'s planes written directly (no change here) | 2.83 G | 0.75 G |
| The last three halvings of the cosine transform with every value of a lane held at once | 2.64 G | 0.73 G |
| A table entry with the pair's whole length, so the next code does not wait for the signs | 2.52 G | 0.71 G |
| Not a number rounded as 1.5.0 rounded it (the tests hold it) | 2.57 G | 0.72 G |

**Every core.** The command line decodes a file in stretches of 64
frames on up to eight threads, each primed with the bit reservoir's
bytes and warmed up on the granule before (`DOCS/formats/mp3.md`), and
writes the stretches in order while the next ones decode: the same
samples to the bit. An hour of MP3 (the browser benchmark's
`hour.mp3`: LAME at 192 kb/s, 86.4 MB) to WAV on standard output, sent
to `/dev/null`:

| | Wall | User | Peak memory |
|---|---|---|---|
| 1.5.0, one core | 7.65 s | 5.79 s | 6.4 MB |
| this branch, one core | 1.74 s | 1.72 s | 6.6 MB |
| this branch, every core (eight threads) | 0.50 s (1.27 GB/s of WAV) | 2.41 s | 25 MB |

The one thread that turns the samples to 16 bits and writes them, 13%
of the work on one core, is what holds every core at 3.5 times one.
The rounds at a load average of 30 and more took 0.5 to 21 s: a thread
the system holds back holds its stretch, and the batch waits for it
(each thread takes the next stretch left, so a slow one takes fewer).

### 2026-12-10, `feat/mp3`, first run

Machine: Intel Core i7-13700K, Linux, rustc 1.100.1; load average 5 to
11 while it ran.

| Target | Ours | lame --decode | ffmpeg | mpg123 | minimp3 (crate) | symphonia (crate) | Result |
|---|---|---|---|---|---|---|---|
| mp3 -> wav, rock-1644 at -V2 (6.6 MB to 47.3 MB): throughput (MB/s of output) | 92.7 | 105.0 | 115.3 | 175.1 | 189.1 | not run | FAIL (0.49x minimp3, 0.53x mpg123, 0.80x ffmpeg, 0.88x lame) |
| mp3 -> wav: peak memory (MB) | 5.0 | 5.3 | 69.4 | 3.6 | 12.1 | not run | FAIL against mpg123 (1.4x); the minimp3 binding holds the file |

The same again with the symphonia crate, on a busier machine (load
average 9 to 11; every decoder about a quarter slower):

| Target | Ours | lame --decode | ffmpeg | mpg123 | minimp3 (crate) | symphonia (crate) | Result |
|---|---|---|---|---|---|---|---|
| mp3 -> wav: throughput (MB/s of output) | 63.0 | 78.8 | 87.5 | 139.0 | 147.7 | 112.6 | FAIL (0.43x minimp3, 0.45x mpg123, 0.56x symphonia, 0.72x ffmpeg, 0.80x lame) |
| mp3 -> wav: peak memory (MB) | 5.2 | 5.5 | 69.6 | 3.4 | 11.7 | 6.2 | FAIL against mpg123 (1.5x) |

Ours against each other decoder over the whole file, sample for sample
(24.8 million samples; every decoder gives the same 12,392,100 frames):

| Against | Root mean square (16-bit steps) | Largest difference | Bits |
|---|---|---|---|
| ffmpeg | 0.0729 | 1 | 18.0 |
| mpg123 | 0.0479 | 1 | 18.6 |
| lame --decode | 0.4817 | 2 | 15.3 |

## What the numbers show

- **Correct.** The differences from ffmpeg and mpg123 are rounding: no
  sample more than one step apart. `lame --decode` is the outlier (its
  own decoder is further from the other two than we are).
- **Fast** (2026-12-20). A third faster than minimp3 and nearly half
  again mpg123, on the baseline x86-64 build with no SIMD written by
  hand: the transforms are written so that the compiler runs each step
  over four lanes (rows across the subbands, columns of 36 steps), and
  the two transforms that were tables (an 18 by 18 matrix, a recursive
  cosine transform on one value at a time) are an FFT and a transform
  over all of a granule's steps at once. Where the time goes now and
  how far the machine would let it go: `mp3-decode-limits.md` (Huffman
  decoding a quarter to a third, the synthesis window a fifth).
- **Memory.** On one core, constant as before: a file is scanned once
  for its length, then decoded a frame at a time into a WAV whose
  header was written first. On every core, the stretches in flight:
  25 MB for eight threads, whatever the length.
