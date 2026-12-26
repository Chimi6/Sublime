# WebP <-> PNG

**Latest** (2026-10-21, 1.0.0 release run: lossless webp to png 67.9 MB/s against 39.4 on the photo and 612.9 against 431.5 on the flat, lossy 69.1 against 56.1 and 227.0 against 210.4, png to lossless webp 146.4 against 302.9 and 534.8 against 662.2, peak memory 6.9 to 109.2 MB against 77.2 to 190.8; 2 lines FAIL, the lossless photo encode (0.21.0 decision) and, new in this run, the lossless flat encode)

## Purpose

WebP both ways on the image hub: the lossless and lossy decoders
streaming rows into the PNG writer, and the PNG reader streaming rows
into the lossless encoder, against the Rust crates people use for
each side.

## Reference

The `image` crate (image-webp: its lossless and lossy decoders, and
its lossless encoder) with the `png` crate at its `Default` level on
the PNG side, implemented in `bench/src/pairs/webp_png.rs`.
`time-decode` times image-webp's decode alone from memory. libwebp's
own lossless size (through Pillow, default effort) is recorded as
context for the encoder's ratio; libwebp's speed is not timed by the
harness (measured by hand in the Conclusions). `cwebp` and `dwebp`
are the conventional tools and are not wired in.

## Pass lines

Not slower, and no more memory, than the reference pipelines, in each
direction, shape, and kind. Throughput counts decoded pixel bytes for
the reader and input plus pixel bytes for the writer; the output size
is an `[extra]` row.

## Method

**Machine.** Recorded with each results block from the harness's
machine line.

**Inputs.** The jpeg-png pair's 4000 by 4000 RGB PNGs (a gradient with
independent per-channel noise, and flat blocks), and libwebp's WebP
files of the same pixels written through Pillow: lossless at its
default effort, and lossy at quality 80. The decode direction thus
reads a real encoder's files.

**Stock image.** When `bench/data/stock.webp` (or `$SUBLIME_STOCK_WEBP`)
exists, its decode lines run too, marked `[stock]`.

**Statistics.** `bench/run.sh webp-png`: three runs per command,
median wall clock of the whole process, peak resident memory from GNU
`time`.

## Threats to validity

- The images are synthetic; a lossy WebP of the noisy photo is small
  (0.3 MB) and its decode is filter- and conversion-bound.
- The pipelines include a PNG write, which dominates the lossy photo
  lines (about 520 of 700 ms on both sides).
- image-webp's lossless encoder does much less than ours (a fixed
  predictor, no color cache, no palette): the encode line compares
  speed at different ratios.
- A browser and a game ran during the session; lines within 3% moved
  between runs.

## Results

### 2026-12-25, lossy WebP, and a smaller lossless one (not the standard rows)

Branch `feat/webp-lossy`, Intel Core i7-13700K, against libwebp 1.6's
`cwebp`. The pair was not rerun (other builds shared the machine).

**Bytes at the same quality, lossy.** Each picture is written at qualities
30, 50, 65, 75, 85 and 92 by both, decoded, and measured; the figure is the
mean difference in size between the two curves where they overlap (BD-rate),
averaged over the pictures. Negative is smaller than `cwebp`'s default,
`-m 4`. The settings were tuned on the Kodak set and some screenshots; the
CLIC photographs were held out.

| | Kodak, 24 photographs | | | CLIC, 20 photographs | | | 17 screenshots and drawings | | |
|---|---|---|---|---|---|---|---|---|---|
| | SSIMULACRA2 | PSNR | SSIM | SSIMULACRA2 | PSNR | SSIM | SSIMULACRA2 | PSNR | SSIM |
| `--effort fast` | -6.1% | +1.7% | +1.6% | -6.5% | +2.1% | +1.6% | -5.7% | +4.4% | -0.1% |
| balanced | -7.1% | -0.6% | -0.1% | -7.6% | +0.1% | -0.2% | -6.7% | +2.5% | -1.9% |
| `--effort max` | -7.5% | -1.6% | -2.8% | -8.3% | -0.8% | -3.1% | -7.8% | +1.3% | -4.0% |
| `cwebp -m 6` | -5.0% | -2.4% | -0.5% | -5.3% | -2.6% | -1.0% | -2.3% | -1.3% | -0.1% |

