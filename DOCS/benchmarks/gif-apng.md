# GIF and APNG

**Latest** (2026-12-23, the second run: every frame decoded 2.1 to 5.6 times as fast as the image crate for GIF and 1.1 to 2.4 for APNG; an APNG from a GIF in a fifth of ffmpeg's time at 53 to 67% of its size; on film the default GIF is 5% smaller than gifski's at 100 and nearer the source, and `--quality 80` smaller and nearer than gifski's at 90; 3 lines FAIL: a GIF takes 1.2 to 1.9 times ffmpeg's time, which chooses one palette)

## Purpose

Animations frame by frame: how fast each frame is composed, what whole
conversions take, and what the GIFs written are worth against the encoders
people use.

## Reference

Decoding: the `image` crate's animation decoders (the `gif` and `png` crates,
composed), in `bench/src/pairs/gif_apng.rs`. Writing: ffmpeg (`palettegen`
and `paletteuse`, one palette for the file or one a frame; its APNG encoder
with its defaults) and gifski 1.34.0. gifsicle and apngasm are not installed
here and were not compared.

## Pass lines

Not slower than the reference at decoding every frame and at each
conversion, in no more memory, and an APNG no larger. The GIFs' size and
quality are recorded, not judged: they trade against each other.

## Method

**Inputs.** Four seconds of Big Buck Bunny (480 by 270, 12.5 frames a
second), ffmpeg's mandelbrot zoom (400 by 300) and its test pattern (480 by
270), as APNGs, and our GIFs of them.

**Statistics.** Decoding is timed inside the process, the median of five runs
over the file; conversions as whole processes, the harness's median.

**Quality.** `bench/pairs/gif-quality.py`: peak signal to noise against the
source, pixel for pixel and after a Gaussian blur of 1.2 pixels on both, which
credits dithering as the eye does.

## Threats to validity

- Other builds ran on the machine: the rows of one pair were taken seconds
  apart, but moved by up to half between two runs of the whole. Sizes and
  quality do not depend on it.
- Peak signal to noise does not see flicker, nor what a held pixel leaves
  behind in a slow fade: below quality 90 both can show.
- One film clip, and two synthetic pictures.

## Results

### 2026-12-23, with what is shown held to and strings searched

What a pixel is left as is judged by what the viewer sees rather than by how
little the source changed, and each frame is coded in two ways. Load average 6
of 24 threads.

