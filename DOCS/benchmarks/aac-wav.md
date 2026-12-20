# AAC and ALAC -> WAV

**Latest** (2026-12-19, `feat/he-aac`: ten minutes of HE-AAC to WAV in
0.72 s against ffmpeg's 0.56 (0.78x) for v1 at 64 kb/s, from M4A and
from ADTS alike, and 0.68 against 0.61 (0.90x) for v2 at 32 kb/s; 7 MB
of memory against 72. The samples are ffmpeg's to 84 dB and more.)

**Before** (2026-12-19, `feat/aac-alac-decode`, first run: ten minutes of
AAC-LC to WAV in 0.54 s against ffmpeg's 0.48 (0.89x) from M4A and 0.53
against 0.49 (0.92x) from ADTS, a libfdk_aac file at 256 kb/s in 0.57
against 0.57 (1.00x), ALAC in 1.20 against 1.18 (0.98x); 6 MB of memory
against ffmpeg's 72. The samples are ffmpeg's within one 16-bit step for
AAC and exactly for ALAC.)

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