The gain is in what SSIMULACRA2 sees: errors in fine detail weigh less in
the trellis, and steps are finer where a picture is smooth. By PSNR the two
encoders are level, and on drawings `cwebp` is a little ahead.

**Edges of blocks.** SSIMULACRA2 rates a weak loop filter up to 15% ahead of
`cwebp`, with blocks plain to see on skin and in blurred backgrounds: it is
not enough to tune by alone. So the filter is set by the step across the edges
of macroblocks where the source is smooth (its own steps there average under
3), over the step inside blocks, at the sizes of `cwebp -m 4` at each quality,
both directions:

| | 30 | 45 | 60 | 75 | 90 |
|---|---|---|---|---|---|
| Kodak 3, 7, 11, 15, 19, 23: ours | 1.64 | 1.63 | 1.59 | 1.49 | 1.32 |
| the same, `cwebp` | 1.64 | 1.61 | 1.60 | 1.55 | 1.38 |
| the same, ours with the weak filter | 2.56 | 2.75 | 2.74 | 2.48 | 2.03 |

The ratio also rises when the inside of a block is smoother, which is no
fault; the step at the edges alone (0.81 against 0.84 at 60) and the step of
the error there say the same as it here.

**Speed, lossy, quality 75.** 2026-12-26, the release build of 1.11.0.
Processor time of the whole command from PNG, held to one performance core,
the least of 5 to 7 interleaved runs, in milliseconds. Other jobs were running
(load average 25 to 35), so the ratios are worth more than the times, and the
table is to be taken again on a quiet machine.

| | 3 photographs, 768x512 | a photograph, 2048x1361 | 3 screenshots |
|---|---|---|---|
| `--effort fast` | 141 | 287 | 202 |
| balanced | 184 | 518 | 287 |
| `cwebp -m 4` | 112 | 371 | 175 |
| lossless (no `--quality`), 1.10.1 | 39 to 41 | 76 to 81 | 43 to 45 |
| lossless (no `--quality`), 1.11.0 | 42 | 76 | 47 |

On one core the default takes 1.4 to 1.65 times what `cwebp`'s default does.
Lossless at the default effort is as fast as it was. In the browser's fast
module (Node, one core, the same load) 12 megapixels at quality 80 take 3.1 s,
2.2 s at `effort: "fast"`; in the small module, which has no SIMD, 17 s.

