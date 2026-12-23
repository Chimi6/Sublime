# PNG -> HEIC

**Latest** (2026-12-23, Linux, i7-13700K, x265 4.3: smaller than libheif's
`heif-enc` at equal quality by every measure on every set of photographs.
Kodak, by PSNR of luma, SSIM, PSNR of RGB, and SSIMULACRA2: -0.8%, -1.1%,
-1.1%, -1.5%, so the line that failed since the first writer (SSIMULACRA2,
+1.0%) passes; the 12 photographs of 4032 pixels -2.6%, -1.2%, -4.2%,
-1.5%, coded at 10.7 against 9.5 MB/s. Kodak's speed line
fails there (6.8 against 6.9 MB/s), as it would have before: 1.8.0 is no
faster. The synthetic photo 27.9 against
9.0 MB/s in 76.9 against 361.1 MB. On the M1 Max of the
2026-10-21 block the default effort is faster on every input)

## Purpose

HEIC write: an HEVC intra encoder and HEIF writer written here, from the
PNG reader's rows. The work is the encoder's search: modes, transform
trees, and levels chosen by rate and distortion, on every thread by CTB
rows; `--effort` sets how much of that search runs.

## Reference

libheif's `heif-enc` (libheif 1.20.2 with x265 4.1, its defaults: the slow
preset tuned for SSIM, quality 50), the conventional tool; its veryslow
preset, measured once on every set below, lands within 0.2% of the
default. macOS `sips` is recorded as context: it encodes on Apple's
hardware HEVC block, so its speed is not a software encoder's.

## Pass lines

At the default effort, files no larger than `heif-enc`'s at equal quality
(BD-rate at or below 0) by each measure on each set, and no more memory.
Speed: the default effort and `--effort fast` not slower than `heif-enc`
on every input; max on the photographs is recorded as context (it buys
size with time).

## Method

**Machine.** Recorded with each results block from the harness's machine
line.

**Speed and memory.** The jpeg-png pair's 4000 by 4000 RGB photo and flat
images, and when `/System/Library/Desktop Pictures/Sonoma.heic` exists its
6016 by 6016 picture decoded to PNG (marked `[stock]`), each at quality 50.
Three runs per command, median wall clock of the whole process (PNG decode
included), peak resident memory from GNU `time`. These inputs flatter the
encoder (synthetic noise, flat color, a smooth wallpaper): the photograph
rows below are the realistic case.

**Photographs.** Two sets, fetched once into `bench/data`: the 24 Kodak
photographs (768 by 512) and 12 of Wikimedia Commons' featured pictures
(landscapes, people, two paintings, architecture, a plant, a bird, a
cityscape, boats), checked by hash and scaled by `sips` to 4032 pixels
across, a phone's size. Each encoder codes each photograph at six
qualities (30 to 80; `sips` at its own percent scale, 35 to 93, which
spans the same sizes). Every file is decoded by our decoder (bit-exact
with libheif's planes) and scored against its source: PSNR of luma
(BT.601 weights), SSIM of luma (Gaussian window 11, sigma 1.5), PSNR of
RGB, and SSIMULACRA2 (the `ssimulacra2` tool, when installed). Each
photograph's curve of size against score is compared with the
reference's by BD-rate (the mean log-size difference over the score
range both cover, piecewise linear), and the set's photographs averaged.
The throughput rows are the sum of one run per photograph at quality 50;
the 12 photographs are timed at each effort.

**Statistics.** `bench/run.sh png-heic`; `bench heic-png quality` and
`bench heic-png bd` do the scoring.

## Held-out evaluation

The effort levels were tuned on half of CLIC 2020's professional
validation set (21 photographs, about 2048 by 1365) and then measured once
on 32 photographs never used for tuning (the other 20 and the 12 above),
with the same scoring. Against `heif-enc`:

| Set | Effort | PSNR of luma | SSIM | PSNR of RGB | SSIMULACRA2 |
|---|---|---|---|---|---|
| CLIC, all 41 | max | -3.9% | -3.0% | -4.0% | -3.3% |
| 32 held out | balanced | -1.9% | -0.7% | -2.4% | -1.2% |
| 32 held out | fast | -1.3% | +0.1% | -2.0% | -0.7% |
| 5 pages of text | max | -9.6% | -4.6% | -9.6% | -11.8% |
| 3 wallpapers, 2 icons | max | -0.9% | -0.3% | -2.0% | -5.7% |
| 6 photographs in gray | max | -0.8% | +0.1% | -0.8% | +0.6% |

