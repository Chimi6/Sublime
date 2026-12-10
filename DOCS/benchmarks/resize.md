# Resize

**Latest** (2026-12-10, `feat/resize`, one core, machine shared (load 3.9 of 24 cpus): a 6000 by 4000 PNG to a quarter at 432 MB/s against 81 (ImageMagick) and 164 (image), to a 1024-wide thumbnail at 589 against 96 and 187, a 500 by 500 PNG enlarged four times at 68 against 15 and 31; peak memory 6.4 to 6.9 MB against 104 to 373 and 34 to 171; every line PASSES)

## Purpose

Resizing on the way between a reader and a writer (`--width`,
`--height`, `--fit`, `--scale`; `DOCS/RESIZING.md`): the thumbnail and
the enlargement people make most, timed as the whole conversion they run,
with the memory it takes. The resampler is a sink that holds a few rows,
so a large photograph should resize in about the memory it converts in.

## Reference

Two, both what people reach for. ImageMagick (`magick in -resize ...
out`, its default filter, which is Lanczos for these shapes), the tool
the task is usually done with; and the `image` crate, what a Rust
program does: decode the whole picture, `imageops::resize` with
`Lanczos3`, encode (its PNG at the `png` crate's `Default` deflate level,
the level every image pair holds the crates to; PPM by its own
encoder). Its `Triangle` filter is scored for quality beside it, not
timed. `bench/src/pairs/resize.rs`, `bench/pairs/resize.sh`.

## Pass lines

