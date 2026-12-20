# AAC and ALAC -> WAV

**Latest** (2026-12-19, `feat/aac-alac-decode`, first run: ten minutes of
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