Against max on the held-out photographs, balanced is 0.8 to 1.6% larger
and fast 1.4 to 2.6% (the levels as of 2026-10-12, when balanced took
what fast had been). Every file of these runs decodes in `sips` (558)
and libheif (93 checked). Two of five graphics lose: sharp-edged icons,
by up to 10% at equal RGB PSNR.

## Threats to validity

- The constants of 2026-12-23 were chosen on half of Kodak and half of
  CLIC, but the choice of what to try was made looking at whole-set means
  too; the 12 photographs and the scaled CLIC pictures were scored once,
  after it was made.
- Pages of text are 3.4% larger than `heif-enc`'s at equal SSIMULACRA2 on
  three pages rendered for that run (2.0% before it), 6.9 to 10.2%
  smaller by PSNR and SSIM.
- `sips` scales the 12 photographs; another macOS might scale them
  differently. Their sources are pinned by hash.
- Our encoder works on every core, `heif-enc` on about two and a half on
  Kodak and seven on the photographs; on a machine busy with other work
  ours loses more of its speed.
- x265 has hand-written NEON for its transforms, SATD, and quantization;
  ours is plain Rust.
- BD-rate on six points per curve, piecewise linear rather than the cubic
  fit: differences of a tenth of a percent are within what the method
  resolves.
- Peak resident memory counts what the allocator keeps of freed blocks.

## Results

### 2026-12-23, chroma's error weighed, detail by blocks

Two changes to where the bits go, none to the search. (1) Chroma's
squared error now counts against luma's by the ratio of their quantizer
steps (`2^((QP - chroma QP) / 3)`, times 1.1), in every choice and in
RDOQ; it was counted as luma's, though from QP 30 up chroma is quantized
finer, so the search zeroed the levels the finer steps paid for. (2) A
CTB's detail, which sets its QP, is the mean of its 8x8 luma blocks' log
energies over a floor, less a little where it is dark; it was the log of
the CTB's summed energy.

BD-rate against `heif-enc` (libheif 1.23.7, x265 4.3) at the default
effort, 1.8.0 -> this. Six qualities on the pictures of 768 pixels, four
(30, 45, 60, 80) on the larger; SSIMULACRA2 and Butteraugli (3-norm) by
libjxl 0.11.1's tools:

| Set | PSNR of luma | SSIM | PSNR of RGB | SSIMULACRA2 | Butteraugli |
|---|---|---|---|---|---|
| Kodak, 24 | -1.4 -> -0.8% | -0.3 -> -1.1% | -0.2 -> -1.1% | +1.4 -> -1.5% | -0.3 -> -1.8% |
| Kodak, 12 tuned on (odd numbers) | -1.5 -> -0.7% | -0.2 -> -0.8% | -0.3 -> -1.2% | +2.0 -> -1.0% | +0.4 -> -1.2% |
| Kodak, 12 held out (even numbers) | -1.4 -> -1.0% | -0.5 -> -1.4% | -0.2 -> -1.1% | +0.7 -> -2.0% | -1.0 -> -2.5% |
| CLIC 2020, 21 tuned on (odd places by name) | -4.8 -> -5.1% | -3.9 -> -4.2% | -4.8 -> -7.4% | -3.0 -> -5.7% | -5.1 -> -6.4% |
| CLIC 2020, 20 held out (even places) | -2.7 -> -3.2% | -2.1 -> -2.2% | -2.8 -> -5.7% | -0.7 -> -4.0% | -1.9 -> -4.0% |
| Those 20 scaled to 768 pixels, held out | -7.6 -> -6.9% | -5.9 -> -6.3% | -7.6 -> -8.7% | -7.6 -> -9.8% | -8.5 -> -9.0% |
| 12 photographs of 4032 pixels, held out | -1.5 -> -2.6% | -0.6 -> -1.2% | -1.2 -> -4.2% | +0.9 -> -1.5% | +1.3 -> +0.5% |
| 10 graphics (4 icons, 3 pages of text, 3 wallpapers), held out | -3.3 -> -8.6% | -3.6 -> -6.0% | -4.5 -> -10.4% | -4.4 -> -6.5% | -6.5 -> -9.7% |
| Kodak, 24, `--effort fast` | +0.2 -> +0.8% | +1.6 -> +0.7% | +0.9 -> 0.0% | +2.7 -> -0.1% | +1.6 -> -0.4% |

