# WMA -> WAV

**Latest** (2026-12-23, `feat/wma`, first run: ten minutes of Windows
Media Audio 2 at 128 kb/s to WAV in 0.29 s against ffmpeg's 0.47, in
1.09 G cycles against 1.47; 10 MB of memory against 69. PASS.)

## Purpose

The decoder of the `wma` pairs (`src/io/wma`, `src/io/asf`): ours, judged
first on whether the samples are the reference decoder's
(`DOCS/formats/wma.md`, Checked), then on time and memory.

## Reference

`ffmpeg` 8.1.3 (its native WMA decoders), one thread (`-threads 1`),
writing a 16-bit WAV as ours does.

## Inputs

Ten minutes of 44.1 kHz stereo, two slowly bending tones a channel, clicks
every half second and pink noise (the signal of `aac-wav.md`), by ffmpeg's
encoders, made by the script:

- `v2-128.wma`: version 2 at 128 kb/s.
- `v2-48.wma`: version 2 at 48 kb/s, with noise coding.
- `v1-128.wma`: version 1 at 128 kb/s.

And two files Microsoft's encoder wrote (FFmpeg's samples `eoa.wma` and
`rum.wma`), since ffmpeg's has no reservoir and no short blocks: 114
seconds at 64 kb/s, and a minute at 32 kHz and 32 kb/s with noise.

## Method

`bash bench/pairs/wma-wav.bash <directory> target/release/sublime 5
<files>`: five rounds, both decoders in turn on each file, pinned to core
2, medians of the whole process's wall time and of the processor's
counters of user space (`bench/pairs/counters.py`); peak memory from GNU
time.

**Pass line.** ffmpeg, on one core.

## Constraints

- One machine with other work on it.
- One synthetic signal, and two short real ones, on which ffmpeg's 50 ms
  or so of starting weigh.
- Writing the WAV is part of both.

## Results

### 2026-12-23, `feat/wma`, first run

Machine: Intel Core i7-13700K, Linux, rustc 1.100.1, ffmpeg 8.1.3. Built
on a2174c76 (1.8.0) with this branch's changes. Load average 7.5 before and 6.2 after.

| Input | Ours: wall, cycles, instructions | ffmpeg | Wall | Cycles | Result |
|---|---|---|---|---|---|
| v2-128.wma | 0.29 s, 1.09 G, 3.20 G | 0.47 s, 1.47 G, 3.58 G | 1.60x | 1.35x | PASS |
| v2-48.wma | 0.21 s, 0.77 G, 2.71 G | 0.38 s, 1.20 G, 3.08 G | 1.77x | 1.57x | PASS |
| v1-128.wma | 0.27 s, 1.11 G, 3.21 G | 0.46 s, 1.49 G, 3.60 G | 1.69x | 1.33x | PASS |
| eoa.wma | 0.05 s, 0.17 G, 0.54 G | 0.11 s, 0.44 G, 0.99 G | 2.39x | 2.65x | PASS |
| rum.wma | 0.02 s, 0.07 G, 0.21 G | 0.08 s, 0.35 G, 0.75 G | 4.20x | 5.40x | PASS |
| peak memory, every row | 8.8 to 10.1 MB | 68.8 to 69.2 MB | | | PASS |

The transform is AAC's (`io::aac::transform`), and the rounding to 16 bits
the M4A pairs' (`Pcm16`), which took the first of these rows from 1.74 G
cycles to 1.09. Where the rest goes was not profiled.
