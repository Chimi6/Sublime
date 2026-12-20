# AAC and ALAC -> WAV

**Latest** (2026-12-19, `perf/audio-decode`: ten minutes of AAC-LC at
128 kb/s from M4A to WAV in 0.39 s against ffmpeg's 0.49 (1.26x; 0.57 s
and 0.86x before), and the same encoder on ten minutes of music in 0.37
against 0.48 (1.30x); 6.7 MB of memory against ffmpeg's 70. Output byte
for byte as before. First run, `feat/aac-alac-decode`: 0.89x from M4A,
0.92x from ADTS, 1.00x on libfdk_aac, ALAC 0.98x.)

## Purpose

The decoders of the `aac` and `m4a` pairs (`src/io/aac`, `src/io/alac`,
`src/converters/m4a.rs`): ours, judged first on whether the samples are
the reference decoder's (`DOCS/formats/aac.md`, `alac.md`), then on time
and memory.

## Reference

`ffmpeg` 8.1.3 (its native AAC and ALAC decoders), one thread
(`-threads 1`), writing a 16-bit WAV as ours does.

## Inputs

Made by hand (not in `bench/`): ten minutes of 44.1 kHz stereo, two
slowly bending tones a channel, clicks every half second and pink noise
(`ffmpeg -f lavfi aevalsrc ... anoisesrc`), 105.8 MB of 16-bit WAV,
encoded as:

- `aac10.m4a`: ffmpeg's AAC encoder at 128 kb/s, 9.8 MB.
- `aac10.aac`: the same stream in ADTS (`-c copy -f adts`).
- `fdk10.m4a`: libfdk_aac at 256 kb/s, 19.3 MB.
- `alac10.m4a`: ffmpeg's ALAC encoder, 68.3 MB.

## Method

Three rounds, every command in turn within a round, the median; each
pinned to one performance core (`taskset -c 2`); the whole process timed
and its peak memory taken by `/usr/bin/time`. Ours:
`sublime convert <input> out.wav`; ffmpeg:
`ffmpeg -v error -threads 1 -y -i <input> -f wav out.wav`. Both write
the 105.8 MB WAV to the same tmpfs.

**Pass line.** ffmpeg, on one core.

## Constraints

- One machine with other work on it (load average 4 to 6); the three
  rounds of each command were within 2% of each other.
- One synthetic signal. A real recording at the same bitrate spends its
  bits differently, but the decoder's work per frame is much the same.
- Whole-process times: writing the WAV is part of both.

## Results

### 2026-12-19, `feat/aac-alac-decode`, first run

Machine: Intel Core i7-13700K, Linux, rustc 1.100.1. Built on 8442bd1
with this branch's changes.

| Target | Ours | ffmpeg | Result |
|---|---|---|---|
| m4a (AAC-LC, 128 kb/s) -> wav, 10 min: seconds | 0.54 | 0.48 | FAIL (0.89x) |
| aac (ADTS, the same stream) -> wav: seconds | 0.53 | 0.49 | FAIL (0.92x) |
| m4a (libfdk_aac, 256 kb/s) -> wav: seconds | 0.57 | 0.57 | PASS (1.00x) |
| m4a (ALAC, 16-bit) -> wav: seconds | 1.20 | 1.18 | PASS within noise (0.98x) |
| peak memory, every row (MB) | 5.6 to 6.6 | 71.0 to 72.2 | PASS |

Samples, against ffmpeg's: AAC within one 16-bit step everywhere (34,120
of 52.9 million samples one step apart, rounding); ALAC identical, and
identical to the WAV it was encoded from. Ours gives 52,920,000 samples
(the edit list's length); ffmpeg 320 more (it keeps the encoder's
padding at the end).

Where the time goes was not profiled. The filterbank is a plain radix-2
FFT of complex `[f32; 2]` pairs with no vector code written by hand;
ffmpeg's has SIMD. A split-radix or radix-4 FFT is the first thing to
try.

### 2026-12-19, `perf/audio-decode`

Machine as above, shared with other work (load average 7 to 8 for these
rows). `aac10.m4a` made again by the recipe above (9.8 MB, the same
size), and `aac-music.m4a`: ten minutes of the music of
`DOCS/benchmarks/ogg-wav.md` (the corpus's 16-bit recordings joined) by
ffmpeg's AAC encoder at 128 kb/s, 9.5 MB. Seven rounds, the three
commands in turn within each, pinned to core 2, the median; CPU is user
plus system time. Instructions and cycles are the processor's counters
of user space for the whole process (`perf_event_open`), which do not
move with the load.

| Input | Ours, 1.5.0 | Ours, now | ffmpeg | Result |
|---|---|---|---|---|
| aac10 (synthetic): wall | 0.57 s | 0.39 s | 0.49 s | PASS (1.26x; 0.86x before) |
| aac10: CPU | 0.57 s | 0.38 s | 0.48 s | |
| aac10: instructions, cycles | 10.08 G, 2.63 G | 5.98 G, 1.89 G | 3.64 G, 1.63 G | |
| aac-music: wall | 0.55 s | 0.37 s | 0.48 s | PASS (1.30x; 0.87x before) |
| aac-music: CPU | 0.55 s | 0.37 s | 0.47 s | |
| aac-music: instructions, cycles | 9.63 G, 2.62 G | 5.72 G, 1.83 G | 3.54 G, 1.63 G | |
| peak memory (MB) | 6.2 to 6.4 | 6.7 | 70.1 to 70.8 | PASS |

The WAVs are byte for byte the ones 1.5.0 writes, on both inputs.

What changed (`src/io/aac`):

- **Rounding** (`reader::to_16_bits`): `f32::round_ties_even` is a call
  into the compiler's library on x86-64's baseline (no SSE4.1 `roundss`),
  which was a tenth of the time. Within 2^22, adding 1.5 * 2^23 leaves the
  integer, rounded ties to even, in the low bits of the float's mantissa;
  it is read from the bits, clamped and counted as clipped as before
  (not-a-number is still silence and counted). A stereo pair is joined
  in one pass where each channel was written with a stride.
- **The long block** (`decode::Filterbank::synthesize`): an
  `OnlyLong` block was unfolded into a 2,048-sample buffer, windowed in
  place, and overlapped; it is unfolded, windowed and overlapped in one
  pass, the same products and sums in the same order. Short, start and
  stop blocks take the old path.
- **The FFT** (`transform::Fft`): each radix-2 pass reads its twiddles
  in order from a table of its own, where it read every `stride`-th of
  one table.

Where the time goes now (sampled, user cycles): reading the spectrum
(Huffman codes, signs and escapes) about 20%, scaling the lines (a table
of x^(4/3) by value) 20%, the FFT 13%, the rest of the transform 9%.
ffmpeg's decoder takes 0.6 of our instructions and 0.86 of our cycles;
its process costs more around them (its start, its threads), so the
whole conversion is faster here. A radix-4 FFT would round otherwise
and was not tried.