The 12 photographs were scaled here by ffmpeg (Lanczos), not `sips`, so
their rows do not continue the older blocks'. What each part does alone
on Kodak (24, same order of measures, by the Rust port of SSIMULACRA2):
the chroma weight without its 1.1 -1.3, -0.2, -0.8, +0.2%; with half of
the detail by blocks added -1.6, -0.5, -1.2, -0.1%; all of it without the
brightness term -1.0, -1.1, -1.3, -1.1%.

Tried on Kodak and not kept: other lambdas (0.5 and 0.65 for 0.57), RDOQ
at 0.8 and 1.2 of lambda, chroma QP offsets of -1, 1, and 2 (the weight
does it better), a stronger or weaker AQ of the old form (each trades PSNR
for SSIM), x265's power law for it, energies by 4x4 or 16x16 blocks,
chroma priced from the CU's contexts (moves bits to luma, no gain),
8x8 quantization groups (1.3 to 3.4% larger), deblocking offsets of -2 and -3
(0.2 to 0.3% at SSIMULACRA2, nothing elsewhere), and 32-pixel CTBs.

Sizes at one quality number move, as the level each CTB gets does. At
quality 50 Kodak's files are 1.5% larger than 1.8.0's on average, at 45
the photographs' 9%, each set at higher scores; a subject on a large
plain background grows most (one photograph by 43% at 45 and 63% at 30).
Against `heif-enc` at the same number the sets' files are still 0.59 to
0.81 of its size there.

Speed, one run a photograph, median of three rounds (seven on Kodak), old
and new and `heif-enc` in turn, cpus 0-15, MB/s of pixels: Kodak 6.7 -> 6.6 against
7.3 (processor seconds 21.0 -> 21.0 against 9.0);
the 12 photographs 10.5 -> 10.7 against 9.5 (processor seconds 169 -> 173
against 187); `--effort fast` 14.6 -> 14.6.

The pair's own run (the photographs' rows need `sips`):

| Target | Ours | Reference (heif-enc) | Context (sips) | Result |
|---|---|---|---|---|
| png -> heic, jphoto (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) [cpus 0-15] | 27.9 | 9.0 | n/a | PASS |
| png -> heic, jphoto: peak memory (MB) | 76.9 | 361.1 | n/a | PASS |
| png -> heic, jflat (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) [cpus 0-15] | 102.3 | 46.7 | n/a | PASS |
| png -> heic, jflat: peak memory (MB) | 72.3 | 342.1 | n/a | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of luma (negative: ours smaller) | -0.8% | 0% (itself) | n/a | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal SSIM (negative: ours smaller) | -1.1% | 0% (itself) | n/a | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of RGB (negative: ours smaller) | -1.1% | 0% (itself) | n/a | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal SSIMULACRA2 (negative: ours smaller) | -1.5% | 0% (itself) | n/a | PASS |
| png -> heic, Kodak (24 photographs of 0.4 megapixels, quality 50): throughput (MB/s of pixels) [cpus 0-15] | 6.8 | 6.9 | n/a | FAIL |

pinning: cpus 0-15 (bench_pin=set); runs a command: 3, or 9 when it takes under 0.1 s
commit: a2174c76 (plus the `perf/heic-kodak` working tree)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 13th Gen Intel(R) Core(TM) i7-13700K

The one FAIL is Kodak's speed, a line only ever recorded on the M1 Max:
x265 has AVX2 here, and 1.8.0 is no faster than this (the speed paragraph
above). The machine was in use (load average 7 to 14).

Decoding: 264 of these files (44 pictures at qualities 30, 50, and 85,
default effort and fast) give the same planes, to the bit, in libheif,
ffmpeg, and the decoder here.

### 2026-10-21, 1.0.0 release

