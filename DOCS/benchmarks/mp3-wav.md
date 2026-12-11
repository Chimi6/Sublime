# MP3 -> WAV

**Latest** (2026-12-10, `feat/mp3`, first run, on a loaded machine: our decoder gives the reference decoder's samples to within one 16-bit step on the ISO conformance streams and agrees with ffmpeg's and mpg123's to 0.05 to 0.07 of a step over a whole song; it decodes at 92.7 MB/s of output on one core against `lame --decode`'s 105.0, ffmpeg's 115.3, mpg123's 175.1 and the minimp3 crate's 189.1, and in a second, busier run at 0.56 times the symphonia crate's speed (FAIL: 0.4 to 0.9 times every other decoder), in 5.0 MB.)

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

## Constraints

- One machine, with other work running on it; speeds are within perhaps
  10%.
- One file, one bitrate. A lower bitrate decodes faster per megabyte of
  output for every decoder.
- Our build has no SIMD written by hand and none is asked of the
  compiler beyond the target's baseline; mpg123 and minimp3 have
  hand-written SSE or AVX.

## Results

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
- **Slow.** Half the speed of the two fast decoders. The transform and
  the synthesis filter are plain loops over tables (a matrix for the 18
  point transform, a recursive 32-point cosine transform, a 512-tap
  window): nothing is vectorised by hand, and the faster decoders'
  versions are. A song still decodes in half a second and a three hour
  podcast in about twenty, in 5 MB whatever the length.
- **Memory.** Constant: a file is scanned once for its length, then
  decoded a frame at a time into a WAV whose header was written first.
