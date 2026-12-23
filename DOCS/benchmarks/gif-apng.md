# GIF and APNG

**Latest** (2026-12-23: every frame decoded 1.7 to 5.9 times as fast as the image crate for GIF and 1.1 to 1.9 for APNG; GIF written sooner than ffmpeg's in under an eighth of its memory; APNG at half to 60% of the size of ffmpeg's; on film, `--quality 80` is 30% smaller than gifski at 90 and closer to the source; every line PASS)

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

- Other builds ran on the machine (load average 15 to 20 of 24 threads):
  the rows of one pair were taken seconds apart, but moved by up to half
  between two runs of the whole. Sizes and quality do not depend on it.
- Peak signal to noise does not see flicker, nor what a held pixel leaves
  behind in a slow fade: below quality 90 both can show.
- One film clip, and two synthetic pictures.

## Results

### 2026-12-23

| Target | Ours | Reference | Result |
|---|---|---|---|
| gif frames, bunny (50 frames, 24.7 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 780.3 | 132.2 (image) | PASS |
| apng frames, bunny (50 frames, 24.7 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 190.0 | 151.9 (image) | PASS |
| apng -> gif, bunny: wall time (s) [cpus 0-15] | 1.78 | 2.27 (ffmpeg, one palette) | PASS |
| apng -> gif, bunny: peak memory (MB) | 11.3 | 144.1 (ffmpeg) | PASS |
| gif -> apng, bunny: wall time (s) [cpus 0-15] | 1.48 | 4.18 (ffmpeg) | PASS |
| gif -> apng, bunny: output size (MB) | 4.2 | 7.8 (ffmpeg) | PASS |
| gif frames, mandel (38 frames, 17.4 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 915.0 | 545.1 (image) | PASS |
| apng frames, mandel (38 frames, 17.4 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 595.9 | 321.8 (image) | PASS |
| apng -> gif, mandel: wall time (s) [cpus 0-15] | 0.48 | 0.70 (ffmpeg, one palette) | PASS |
| apng -> gif, mandel: peak memory (MB) | 10.3 | 109.9 (ffmpeg) | PASS |
| gif -> apng, mandel: wall time (s) [cpus 0-15] | 0.90 | 2.52 (ffmpeg) | PASS |
| gif -> apng, mandel: output size (MB) | 1.7 | 2.9 (ffmpeg) | PASS |
| gif frames, pattern (30 frames, 14.8 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 3083.5 | 570.0 (image) | PASS |
| apng frames, pattern (30 frames, 14.8 MB of pixels): decode throughput (MB/s of RGBA) [cpus 0-15] | 971.9 | 869.9 (image) | PASS |
| apng -> gif, pattern: wall time (s) [cpus 0-15] | 0.23 | 0.59 (ffmpeg, one palette) | PASS |
| apng -> gif, pattern: peak memory (MB) | 11.7 | 99.4 (ffmpeg) | PASS |
| gif -> apng, pattern: wall time (s) [cpus 0-15] | 0.38 | 1.28 (ffmpeg) | PASS |
| gif -> apng, pattern: output size (MB) | 0.3 | 0.6 (ffmpeg) | PASS |

| Source | Encoder | Bytes | PSNR (dB) | PSNR blurred (dB) |
|---|---|---|---|---|
| bunny.apng | ours | 3,282,332 | 35.0 | 44.0 |
| bunny.apng | ours, --quality 100 | 5,239,354 | 34.9 | 46.8 |
| bunny.apng | ours, --quality 80 | 2,140,986 | 32.8 | 41.2 |
| bunny.apng | ours, --dither none | 3,216,399 | 35.4 | 43.0 |
| bunny.apng | gifski -Q 90 | 3,065,223 | 32.6 | 40.7 |
| bunny.apng | gifski -Q 100 | 4,077,932 | 35.0 | 42.9 |
| bunny.apng | ffmpeg, one palette | 4,598,883 | 33.2 | 40.7 |
| bunny.apng | ffmpeg, a palette a frame | 5,510,117 | 33.3 | 40.9 |
| mandel.apng | ours | 1,367,857 | 38.5 | 42.6 |
| mandel.apng | ours, --quality 100 | 2,235,254 | 41.0 | 52.2 |
| mandel.apng | ours, --quality 80 | 1,047,871 | 34.6 | 36.6 |
| mandel.apng | ours, --dither none | 1,351,755 | 38.7 | 42.4 |
| mandel.apng | gifski -Q 90 | 1,517,623 | 38.4 | 43.0 |
| mandel.apng | gifski -Q 100 | 1,980,703 | 41.6 | 48.3 |
| mandel.apng | ffmpeg, one palette | 2,096,665 | 36.6 | 46.3 |
| mandel.apng | ffmpeg, a palette a frame | 2,229,977 | 36.3 | 47.2 |
| pattern.apng | ours | 321,578 | 46.5 | 59.6 |
| pattern.apng | ours, --quality 100 | 323,680 | 46.4 | 59.7 |
| pattern.apng | ours, --quality 80 | 311,053 | 45.1 | 52.5 |
| pattern.apng | ours, --dither none | 298,489 | 47.8 | 56.0 |
| pattern.apng | gifski -Q 90 | 312,368 | 45.5 | 53.9 |
| pattern.apng | gifski -Q 100 | 326,779 | 46.9 | 56.4 |
| pattern.apng | ffmpeg, one palette | 322,640 | 41.0 | 50.1 |
| pattern.apng | ffmpeg, a palette a frame | 415,072 | 42.1 | 51.4 |

pinning: cpus 0-15 (bench_pin=set); runs a command: 3, or 9 when it takes under 0.1 s
commit: a99e2576
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 8 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

## Conclusions

- A GIF frame's pixels are a palette lookup away from its indexes, and only
  the rectangle that changed is touched.
- Dithered frames in an APNG are smallest without row filters, and with what
  did not change left transparent: 12.9 MB became 4.2 on the film clip.
- On film our GIF is closer to the source than gifski's at the same size. On
  the zoom, where every pixel changes, gifski at 90 is level with ours, and at
  100 is smaller than ours at 100 and further off.