| Target | Ours | Reference (heif-enc) | Context (sips) | Result |
|---|---|---|---|---|
| png -> heic, jphoto (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) | 39.3 | 13.6 | 126.5 | PASS |
| png -> heic, jphoto: peak memory (MB) | 71.4 | 325.2 | 204.5 | PASS |
| png -> heic, jflat (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) | 194.5 | 58.7 | 183.6 | PASS |
| png -> heic, jflat: peak memory (MB) | 71.9 | 301.5 | 174.0 | PASS |
| png -> heic, hstock (103.5 MB of pixels, quality 50): throughput (MB/s of pixels) [stock] | 114.2 | 28.2 | 182.7 | PASS |
| png -> heic, hstock: peak memory (MB) [stock] | 143.3 | 633.9 | 390.1 | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of luma (negative: ours smaller) | -1.4% | 0% (itself) | ours -12.2% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal SSIM (negative: ours smaller) | -0.3% | 0% (itself) | ours -13.3% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of RGB (negative: ours smaller) | -0.3% | 0% (itself) | ours -12.0% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal SSIMULACRA2 (negative: ours smaller) | +1.0% | 0% (itself) | ours -13.2% | FAIL |
| png -> heic, Kodak (24 photographs of 0.4 megapixels, quality 50): throughput (MB/s of pixels) | 8.3 | 6.5 | 11.7 | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal PSNR of luma (negative: ours smaller) | -1.4% | 0% (itself) | ours -11.5% | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal SSIM (negative: ours smaller) | -0.0% | 0% (itself) | ours -13.3% | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal PSNR of RGB (negative: ours smaller) | -1.8% | 0% (itself) | ours -14.6% | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal SSIMULACRA2 (negative: ours smaller) | -0.5% | 0% (itself) | ours -16.8% | PASS |
| png -> heic, 12 photographs of 4032 pixels (quality 50, --effort fast): throughput (MB/s of pixels) | 22.2 | 18.5 | n/a | PASS |
| png -> heic, 12 photographs of 4032 pixels (quality 50, --effort balanced): throughput (MB/s of pixels) | 19.1 | 18.5 | n/a | PASS |
| png -> heic, 12 photographs of 4032 pixels (quality 50, --effort max): throughput (MB/s of pixels) | 10.0 | 18.5 | n/a | context |

commit: ec68950 (the `v1-wrapup` branch, before the version bump)
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

The pair ran in full (23 minutes). The BD-rate rows are identical to the
previous block's, so the encoder writes the same files, and the one
FAIL is the same line, Kodak's SSIMULACRA2 (+1.0%). The default effort
still codes the 12 photographs faster than `heif-enc` (19.1 against
18.5 MB/s, 19.3 against 18.7 before), the thinnest speed margin here.
The machine was in use during this run (load average 7 to 12 on 10
cores: a browser, a VPN client, a remote-desktop host), so wall-clock
rows are noisier than earlier blocks', and our encoder, which uses
every core, loses more to that load than `heif-enc` does.

### 2026-10-12, the default effort faster than x265 on photographs

| Target | Ours | Reference (heif-enc) | Context (sips) | Result |
|---|---|---|---|---|
| png -> heic, jphoto (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) | 40.3 | 13.6 | 125.3 | PASS |
| png -> heic, jphoto: peak memory (MB) | 70.2 | 320.9 | 204.5 | PASS |
| png -> heic, jflat (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) | 199.7 | 60.4 | 175.2 | PASS |
| png -> heic, jflat: peak memory (MB) | 72.4 | 300.6 | 174.3 | PASS |
| png -> heic, hstock (103.5 MB of pixels, quality 50): throughput (MB/s of pixels) [stock] | 114.2 | 28.6 | 180.3 | PASS |
| png -> heic, hstock: peak memory (MB) [stock] | 142.1 | 635.0 | 390.1 | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of luma (negative: ours smaller) | -1.4% | 0% (itself) | ours -12.2% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal SSIM (negative: ours smaller) | -0.3% | 0% (itself) | ours -13.3% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of RGB (negative: ours smaller) | -0.3% | 0% (itself) | ours -12.0% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal SSIMULACRA2 (negative: ours smaller) | +1.0% | 0% (itself) | ours -13.2% | FAIL |
| png -> heic, Kodak (24 photographs of 0.4 megapixels, quality 50): throughput (MB/s of pixels) | 8.5 | 6.6 | 11.2 | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal PSNR of luma (negative: ours smaller) | -1.4% | 0% (itself) | ours -11.5% | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal SSIM (negative: ours smaller) | -0.0% | 0% (itself) | ours -13.3% | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal PSNR of RGB (negative: ours smaller) | -1.8% | 0% (itself) | ours -14.6% | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal SSIMULACRA2 (negative: ours smaller) | -0.5% | 0% (itself) | ours -16.8% | PASS |
| png -> heic, 12 photographs of 4032 pixels (quality 50, --effort fast): throughput (MB/s of pixels) | 22.7 | 18.7 | n/a | PASS |
| png -> heic, 12 photographs of 4032 pixels (quality 50, --effort balanced): throughput (MB/s of pixels) | 19.3 | 18.7 | n/a | PASS |
| png -> heic, 12 photographs of 4032 pixels (quality 50, --effort max): throughput (MB/s of pixels) | 9.9 | 18.7 | n/a | context |

