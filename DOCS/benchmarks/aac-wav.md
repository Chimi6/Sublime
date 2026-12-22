# AAC and ALAC -> WAV

**Latest** (2026-12-19, `perf/audio-decode`: ten minutes of AAC-LC at
128 kb/s from M4A to WAV in 0.39 s against ffmpeg's 0.49 (1.26x; 0.57 s
and 0.86x before), and the same encoder on ten minutes of music in 0.37
against 0.48 (1.30x); 6.7 MB of memory against ffmpeg's 70. Output byte
for byte as before. First run, `feat/aac-alac-decode`: 0.89x from M4A,
0.92x from ADTS, 1.00x on libfdk_aac, ALAC 0.98x.)

**HE-AAC, now** (2026-12-22, `perf/he-aac`: user cycles for ten minutes
to WAV, 2.49 G against ffmpeg's 3.34 for v1 (1.34x; 4.58 before) and 2.37
against 3.76 for v2 (1.58x; 4.43 before). Wall times, the same day on the
branch as merged into the 1.8.0 batch: ten minutes of music in M4A to WAV
on one core, medians of 11 alternated runs at a load of 8 to 10, against
ffmpeg with one thread: v1 0.41 s against 0.59 (1.43x), v2 0.32 against
0.62 (1.90x), AAC-LC at 128 kb/s 0.27 against 0.50 (1.85x). PASS.)

**HE-AAC, first run** (2026-12-19, `feat/he-aac`, before `perf/audio-decode` was merged with it: ten minutes of HE-AAC to WAV in
0.72 s against ffmpeg's 0.56 (0.78x) for v1 at 64 kb/s, from M4A and
from ADTS alike, and 0.68 against 0.61 (0.90x) for v2 at 32 kb/s; 7 MB
of memory against 72. The samples are ffmpeg's to 84 dB and more.)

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
- `he10.m4a`: libfdk_aac HE-AAC v1 (`-profile:a aac_he`) at 64 kb/s,
  4.9 MB (a 22.05 kHz core, band replication to 44.1 kHz).
- `he10.aac`: the same stream in ADTS (`-c copy -f adts`), whose header
  says AAC-LC at 22.05 kHz (implicit signalling).
- `he2_10.m4a`: libfdk_aac HE-AAC v2 (`-profile:a aac_he_v2`) at 32
  kb/s, 2.5 MB (one core channel, parametric stereo).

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

### 2026-12-22, `perf/he-aac`

Machine: Intel Core i7-13700K, Linux, rustc 1.100.1, ffmpeg 8.1.3, on
8968b915 (1.7.1) with this branch's changes. `bench/pairs/aac-wav.bash`:
inputs made again by its recipe, seven rounds of the three decoders in
turn, core 2, medians of user-space counters. Load average 49 before and
16 after, the machine swapping.

| Input | 1.7.1: instructions, cycles | Now | ffmpeg | Cycles against ffmpeg |
|---|---|---|---|---|
| HE-AAC v1, 64 kb/s | 13.46 G, 4.58 G | 7.24 G, 2.49 G | 6.44 G, 3.34 G | 1.34x (0.73x before) |
| HE-AAC v2, 32 kb/s | 12.73 G, 4.43 G | 5.79 G, 2.37 G | 7.57 G, 3.76 G | 1.58x (0.85x before) |
| AAC-LC, 128 kb/s | 5.37 G, 2.09 G | 3.99 G, 1.38 G | 3.43 G, 2.30 G | 1.67x (1.11x before) |

**Wall time is not settled.** The medians were 2.15 s before, 1.49 now and
2.50 for ffmpeg (v1), 1.92, 1.22 and 2.10 (v2), but single runs of one
command differ threefold. A second run, stopped after four whole rounds
(core 6, load 38 to 40), gave the same cycles (v1 4.79, 2.53, 3.25; v2
4.62, 2.38, 3.47) and v1 wall medians in another order (1.59, 1.72, 1.21).
To be timed again on a quiet machine. The table's binary differs from
the branch's last in how one comparison is written; the second run is of
the last.

What changed, with the instructions of the decoder alone on two minutes
(v1, v2): band replication and parametric stereo band by band over a
frame's 32 slots, 2.50 to 1.47 G and 2.36 to 1.15 G; the core's signs
without branches (the same instructions, fewer cycles) and its FFT on
real and imaginary parts apart, 1.47 to 1.41 and 1.15 to 1.12. The
rounding to 16 bits, alone on ten minutes: 0.78 to 0.26 G instructions.

The fast WebAssembly module under node (`bench/pairs/decode-audio-wasm.mjs`,
the same files, five rounds beside 1.7.1's released module, core 6, load
47 to 73; user cycles of the whole process): v1 8.00 to 5.44 G, v2 7.52
to 5.14, AAC-LC 3.97 to 3.42. The small and the threaded modules were not
measured.

### 2026-12-19, `feat/he-aac`, HE-AAC

Machine: Intel Core i7-13700K, Linux, rustc 1.100.1, ffmpeg 8.1.3.
Built on 04a241a with this branch's changes. Pinned to core 10 (core 2,
the usual one, had another benchmark's ffmpeg on it); load average 3
to 6.

| Target | Ours | ffmpeg | Result |
|---|---|---|---|
| m4a (HE-AAC v1, 64 kb/s) -> wav, 10 min: seconds | 0.72 | 0.56 | FAIL (0.78x) |
| aac (ADTS, the same stream) -> wav: seconds | 0.72 | 0.57 | FAIL (0.79x) |
| m4a (HE-AAC v2, 32 kb/s) -> wav: seconds | 0.68 | 0.61 | FAIL (0.90x) |
| peak memory, every row (MB) | 6.6 to 7.1 | 71.0 to 72.9 | PASS |

The three rounds of each command were within 0.01 s of each other. Ours
gives the edit list's 26,460,000 frames; ffmpeg's M4A output has the
encoder's padding at the end besides.

Where the time goes, decoding `he10.aac` alone on one core (0.59 s in
all, timed by hand inside the decoder): the AAC-LC core 0.19 s; the QMF
synthesis 0.17 s and analysis 0.08 s (both channels); the generator and
the adjustment 0.11 s (the covariances of the inverse filter 0.04, the
assembly 0.03, the envelope estimate 0.02); gathering the QMF samples
0.02. The rest of the 0.72 is the 16-bit conversion and the WAV.

The QMF banks are what was made faster here (from 1.21 s for the whole
conversion at first): the analysis is one 32-point complex FFT a slot
(the 64 real values packed as 32 complex ones; it was a 64-point FFT),
the synthesis two DCT-IVs of 64 by a 32-point FFT each (it was a
128-point FFT), and the FFT's real and imaginary parts are held apart
so its butterflies are vector operations; the analysis window is read
forward. ffmpeg's banks are its MDCTs with SIMD written by hand. What
is left to try: a radix-4 or split-radix FFT, the two DCT-IVs of a slot
as one transform, and the WebAssembly modules' `simd128` kernels
(`src/simd/`) for the synthesis window and the FFT.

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