| Target | Ours | Reference | Result |
|---|---|---|---|
| gif frames, bunny (50 frames, 24.7 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 551.5 | 128.6 (image) | PASS |
| apng frames, bunny (50 frames, 24.7 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 400.4 | 167.3 (image) | PASS |
| apng -> gif, bunny: wall time (s) [cpus 0-15] | 1.40 | 1.05 (ffmpeg, one palette) | FAIL |
| apng -> gif, bunny: peak memory (MB) | 15.6 | 144.1 (ffmpeg) | PASS |
| gif -> apng, bunny: wall time (s) [cpus 0-15] | 0.54 | 3.00 (ffmpeg) | PASS |
| gif -> apng, bunny: output size (MB) | 4.9 | 9.2 (ffmpeg) | PASS |
| gif frames, mandel (38 frames, 17.4 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 1328.9 | 621.5 (image) | PASS |
| apng frames, mandel (38 frames, 17.4 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 691.7 | 573.0 (image) | PASS |
| apng -> gif, mandel: wall time (s) [cpus 0-15] | 0.46 | 0.24 (ffmpeg, one palette) | FAIL |
| apng -> gif, mandel: peak memory (MB) | 14.7 | 109.0 (ffmpeg) | PASS |
| gif -> apng, mandel: wall time (s) [cpus 0-15] | 0.36 | 2.20 (ffmpeg) | PASS |
| gif -> apng, mandel: output size (MB) | 2.0 | 3.6 (ffmpeg) | PASS |
| gif frames, pattern (30 frames, 14.8 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 3644.1 | 653.7 (image) | PASS |
| apng frames, pattern (30 frames, 14.8 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 1136.5 | 1022.9 (image) | PASS |
| apng -> gif, pattern: wall time (s) [cpus 0-15] | 0.21 | 0.17 (ffmpeg, one palette) | FAIL |
| apng -> gif, pattern: peak memory (MB) | 15.8 | 99.2 (ffmpeg) | PASS |
| gif -> apng, pattern: wall time (s) [cpus 0-15] | 0.08 | 0.38 (ffmpeg) | PASS |
| gif -> apng, pattern: output size (MB) | 0.4 | 0.6 (ffmpeg) | PASS |

| Source | Encoder | Bytes | PSNR (dB) | PSNR blurred (dB) |
|---|---|---|---|---|
| bunny.apng | ours | 3,876,758 | 35.7 | 47.3 |
| bunny.apng | ours, --quality 100 | 4,565,883 | 35.6 | 47.5 |
| bunny.apng | ours, --quality 80 | 2,967,994 | 34.7 | 46.5 |
| bunny.apng | ours, --dither none | 3,524,350 | 36.8 | 44.1 |
| bunny.apng | gifski -Q 90 | 3,065,223 | 32.6 | 40.7 |
| bunny.apng | gifski -Q 100 | 4,077,932 | 35.0 | 42.9 |
| bunny.apng | ffmpeg, one palette | 4,598,883 | 33.2 | 40.7 |
| bunny.apng | ffmpeg, a palette a frame | 5,510,117 | 33.3 | 40.9 |
| mandel.apng | ours | 1,675,015 | 40.6 | 50.8 |
| mandel.apng | ours, --quality 100 | 1,963,876 | 41.3 | 52.4 |
| mandel.apng | ours, --quality 80 | 1,415,938 | 38.7 | 47.7 |
| mandel.apng | ours, --dither none | 1,565,637 | 40.7 | 46.2 |
| mandel.apng | gifski -Q 90 | 1,517,623 | 38.4 | 43.0 |
| mandel.apng | gifski -Q 100 | 1,980,703 | 41.6 | 48.3 |
| mandel.apng | ffmpeg, one palette | 2,096,665 | 36.6 | 46.3 |
| mandel.apng | ffmpeg, a palette a frame | 2,229,977 | 36.3 | 47.2 |
| pattern.apng | ours | 328,749 | 46.4 | 59.5 |
| pattern.apng | ours, --quality 100 | 328,390 | 46.3 | 59.7 |
| pattern.apng | ours, --quality 80 | 330,888 | 46.1 | 57.2 |
| pattern.apng | ours, --dither none | 300,514 | 47.7 | 55.6 |
| pattern.apng | gifski -Q 90 | 312,368 | 45.5 | 53.9 |
| pattern.apng | gifski -Q 100 | 326,779 | 46.9 | 56.4 |
| pattern.apng | ffmpeg, one palette | 322,640 | 41.0 | 50.1 |
| pattern.apng | ffmpeg, a palette a frame | 415,072 | 42.1 | 51.4 |

pinning: cpus 0-15 (bench_pin=set); runs a command: 3, or 9 when it takes under 0.1 s
commit: d0b77463
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 8 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### Beside imagefx 0.3.0 (2026-12-23)

limetools' own encoder, which LimeKit's GIF tools use, built from its tag at
`opt-level` 3 as ours was (ours without link-time optimisation), on the same raw frames through each one's frame
API. Colour is imagefx's own measure (`gifbench metrics`: mean CIEDE2000
after a blur, 0 is the same, by its own decoder); time is processor time, the
least of three runs, milliseconds for the whole clip. Sublime ran with frames
the same as the last merged, as imagefx always merges them. Beside the clips
above: `screen`, 60 frames of 640 by 360 of an editor with smooth text,
typing, a menu, scrolling and a pointer; `page`, 50 frames of a page with a
gradient, cards and a progress bar; `pixel4x`, 48 frames of a 28-colour scene
at four times its size; `sprite`, 64 by 64 on transparency.

| Clip | Mode | Bytes, Sublime | Bytes, imagefx | Colour, Sublime | Colour, imagefx | ms, Sublime | ms, imagefx |
|---|---|---|---|---|---|---|---|
| bunny | one palette | 3,646,459 | 3,753,995 | 0.903 | 1.018 | 408 | 337 |
| bunny | one, no dither | 3,198,372 | 3,444,122 | 1.275 | 1.403 | 356 | 278 |
| bunny | one, lossy 40 | 1,640,116 | 1,853,015 | 1.635 | 1.971 | 1562 | 877 |
| bunny | a palette a frame | 3,888,006 | 4,285,833 | 0.854 | 0.949 | 1066 | 1917 |
| bunny | a frame, no dither | 3,500,416 | 3,933,715 | 1.203 | 1.307 | 903 | 1786 |
| bunny | a frame, lossy 40 | 1,650,703 | 1,516,147 | 1.613 | 2.341 | 2052 | 2519 |
| mandel | one palette | 1,590,316 | 1,779,620 | 0.266 | 0.213 | 276 | 199 |
| mandel | one, no dither | 1,455,646 | 1,581,391 | 0.439 | 0.330 | 242 | 127 |
| mandel | one, lossy 40 | 700,030 | 873,605 | 1.356 | 1.302 | 503 | 326 |
| mandel | a palette a frame | 1,675,015 | 2,100,240 | 0.263 | 0.185 | 407 | 427 |
| mandel | a frame, no dither | 1,565,637 | 1,923,559 | 0.449 | 0.314 | 378 | 477 |
| mandel | a frame, lossy 40 | 732,590 | 757,001 | 1.372 | 1.229 | 639 | 639 |
| pattern | one palette | 298,653 | 316,537 | 0.034 | 0.041 | 123 | 143 |
| pattern | one, no dither | 268,743 | 279,804 | 0.059 | 0.063 | 111 | 85 |
| pattern | one, lossy 40 | 254,309 | 297,385 | 0.145 | 0.187 | 199 | 204 |
| pattern | a palette a frame | 328,749 | 344,050 | 0.037 | 0.040 | 200 | 258 |
| pattern | a frame, no dither | 300,514 | 306,694 | 0.055 | 0.059 | 192 | 299 |
| pattern | a frame, lossy 40 | 272,561 | 256,571 | 0.157 | 0.380 | 301 | 317 |
| screen | one palette | 570,909 | 648,256 | 0.026 | 0.152 | 168 | 367 |
| screen | one, no dither | 569,105 | 595,559 | 0.025 | 0.175 | 161 | 190 |
| screen | one, lossy 40 | 407,144 | 374,552 | 0.074 | 1.083 | 326 | 507 |
| screen | a palette a frame | 609,644 | 721,966 | 0.021 | 0.080 | 160 | 495 |
| screen | a frame, no dither | 606,340 | 658,711 | 0.021 | 0.189 | 276 | 310 |
| screen | a frame, lossy 40 | 446,566 | 419,019 | 0.077 | 1.151 | 329 | 684 |
| page | one palette | 41,277 | 41,253 | 0.014 | 0.477 | 95 | 289 |
| page | one, no dither | 39,500 | 34,111 | 0.016 | 0.513 | 73 | 147 |
| page | one, lossy 40 | 39,899 | 30,043 | 0.017 | 0.746 | 99 | 338 |
| page | a palette a frame | 58,055 | 90,765 | 0.013 | 0.152 | 58 | 410 |
| page | a frame, no dither | 57,189 | 78,517 | 0.013 | 0.178 | 57 | 253 |
| page | a frame, lossy 40 | 56,140 | 75,491 | 0.016 | 0.727 | 73 | 765 |
| pixel4x | one palette | 252,757 | 275,850 | 0.000 | 0.000 | 319 | 94 |
| pixel4x | one, no dither | 252,757 | 275,850 | 0.000 | 0.000 | 253 | 168 |
| pixel4x | one, lossy 40 | 252,515 | 257,988 | 0.001 | 0.000 | 277 | 146 |
| pixel4x | a palette a frame | 252,757 | 278,106 | 0.000 | 0.000 | 279 | 120 |
| sprite | one, lossy 40 | 3,555 | 3,489 | 0.000 | 0.000 | 3 | 2 |
| sprite | a palette a frame | 3,555 | 4,521 | 0.000 | 0.000 | 2 | 2 |

The times above are from before the change that follows.

### One palette, sooner (2026-12-23)

The choice between a pixel's own index and the transparent one follows a
single string without copying the others; a pixel's colour is looked up in a
table of bytes, and searched for by itself only in cells that hold a colour of
the palette; the distances `lossy` needs are worked out once a palette. The
files are the same to the byte but for `pixel4x` lossy (252,515 to 252,704).
Processor time in milliseconds, the least of the runs (3 before, 8 after);
`pixel` is `pixel4x` at its own size.

| Clip | Mode | Before | After | imagefx | After over imagefx |
|---|---|---|---|---|---|
| bunny | one palette | 425 | 357 | 328 | 1.09 |
| bunny | one, no dither | 355 | 307 | 231 | 1.33 |
| bunny | one, lossy 40 | 1533 | 1379 | 822 | 1.68 |
| mandel | one palette | 274 | 258 | 198 | 1.30 |
| mandel | one, no dither | 244 | 223 | 127 | 1.76 |
| mandel | one, lossy 40 | 521 | 434 | 331 | 1.31 |
| pixel4x | one palette | 194 | 130 | 86 | 1.51 |
| pixel4x | one, lossy 40 | 254 | 175 | 137 | 1.28 |
| pixel | one palette | 18 | 12 | 7 | 1.7 |
| screen | one palette | 166 | 147 | 362 | 0.41 |
| screen | one, no dither | 163 | 141 | 190 | 0.74 |
| screen | one, lossy 40 | 327 | 268 | 517 | 0.52 |

Where imagefx is still ahead:

- **Time with one palette**, on film, the zoom and pixel art: 1.1 to 1.8 times
  imagefx's (the table below; it was 1.3 to 2.5). With a palette a frame, and
  on the screen recordings, ours is the faster.
- **Size with `lossy` at the same number**, on flat pictures (`screen` 9%,
  `page` 33%) and with a palette a frame (6 to 9%): the numbers are not the
  same strength. imagefx's colours are then 1.5 to 44 times
  farther off. By
  size, `screen` at lossy 140 is 294,494 bytes at 0.31.
- **`page` in one palette without dithering**, 14% smaller at 0.51 against
  0.02. With `colors: 64` ours is 30,566 bytes at 0.07.
- **Colour on the zoom**, 0.21 against 0.27, in a file 12% larger; at quality
  100 ours is 1,723,804 bytes at 0.22.
- **The sprite**, by 66 bytes with one palette.

## Conclusions

- A GIF frame's pixels are a palette lookup away from its indexes, and only
  the rectangle that changed is touched.
- Dithered frames in an APNG are smallest without row filters, and with what
  did not change left transparent: 12.9 MB became 4.9 on the film clip.
- In lossy coding, weighing what a string costs in colour against the pixels it
  codes is worth more than a tighter limit: at one size on film the colour
  error is a quarter less than with the limit alone, and a flat ground stays the
  colour it was.