commit: d86c182 (plus the `heic-gaps` working tree)
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

### 2026-10-10, `--effort`, photographs of 4032 pixels, SSIMULACRA2

| Target | Ours | Reference (heif-enc) | Context (sips) | Result |
|---|---|---|---|---|
| png -> heic, jphoto (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) | 38.8 | 14.8 | 125.2 | PASS |
| png -> heic, jphoto: peak memory (MB) | 71.8 | 316.4 | 203.8 | PASS |
| png -> heic, jflat (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) | 179.4 | 64.7 | 174.6 | PASS |
| png -> heic, jflat: peak memory (MB) | 71.4 | 300.8 | 173.3 | PASS |
| png -> heic, hstock (103.5 MB of pixels, quality 50): throughput (MB/s of pixels) [stock] | 76.9 | 30.6 | 190.4 | PASS |
| png -> heic, hstock: peak memory (MB) [stock] | 138.6 | 631.5 | 389.8 | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of luma (negative: ours smaller) | -1.4% | 0% (itself) | ours -12.2% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal SSIM (negative: ours smaller) | -0.3% | 0% (itself) | ours -13.3% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of RGB (negative: ours smaller) | -0.3% | 0% (itself) | ours -12.0% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal SSIMULACRA2 (negative: ours smaller) | +1.0% | 0% (itself) | ours -13.2% | FAIL |
| png -> heic, Kodak (24 photographs of 0.4 megapixels, quality 50): throughput (MB/s of pixels) | 9.0 | 6.8 | 11.3 | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal PSNR of luma (negative: ours smaller) | -1.8% | 0% (itself) | ours -11.8% | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal SSIM (negative: ours smaller) | -0.4% | 0% (itself) | ours -13.6% | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal PSNR of RGB (negative: ours smaller) | -2.0% | 0% (itself) | ours -14.7% | PASS |
| png -> heic, 12 photographs of 4032 pixels: BD-rate at equal SSIMULACRA2 (negative: ours smaller) | -0.7% | 0% (itself) | ours -16.9% | PASS |
| png -> heic, 12 photographs of 4032 pixels (quality 50, --effort fast): throughput (MB/s of pixels) | 20.2 | 20.1 | n/a | PASS |
| png -> heic, 12 photographs of 4032 pixels (quality 50, --effort balanced): throughput (MB/s of pixels) | 17.2 | 20.1 | n/a | context |
| png -> heic, 12 photographs of 4032 pixels (quality 50, --effort max): throughput (MB/s of pixels) | 10.7 | 20.1 | n/a | context |

commit: 1b0225a (plus the `heic-write` working tree)
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

### 2026-10-09, first writer (synthetic and Kodak only; its speed lines
flattered: on real photographs it was half x265's speed)

| Target | Ours | Reference (heif-enc) | Context (sips) | Result |
|---|---|---|---|---|
| png -> heic, jphoto (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) | 8.2 | 6.6 | 123.0 | PASS |
| png -> heic, jphoto: peak memory (MB) | 71.8 | 314.2 | 203.9 | PASS |
| png -> heic, jflat (45.8 MB of pixels, quality 50): throughput (MB/s of pixels) | 31.3 | 24.5 | 173.4 | PASS |
| png -> heic, jflat: peak memory (MB) | 75.1 | 300.4 | 173.7 | PASS |
| png -> heic, hstock (103.5 MB of pixels, quality 50): throughput (MB/s of pixels) [stock] | 17.7 | 11.4 | 191.8 | PASS |
| png -> heic, hstock: peak memory (MB) [stock] | 141.2 | 633.9 | 389.4 | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of luma (negative: ours smaller) | -1.4% | 0% (itself) | ours -12.2% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal SSIM (negative: ours smaller) | -0.3% | 0% (itself) | ours -13.3% | PASS |
| png -> heic, Kodak (24 photographs): BD-rate at equal PSNR of RGB (negative: ours smaller) | -0.3% | 0% (itself) | ours -12.0% | PASS |
| png -> heic, Kodak (24 photographs of 0.4 megapixels, quality 50): throughput (MB/s of pixels) | 4.4 | 3.4 | 9.0 | PASS |

commit: fea6ffc (plus the `heic-write` working tree)
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max