**Animations** at quality 75, against `gif2webp -lossy -q 75` (mean squared
error against the GIF's frames in brackets):

| | ours | `gif2webp` | `gif2webp -mixed` |
|---|---|---|---|
| a zoom over a photograph, 24 frames of 480x320 | 837,980 (60.8) | 937,392 (55.8) | 937,392 |
| a test chart, 20 frames of 320x240 | 50,630 (204.1) | 73,486 (187.5) | 56,470 |

Ours tries a lossless frame as well where there are few colours, and takes
longer for it. `webpinfo` finds no error in them, and Pillow (libwebp's
animation decoder) composes the right number of frames with the same alpha.

**Bytes, lossless.** Totals; every file was read back to the same pixels by
our reader and by `dwebp`.

| | 10 Kodak photographs | 17 screenshots and drawings |
|---|---|---|
| balanced, as in 1.10.1 | 5,172,054 | 1,499,352 |
| `--effort max` | 4,749,170 (-8.2%) | 1,068,532 (-28.7%) |
| `cwebp -lossless -z 6` | 4,830,246 | 1,119,208 |
| `cwebp -lossless -z 9` | 4,762,150 | 1,058,642 |

The default effort writes the bytes 1.10.1 did. A light search with copies from
any distance was tried there for drawings: 18% smaller, for three to six times
the processor time, so it was taken out. On kodim05, `--effort max` took 1.0 s, `-z 6` 0.3 s and `-z 9` 5.7 s.

### 2026-12-08, the encoder on threads (instruction counts, not the standard rows)

The pair was not rerun: other builds were running on the machine (load
average 29 to 35 on 24 threads), and wall-clock rows would say more
about them than about the change. What is recorded instead is
user-space instructions (`perf_event_open`, kernel excluded), which do
not move with load, for the encoder alone (the same 4000 by 4000 pixels
read from PPM) and for the pair's `png -> webp` commands, before
(f35980c, 1.1.2) and after. "One core" is the process held to one
P-core, where the encoder starts no threads. "Longest thread" is the
largest count of any one thread with the process held to the 16 P-core
threads (hardware counters on this machine count one core type): the
thread that takes the rows also does the work no other can, so it is
the critical path.

| Instructions, millions (per pixel) | Before | After, one core | After, 16 threads: total | After: longest thread |
|---|---|---|---|---|
| ppm -> webp, photo, `--effort fast` | 2,574 (160.9) | 1,925 (120.3) | 1,927 | 205 (12.8) |
| ppm -> webp, photo, balanced | 3,452 (215.7) | 2,788 (174.2) | 2,790 | 261 (16.3) |
| ppm -> webp, photo, `--effort max` | 6,880 (430.0) | 5,988 (374.3) | 5,990 | 4,370 (273.1) |
| ppm -> webp, flat, every effort | 690 (43.1) | 36 (2.2) | 47 | 32 (2.0) |
| png -> webp, photo, balanced | 4,682 (292.6) | 4,019 (251.2) | 4,020 | 1,491 (93.2) |
| png -> webp, flat | 1,051 (65.7) | 397 (24.8) | 407 | 392 (24.5) |

Alternated wall clock, the two binaries in turn (median of 21 runs
each, 11 for fast, 7 for max; load average 29 to 35 throughout):

| Command | Before (ms) | After (ms) |
|---|---|---|
| png -> webp, photo | 515.7 | 213.5 |
| png -> webp, flat | 124.8 | 85.1 |
| ppm -> webp, photo, balanced | 390.1 | 119.3 |
| ppm -> webp, photo, `--effort fast` | 265.5 | 108.0 |
| ppm -> webp, photo, `--effort max` | 629.7 | 454.1 |

Output bytes are identical before and after for every image fixture in
`tests/fixtures` that converts to WebP (795 inputs) and 17 larger
synthetic ones, at each of the three efforts, with the process held to
1, 3, 5, and all 24 threads: 28,711,838 bytes for the photo, 7,964 for
the flat image. Peak memory: 95.7 against 95.6 MB on the photo from
PNG, 52.8 against 52.5 on the flat.

commit: the `perf/webp-encode` branch, on f35980c
machine: Linux 7.2.7 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

The photo line's reference ran at 457.0 MB/s (164 ms) in the 1.1.2
block; ours was 215.8. Under this load ours is 214 ms from 516, so the
line should be close on an idle machine, and it is now bound by the PNG
read (1,230 M of the 1,491 M instructions on the longest thread), not
by the encoder. It stays recorded as failing until a block of standard
rows shows otherwise.

### 2026-10-21, 1.0.0 release

| Target | Ours | Reference | Result |
|---|---|---|---|
| webp (lossless) -> png, photo (45.8 MB of pixels, 25.8 MB on disk): throughput (MB/s of decoded pixels) | 67.9 | 39.4 (image + png) | PASS |
| webp (lossless) -> png, photo: peak memory (MB) | 109.2 | 190.8 (image + png) | PASS |
| webp (lossy) -> png, photo (45.8 MB of pixels, 0.3 MB on disk): throughput (MB/s of decoded pixels) | 69.1 | 56.1 (image + png) | PASS |
| webp (lossy) -> png, photo: peak memory (MB) | 8.5 | 84.7 (image + png) | PASS |
| png -> webp (lossless), photo (29.0 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 146.4 | 302.9 (png + image) | FAIL |
| png -> webp (lossless), photo: peak memory (MB) | 97.6 | 148.9 (png + image) | PASS |
| png -> webp (lossless), photo: output size (MB) [extra] | 27.4 | 28.5 (image); 25.8 (libwebp, default effort) | n/a |
| webp (lossless) -> png, flat (45.8 MB of pixels, 0.0 MB on disk): throughput (MB/s of decoded pixels) | 612.9 | 431.5 (image + png) | PASS |
| webp (lossless) -> png, flat: peak memory (MB) | 96.6 | 112.8 (image + png) | PASS |
| webp (lossy) -> png, flat (45.8 MB of pixels, 0.1 MB on disk): throughput (MB/s of decoded pixels) | 227.0 | 210.4 (image + png) | PASS |
| webp (lossy) -> png, flat: peak memory (MB) | 6.9 | 77.2 (image + png) | PASS |
| png -> webp (lossless), flat (1.6 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 534.8 | 662.2 (png + image) | FAIL |
| png -> webp (lossless), flat: peak memory (MB) | 51.7 | 112.7 (png + image) | PASS |
| png -> webp (lossless), flat: output size (MB) [extra] | 0.0 | 0.0 (image); 0.0 (libwebp, default effort) | n/a |

commit: ec68950 (the `v1-wrapup` branch, before the version bump)
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

Two lines FAIL. The lossless photo encode is the known miss (146.4
against 302.9 MB/s; 253.1 against 435.5 in the previous block). The
lossless flat encode is new: 534.8 against 662.2 MB/s, where it passed
in the previous block at 772.5 against 612.2. A paired A/B of our
binary at ec68950 against the commit before it (93a37d4), 9 alternated
runs each, gave the same medians on the flat encode (0.08 s both): the
registry change did not cause it. This is the first block on this
machine; the earlier blocks are the Linux i7, so the rows do not
compare like for like with them. The machine was in use during this run
(load average 7 to 12 on 10 cores: a browser, a VPN client, a
remote-desktop host), so wall-clock rows are noisier than earlier
blocks'. The first attempt could not make the inputs (Pillow was no
longer installed); they were made with Pillow 13.0.0 in a fresh Python
3.13 environment and the pair rerun, and these are the rerun's rows.
Output sizes are unchanged.

### 2026-09-27, 0.24.0 release

| Target | Ours | Reference | Result |
|---|---|---|---|
| webp (lossless) -> png, photo (45.8 MB of pixels, 25.8 MB on disk): throughput (MB/s of decoded pixels) | 91.1 | 54.5 (image + png) | PASS |
| webp (lossless) -> png, photo: peak memory (MB) | 102.1 | 174.4 (image + png) | PASS |
| webp (lossy) -> png, photo (45.8 MB of pixels, 0.3 MB on disk): throughput (MB/s of decoded pixels) | 79.6 | 66.5 (image + png) | PASS |
| webp (lossy) -> png, photo: peak memory (MB) | 5.2 | 75.3 (image + png) | PASS |
| png -> webp (lossless), photo (29.0 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 253.1 | 435.5 (png + image) | FAIL |
| png -> webp (lossless), photo: peak memory (MB) | 95.3 | 140.6 (png + image) | PASS |
| png -> webp (lossless), photo: output size (MB) [extra] | 27.4 | 28.5 (image); 25.8 (libwebp, default effort) | n/a |
| webp (lossless) -> png, flat (45.8 MB of pixels, 0.0 MB on disk): throughput (MB/s of decoded pixels) | 558.7 | 533.7 (image + png) | PASS |
| webp (lossless) -> png, flat: peak memory (MB) | 95.5 | 112.1 (image + png) | PASS |
| webp (lossy) -> png, flat (45.8 MB of pixels, 0.1 MB on disk): throughput (MB/s of decoded pixels) | 279.0 | 261.9 (image + png) | PASS |
| webp (lossy) -> png, flat: peak memory (MB) | 4.7 | 74.6 (image + png) | PASS |
| png -> webp (lossless), flat (1.6 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 772.5 | 612.2 (png + image) | PASS |
| png -> webp (lossless), flat: peak memory (MB) | 52.2 | 112.9 (png + image) | PASS |
| png -> webp (lossless), flat: output size (MB) [extra] | 0.0 | 0.0 (image); 0.0 (libwebp, default effort) | n/a |

commit: e8088c4 (main at the release, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-09-27, 0.23.1 release

| Target | Ours | Reference | Result |
|---|---|---|---|
| webp (lossless) -> png, photo (45.8 MB of pixels, 25.8 MB on disk): throughput (MB/s of decoded pixels) | 93.4 | 54.6 (image + png) | PASS |
| webp (lossless) -> png, photo: peak memory (MB) | 101.7 | 174.0 (image + png) | PASS |
| webp (lossy) -> png, photo (45.8 MB of pixels, 0.3 MB on disk): throughput (MB/s of decoded pixels) | 79.7 | 66.6 (image + png) | PASS |
| webp (lossy) -> png, photo: peak memory (MB) | 5.2 | 75.1 (image + png) | PASS |
| png -> webp (lossless), photo (29.0 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 249.6 | 446.4 (png + image) | FAIL |
| png -> webp (lossless), photo: peak memory (MB) | 95.3 | 141.0 (png + image) | PASS |
| png -> webp (lossless), photo: output size (MB) [extra] | 27.4 | 28.5 (image); 25.8 (libwebp, default effort) | n/a |
| webp (lossless) -> png, flat (45.8 MB of pixels, 0.0 MB on disk): throughput (MB/s of decoded pixels) | 539.5 | 541.7 (image + png) | FAIL |
| webp (lossless) -> png, flat: peak memory (MB) | 95.3 | 112.2 (image + png) | PASS |
| webp (lossy) -> png, flat (45.8 MB of pixels, 0.1 MB on disk): throughput (MB/s of decoded pixels) | 278.1 | 264.8 (image + png) | PASS |
| webp (lossy) -> png, flat: peak memory (MB) | 4.8 | 74.9 (image + png) | PASS |
| png -> webp (lossless), flat (1.6 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 744.7 | 626.4 (png + image) | PASS |
| png -> webp (lossless), flat: peak memory (MB) | 51.8 | 112.8 (png + image) | PASS |
| png -> webp (lossless), flat: output size (MB) [extra] | 0.0 | 0.0 (image); 0.0 (libwebp, default effort) | n/a |

commit: 121f26b (main at the release, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-09-27, 0.22.0 release

commit: 89d3694 (main at the release, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| webp (lossless) -> png, photo (45.8 MB of pixels, 25.8 MB on disk): throughput (MB/s of decoded pixels) | 92.0 | 53.1 (image + png) | PASS |
| webp (lossless) -> png, photo: peak memory (MB) | 101.9 | 173.9 (image + png) | PASS |
| webp (lossy) -> png, photo (45.8 MB of pixels, 0.3 MB on disk): throughput (MB/s of decoded pixels) | 78.2 | 66.2 (image + png) | PASS |
| webp (lossy) -> png, photo: peak memory (MB) | 4.9 | 75.1 (image + png) | PASS |
| png -> webp (lossless), photo (29.0 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 255.8 | 438.8 (png + image) | FAIL |
| png -> webp (lossless), photo: peak memory (MB) | 94.9 | 140.4 (png + image) | PASS |
| png -> webp (lossless), photo: output size (MB) [extra] | 27.4 | 28.5 (image); 25.8 (libwebp, default effort) | n/a |
| webp (lossless) -> png, flat (45.8 MB of pixels, 0.0 MB on disk): throughput (MB/s of decoded pixels) | 573.5 | 549.8 (image + png) | PASS |
| webp (lossless) -> png, flat: peak memory (MB) | 95.5 | 112.0 (image + png) | PASS |
| webp (lossy) -> png, flat (45.8 MB of pixels, 0.1 MB on disk): throughput (MB/s of decoded pixels) | 276.2 | 268.4 (image + png) | PASS |
| webp (lossy) -> png, flat: peak memory (MB) | 4.7 | 74.4 (image + png) | PASS |
| png -> webp (lossless), flat (1.6 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 765.7 | 601.5 (png + image) | PASS |
| png -> webp (lossless), flat: peak memory (MB) | 52.2 | 112.4 (png + image) | PASS |
| png -> webp (lossless), flat: output size (MB) [extra] | 0.0 | 0.0 (image); 0.0 (libwebp, default effort) | n/a |

### 2026-09-27, deflate stops searching on noise

commit: 39d8d97 (on the `deflate-noise` branch, before its merge)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| webp (lossless) -> png, photo (45.8 MB of pixels, 25.8 MB on disk): throughput (MB/s of decoded pixels) | 93.3 | 54.4 (image + png) | PASS |
| webp (lossless) -> png, photo: peak memory (MB) | 102.2 | 174.3 (image + png) | PASS |
| webp (lossy) -> png, photo (45.8 MB of pixels, 0.3 MB on disk): throughput (MB/s of decoded pixels) | 79.4 | 66.6 (image + png) | PASS |
| webp (lossy) -> png, photo: peak memory (MB) | 4.7 | 75.0 (image + png) | PASS |
| png -> webp (lossless), photo (29.0 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 258.0 | 439.9 (png + image) | FAIL |
| png -> webp (lossless), photo: peak memory (MB) | 95.2 | 140.9 (png + image) | PASS |
| png -> webp (lossless), photo: output size (MB) [extra] | 27.4 | 28.5 (image); 25.8 (libwebp, default effort) | n/a |
| webp (lossless) -> png, flat (45.8 MB of pixels, 0.0 MB on disk): throughput (MB/s of decoded pixels) | 579.7 | 502.2 (image + png) | PASS |
| webp (lossless) -> png, flat: peak memory (MB) | 95.4 | 112.2 (image + png) | PASS |
| webp (lossy) -> png, flat (45.8 MB of pixels, 0.1 MB on disk): throughput (MB/s of decoded pixels) | 276.1 | 263.1 (image + png) | PASS |
| webp (lossy) -> png, flat: peak memory (MB) | 4.6 | 74.5 (image + png) | PASS |
| png -> webp (lossless), flat (1.6 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 764.7 | 590.1 (png + image) | PASS |
| png -> webp (lossless), flat: peak memory (MB) | 52.3 | 112.6 (png + image) | PASS |
| png -> webp (lossless), flat: output size (MB) [extra] | 0.0 | 0.0 (image); 0.0 (libwebp, default effort) | n/a |

On noise the deflate searches one position in eight and writes the rest as literals; the lossless photo decode, whose time is the PNG write of a noise photograph, goes from 53.1 to 93.3 MB/s.

### 2026-09-27, lazy deflate, effort levels

commit: afaff87 (on the `webp-spikes` branch, before its merge)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| webp (lossless) -> png, photo (45.8 MB of pixels, 25.8 MB on disk): throughput (MB/s of decoded pixels) | 53.1 | 54.4 (image + png) | FAIL |
| webp (lossless) -> png, photo: peak memory (MB) | 101.9 | 173.8 (image + png) | PASS |
| webp (lossy) -> png, photo (45.8 MB of pixels, 0.3 MB on disk): throughput (MB/s of decoded pixels) | 80.7 | 66.5 (image + png) | PASS |
| webp (lossy) -> png, photo: peak memory (MB) | 4.7 | 74.7 (image + png) | PASS |
| png -> webp (lossless), photo (29.0 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 249.3 | 428.4 (png + image) | FAIL |
| png -> webp (lossless), photo: peak memory (MB) | 95.9 | 140.7 (png + image) | PASS |
| png -> webp (lossless), photo: output size (MB) [extra] | 27.4 | 28.5 (image); 25.8 (libwebp, default effort) | n/a |
| webp (lossless) -> png, flat (45.8 MB of pixels, 0.0 MB on disk): throughput (MB/s of decoded pixels) | 583.3 | 533.5 (image + png) | PASS |
| webp (lossless) -> png, flat: peak memory (MB) | 95.4 | 111.5 (image + png) | PASS |
| webp (lossy) -> png, flat (45.8 MB of pixels, 0.1 MB on disk): throughput (MB/s of decoded pixels) | 269.2 | 266.9 (image + png) | PASS |
| webp (lossy) -> png, flat: peak memory (MB) | 4.8 | 74.0 (image + png) | PASS |
| png -> webp (lossless), flat (1.6 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 671.6 | 604.0 (png + image) | PASS |
| png -> webp (lossless), flat: peak memory (MB) | 52.6 | 112.5 (png + image) | PASS |
| png -> webp (lossless), flat: output size (MB) [extra] | 0.0 | 0.0 (image); 0.0 (libwebp, default effort) | n/a |

### 2026-09-27, encoder margins

commit: d1dc7cc (on the `webp-speed` branch, before its merge)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| webp (lossless) -> png, photo (45.8 MB of pixels, 25.8 MB on disk): throughput (MB/s of decoded pixels) | 52.5 | 53.2 (image + png) | FAIL |
| webp (lossless) -> png, photo: peak memory (MB) | 100.7 | 173.6 (image + png) | PASS |
| webp (lossy) -> png, photo (45.8 MB of pixels, 0.3 MB on disk): throughput (MB/s of decoded pixels) | 65.3 | 65.7 (image + png) | FAIL |
| webp (lossy) -> png, photo: peak memory (MB) | 4.6 | 74.7 (image + png) | PASS |
| png -> webp (lossless), photo (29.0 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 247.5 | 395.7 (png + image) | FAIL |
| png -> webp (lossless), photo: peak memory (MB) | 95.4 | 140.2 (png + image) | PASS |
| png -> webp (lossless), photo: output size (MB) [extra] | 27.4 | 28.5 (image); 25.8 (libwebp, default effort) | n/a |
| webp (lossless) -> png, flat (45.8 MB of pixels, 0.0 MB on disk): throughput (MB/s of decoded pixels) | 496.3 | 526.4 (image + png) | FAIL |
| webp (lossless) -> png, flat: peak memory (MB) | 94.3 | 111.6 (image + png) | PASS |
| webp (lossy) -> png, flat (45.8 MB of pixels, 0.1 MB on disk): throughput (MB/s of decoded pixels) | 251.2 | 260.1 (image + png) | FAIL |
| webp (lossy) -> png, flat: peak memory (MB) | 4.1 | 74.2 (image + png) | PASS |
| png -> webp (lossless), flat (1.6 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 659.0 | 596.7 (png + image) | PASS |
| png -> webp (lossless), flat: peak memory (MB) | 52.1 | 112.8 (png + image) | PASS |
| png -> webp (lossless), flat: output size (MB) [extra] | 0.0 | 0.0 (image); 0.0 (libwebp, default effort) | n/a |

### 2026-09-26, first WebP

commit: c71023b (on the `webp` branch, before its merge)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| webp (lossless) -> png, photo (45.8 MB of pixels, 25.8 MB on disk): throughput (MB/s of decoded pixels) | 53.1 | 54.0 (image + png) | FAIL |
| webp (lossless) -> png, photo: peak memory (MB) | 100.9 | 173.6 (image + png) | PASS |
| webp (lossy) -> png, photo (45.8 MB of pixels, 0.3 MB on disk): throughput (MB/s of decoded pixels) | 64.7 | 66.1 (image + png) | FAIL |
| webp (lossy) -> png, photo: peak memory (MB) | 4.5 | 74.5 (image + png) | PASS |
| png -> webp (lossless), photo (29.0 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 182.9 | 421.4 (png + image) | FAIL |
| png -> webp (lossless), photo: peak memory (MB) | 92.9 | 140.8 (png + image) | PASS |
| png -> webp (lossless), photo: output size (MB) [extra] | 27.4 | 28.5 (image); 25.8 (libwebp, default effort) | n/a |
| webp (lossless) -> png, flat (45.8 MB of pixels, 0.0 MB on disk): throughput (MB/s of decoded pixels) | 542.1 | 505.9 (image + png) | PASS |
| webp (lossless) -> png, flat: peak memory (MB) | 94.6 | 111.3 (image + png) | PASS |
| webp (lossy) -> png, flat (45.8 MB of pixels, 0.1 MB on disk): throughput (MB/s of decoded pixels) | 242.6 | 260.3 (image + png) | FAIL |
| webp (lossy) -> png, flat: peak memory (MB) | 4.2 | 74.2 (image + png) | PASS |
| png -> webp (lossless), flat (1.6 MB in + 45.8 MB of pixels): throughput (MB/s of input plus pixels) | 428.1 | 559.2 (png + image) | FAIL |
| png -> webp (lossless), flat: peak memory (MB) | 95.9 | 112.5 (png + image) | PASS |
| png -> webp (lossless), flat: output size (MB) [extra] | 0.0 | 0.0 (image); 0.0 (libwebp, default effort) | n/a |

## Conclusions

Decoding is correct to the bit against libwebp and at parity with
image-webp in its core. The decode lines are whole pipelines whose
larger part is the PNG write; they land within 1 to 6% of the
reference and the lossless flat line passed in one run and failed in
the next. The png crate's writer (per-row adaptive filters at its
balanced level) writes photo PNGs 5 to 10% smaller than ours at about
the same speed: that is the PNG writer's lever, not WebP's. Memory is
our win throughout, most of all on lossy input, which streams by
macroblock row at 4 MB.

The encoder margins (2026-09-27) came from the patterns file's own
lessons, applied to the encoder: predictors as byte loops over whole
rows (the compiler vectorizes them), the first pass's decisions
recorded as two bits per pixel so the writing pass replays them
instead of searching and hashing again, that first pass as one
function with its state in locals (a closure's captured position was
reloaded per pixel), the palette built as rows arrive with a byte per
pixel, and four predictor candidates where six chose nearly the same
tiles. The photo encode went from 183 to 248 MB/s at identical
output; the flat one from 428 to 659 and passes, at half the memory.

The photo encode still misses, and by design: image-webp writes a
fixed predictor with no color cache. Configured the same way ours is
now at parity on a real photo (test1, 0.15 s both) and 1.5 times its
time on the synthetic one. The cache and the predictor search are what
make our files smaller: without the cache a real photo grows 8%
(test1) to 37% (a 150-megapixel PNG), and against image-webp ours are
9% and 28% smaller on those two. Against libwebp, ours is faster than
its fastest setting and smaller than its output; libwebp's default
effort is 6% smaller again at thirty times the time.

The second round (2026-09-27) found the decode lines' time in the PNG
write, and the PNG write's in deflate: our default level wrote 8% more
than zlib's level 6 on the same filtered bytes, and three times more
on a flat image. The default level is now zlib's lazy evaluation with
two changes found here: chains hashed on four bytes, and a price check
that takes a short match only when the last block's codes make it
cheaper than its literals (on a filtered photograph most are not:
literals alone beat zlib's level 6 there). With it the PNGs are smaller
than the png crate's on every photo line and the writes faster; the
lossy decode lines pass. The lossless photo decode is 2% short and its
PNG 7% smaller than the reference's.

`--quality` now sets lossless WebP effort, as cwebp reads it: 50 and
under writes the gradient predictor without a search (0.22 s on the
photo, and on a 150-megapixel graphic smaller than the default), 90 and
up chooses predictors by an entropy estimate on every row (1 to 1.5%
smaller than the default, 40% slower). No level wins the photo encode
line while the color cache is on, and the cache is what makes real
photos 8 to 37% smaller; the line stays a known miss by design.

**2026-10-21, 1.0.0 release run.** The flat encode no longer passes on
the M1 Max: 534.8 against 662.2 MB/s, where the previous block had it
at 772.5 against 612.2.