Not slower, and no more memory, than either reference: a row passes only
when it beats both. Quality is an `[extra]` row with no line: our
shrinking filter is area averaging (a box over each pixel's footprint),
softer than Lanczos by design (`DOCS/RESIZING.md`, Filters).

## Method

**Machine.** Recorded with each results block from the harness's
machine line, with the 1-minute load average at the start and end of the
run as an `[extra]` row: the machine may be shared.

**Inputs.** `resize gen-photo`: a generated photograph, written as an RGB
PNG by the `png` crate: smooth light across the frame, three hard-edged
discs, horizontal stripes whose period falls from 64 pixels to 2 across
the frame (what aliases when a shrink filters badly), and noise of plus
or minus 3. 6000 by 4000 (`rphoto.png`, 69 MB of pixels) and 500 by 500
(`rsmall.png`); each also as PPM, converted by ours.

**Shapes.** PNG to PNG: the photo to a quarter (`--scale 0.25`,
`-resize 25%`, 1500 by 1000), to a 1024-wide thumbnail (`--width 1024`,
`-resize 1024x`, 1024 by 683), and the small picture enlarged four times
(`--scale 4`, `-resize 400%`, 2000 by 2000). The quarter and the
enlargement again PPM to PPM `[extra]`, where no codec's time hides the
resampler's.

**Throughput.** MB/s of source plus target pixel bytes (3 a pixel) over
the median wall clock of the whole process: a shrink is mostly reading,
an enlargement mostly writing, and the sum counts both.

**Quality.** Each PNG output's PSNR against ImageMagick's
`-filter Lanczos -resize WxH!` result of the same size, made untimed in
the same run; the image crate's Triangle at the same size beside it.
PSNR against one filter's output measures agreement with that filter,
not fidelity to the scene: it ranks how close each is to Lanczos.

**Statistics.** `bench/run.sh resize`: three runs per command (nine when
the first takes under 0.1 s), median wall clock, peak resident memory
from GNU `time`. Pinned to one performance core (`bench_pin=core`, the
default): ImageMagick (OpenMP) and our PNG writer would each use every
core given, and on one core each the rows compare the work, not the
thread counts. The image pairs that run on the performance-core set
(`jpeg-png` and the rest) measure codecs that are threaded by design;
this pair measures the resampler around them.

## Threats to validity

- A generated photograph: its stripes and discs are harder on a shrink
  filter than most photographs, and its noise is uniform. No real
  photograph is committed.
- The PNG rows include each side's PNG reader and writer, which differ
  in speed and in the size they write; the PPM rows take them out.
  ImageMagick works in 16-bit (Q16-HDRI) and converts its pixels in and
  out, which is part of why it is slower and larger; that is what it
  costs a user.
- One machine, shared with other work while measured (load 3.9 of 24
  cpus): the pinned core may still be disturbed. The margins (2.2 to 12
  times on time, 5 to 58 times on memory) are much larger than such a
  disturbance, but a quiet rerun should replace the numbers before they
  are quoted.
- The quality row is agreement with ImageMagick's Lanczos, which favours
  the Lanczos filters by construction.

## Results

### 2026-12-10, feat/resize (working tree on dd782f8), load 3.9

| Target | Ours | Reference 1 | Reference 2 | Result |
|---|---|---|---|---|
| png -> png, quarter to 1500x1000 (68.7 MB + 4.3 MB of pixels): throughput (MB/s of source plus target pixels) [cpu 8] | 432.1 | 81.0 (ImageMagick) | 164.3 (image, Lanczos3) | PASS |
| png -> png, quarter: peak memory (MB) | 6.4 | 372.9 (ImageMagick) | 170.7 (image, Lanczos3) | PASS |
| png -> png, quarter: PSNR against ImageMagick's Lanczos (dB) [extra] | 46.29 | inf (ImageMagick default) | 95.47 (image, Lanczos3); 44.17 (image, Triangle) | n/a |
| png -> png, thumbnail to 1024x683 (68.7 MB + 2.0 MB of pixels): throughput (MB/s of source plus target pixels) [cpu 8] | 589.2 | 95.5 (ImageMagick) | 187.3 (image, Lanczos3) | PASS |
| png -> png, thumbnail: peak memory (MB) | 6.6 | 341.9 (ImageMagick) | 139.4 (image, Lanczos3) | PASS |
| png -> png, thumbnail: PSNR against ImageMagick's Lanczos (dB) [extra] | 46.01 | inf (ImageMagick default) | 91.81 (image, Lanczos3); 42.69 (image, Triangle) | n/a |
| png -> png, enlarge-4x to 2000x2000 (0.7 MB + 11.4 MB of pixels): throughput (MB/s of source plus target pixels) [cpu 8] | 68.2 | 15.3 (ImageMagick) | 31.4 (image, Lanczos3) | PASS |
| png -> png, enlarge-4x: peak memory (MB) | 6.9 | 104.3 (ImageMagick) | 33.6 (image, Lanczos3) | PASS |
| png -> png, enlarge-4x: PSNR against ImageMagick's Lanczos (dB) [extra] | 72.64 | 44.25 (ImageMagick default) | 98.47 (image, Lanczos3); 42.79 (image, Triangle) | n/a |
| ppm -> ppm, quarter to 1500x1000 (68.7 MB + 4.3 MB of pixels): throughput (MB/s of source plus target pixels) [extra] [cpu 8] | 1957.9 | 159.7 (ImageMagick) | 258.8 (image, Lanczos3) | PASS |
| ppm -> ppm, quarter: peak memory (MB) [extra] | 4.9 | 372.2 (ImageMagick) | 170.0 (image, Lanczos3) | PASS |
| ppm -> ppm, enlarge-4x to 2000x2000 (0.7 MB + 11.4 MB of pixels): throughput (MB/s of source plus target pixels) [extra] [cpu 8] | 615.6 | 117.3 (ImageMagick) | 125.8 (image, Lanczos3) | PASS |
| ppm -> ppm, enlarge-4x: peak memory (MB) [extra] | 5.1 | 71.7 (ImageMagick) | 32.6 (image, Lanczos3) | PASS |
| machine load (1-minute load average, start and end of the run) [extra] | 3.86, 3.86 | n/a | n/a | n/a |

pinning: cpu 8 (bench_pin=core); runs a command: 3, or 9 when it takes under 0.1 s
commit: dd782f8 (the feature uncommitted on it)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

An earlier run the same hour (load 2.2) agreed within 5% on every time
row except the image crate's enlargement, which encoded PNG at its own
fastest deflate level then (110 MB/s, a FAIL for ours at 68); holding it
to the `Default` level the other image pairs use made it 31. Our side
of that row is the PNG writer's (a PPM output takes 0.02 s of the 0.17).

## Conclusions

- Shrinking costs almost nothing beside reading: a PNG photograph goes
  to a quarter at the speed its reader runs, in the memory a plain
  conversion takes (6.4 MB, against 171 and 373), because no image is
  held. That is the case the feature was built for, and it holds for any
  height.
- Area averaging agrees with ImageMagick's own box filter exactly (an
  earlier check: PSNR 120, identical) and with its Lanczos at 46 dB,
  where the image crate's Triangle reaches 44: softer than Lanczos, as
  documented, and not aliased. A Lanczos shrink would cost about six
  times the resampler's work at a quarter (24 taps an axis for 5); the
  resampler is a tenth of the conversion, so it is affordable if a
  sharper shrink is ever wanted, as a filter option.
- Enlargement is Lanczos-3 and close to ImageMagick's (72.6 dB). Its
  PNG row is the PNG writer's speed; the resampler alone (PPM) is five
  times either reference.
- Not claimed: anything about real photographs, or about several cores.
