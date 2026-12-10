# The WebAssembly module's speed

**Latest** (2026-12-10, branch `perf/wasm-quick-wins`, the fast module in Firefox 162 against canvas on a 4000 by 3000 image: WebP to JPEG 237 ms against 277; with `effort: "fast"` JPEG to PNG 228 against 500, WebP to PNG 430 against 574, a canvas's pixels to PNG through `encodeRGBA` 318 against 348; JPEG from pixels 136 against 50, not beaten; the modules are 3,130,231 and 5,040,089 bytes)

## Purpose

How long the module takes to convert images inside a JavaScript engine,
what each way of building it costs in bytes and buys in time, and where
the distance to the command line comes from. A site that runs the module
in a worker (LimeKit) measured the 1.1.3 module on a synthetic 4000 by
3000 image: PNG to JPEG 315 ms, JPEG to PNG 1,110, HEIC to JPEG 561, HEIC
to PNG 1,429, JPEG to lossless WebP 1,006, PNG and PPM to HEIC 36 to 42
seconds. The command line does each many times faster. Three causes were
suspected: the module is built for size (`opt-level = "z"`), without
SIMD, and it has no threads.

This is not a pair document: there is no reference tool and no pass
line. The module's size lines are in `binary.md`; the two budgets are
`wasm/size-budget` and `wasm/size-budget-fast`.

## Method

**Machine.** 13th Gen Intel Core i7-13700K, 24 threads, Linux
7.2.7 x86_64, node 26.14.0 (V8), rustc 1.100.1. The machine was in use
throughout (load average 8 to 19: a game and other builds), which no
pinning removes: the same command read 15 to 20% lower in the first,
quieter minutes (the small module then: 457, 1,105, 701, 1,579, 1,018 ms
and 39.1 s, LimeKit's figures to within their spread). The builds were
therefore run alternately, one after another in each round, so that all
of them saw the same conditions; ratios between rows of one table hold,
absolute figures are high by that much.

**Input.** One 4000 by 3000 RGB image: the 24 Kodak photographs (768 by
512, `bench/data/kodak`) laid in a grid, the portrait ones turned and the
twelve repeats mirrored. Real photographs at their own pixel scale, not
a gradient with noise. As PPM 36.0 MB; our own PNG of it 21.4 MB, JPEG
at quality 85 2.76 MB, HEIC at quality 50 1.43 MB.

**Statistics.** Each cell is the median wall clock in milliseconds of
`sublime.convert(bytes, from, to)` alone (the file already read, the
module already loaded), with the fastest run and the number of runs in
parentheses. Five rounds; in each, every build runs in a fresh node
process pinned to one performance core (`taskset -c 8`) and converts
each pair twice (HEIC encoding once). The first conversion of a pair in
a process is about 50 ms slower than the second (V8 compiles a function
when it is first called and again, optimised, once it is hot); both are
in the median. Loading the module (`WebAssembly.instantiate` of the
bytes) takes 11 to 32 ms and is not in any cell. Processor time was
recorded beside the wall clock and agrees with it within 2%.

**Native rows.** `sublime -q convert in out` of the 1.1.3 release
profile (opt-level 3, x86-64 baseline, so SSE2: the same 128-bit vectors
as WebAssembly SIMD), seven runs of the whole process. "One core" is the
process pinned to one core (`taskset -c 14`), which leaves its writers
one thread, and reads processor time, since a pinned process's wall
clock here included waiting for the core. "All cores" is the wall clock
unpinned.

**Builds.** Every build is `wasm/Cargo.toml`'s release profile (`lto =
"fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`) with
`opt-level` and the flags changed as its row says, the checkout's path
mapped away as `scripts/check-wasm.sh` does. Sizes are the file's bytes
and `gzip -9 -c | wc -c`.

**Scripts.** In `temp/wasm-speed/` when this was written (`build.sh`,
`bench.mjs`, `rounds.sh`, `native.sh`, `table.mjs`); not committed. They
amount to: build the module with `CARGO_PROFILE_RELEASE_OPT_LEVEL` and
`CARGO_ENCODED_RUSTFLAGS`, then time `Sublime.load` and `convert` from
`wasm/sublime.js` in node.

## Results

### 2026-12-10, 1.1.3

Milliseconds; median (fastest; runs).

| Build | bytes | gzip -9 | png -> jpeg | jpeg -> png | heic -> jpeg | heic -> png | jpeg -> webp (lossless) | png -> heic |
|---|---|---|---|---|---|---|---|---|
| `z` (the small module, as released) | 3,093,385 | 1,318,919 | 543 (505; 10) | 1,262 (1,210; 10) | 863 (780; 10) | 1,827 (1,764; 10) | 1,315 (1,158; 10) | 46,528 (45,052; 5) |
| `z`, SIMD | 3,064,261 | 1,311,060 | 554 (500; 10) | 1,284 (1,196; 10) | 906 (805; 10) | 1,852 (1,805; 10) | 1,342 (1,130; 10) | 46,939 (45,937; 5) |
| `s` | 3,668,623 | 1,531,824 | 318 (283; 10) | 780 (715; 10) | 635 (560; 10) | 1,152 (1,120; 10) | 583 (419; 10) | 30,372 (29,243; 5) |
| `s`, SIMD | 3,641,605 | 1,523,603 | 324 (286; 10) | 765 (719; 10) | 637 (560; 10) | 1,166 (1,110; 10) | 621 (423; 10) | 30,279 (28,981; 5) |
| 2 | 4,602,918 | 1,723,407 | 327 (273; 10) | 789 (723; 10) | 635 (557; 10) | 1,133 (1,087; 10) | 497 (394; 10) | 24,483 (22,887; 5) |
| 2, SIMD | 4,623,353 | 1,738,653 | 268 (223; 10) | 697 (644; 10) | 562 (485; 10) | 1,003 (968; 10) | 354 (296; 10) | 22,465 (21,763; 5) |
| 3 | 4,920,022 | 1,805,970 | 316 (265; 10) | 755 (707; 10) | 626 (542; 10) | 1,078 (1,062; 10) | 487 (376; 10) | 23,694 (22,998; 5) |
| 3, SIMD (the fast module) | 4,961,006 | 1,826,862 | 270 (222; 10) | 689 (622; 10) | 574 (483; 10) | 993 (956; 10) | 353 (296; 10) | 22,674 (21,740; 5) |
| 3, SIMD, `lto = "thin"` | 4,947,552 | 1,813,796 | 268 (221; 10) | 673 (629; 10) | 546 (477; 10) | 1,002 (955; 10) | 362 (291; 10) | 22,594 (22,020; 5) |
| 3, SIMD, `codegen-units = 16` | 5,176,731 | 1,887,361 | 270 (225; 10) | 668 (620; 10) | 560 (478; 10) | 1,008 (939; 10) | 416 (325; 10) | 21,925 (21,630; 5) |
| 3, SIMD, no LTO, 16 units | 4,498,398 | 1,669,329 | 383 (336; 10) | 773 (706; 10) | 611 (559; 10) | 1,174 (1,136; 10) | 596 (482; 10) | not run |
| `z`, no LTO, 16 units | 3,537,561 | 1,362,705 | 731 (661; 10) | 1,008 (926; 10) | 931 (861; 10) | 1,612 (1,541; 10) | 1,207 (1,012; 10) | not run |
| Native, one core | | | 160 | 530 | 390 | 800 | 250 | 17,350 |
| Native, all cores | | | 90 | 180 | 60 | 180 | 120 | 1,790 |

PPM to HEIC, the small module and the fast one: 44,488 (40,394; 5) and
21,426 (18,663; 5); native 16,330 on one core, 1,770 on all. PNG to
HEIC with `effort: "fast"`: 34,450 (33,427; 5) and 16,344 (16,246; 5).

Each direction alone, through PPM (three rounds, six runs):

| Build | jpeg -> ppm | png -> ppm | heic -> ppm | ppm -> jpeg | ppm -> png | ppm -> webp |
|---|---|---|---|---|---|---|
| `z` | 245 (174) | 354 (344) | 789 (725) | 199 (188) | 1,134 (1,033) | 1,154 (941) |
| `s` | 174 (132) | 208 (183) | 612 (530) | 132 (123) | 677 (598) | 470 (298) |
| 3 | 176 (124) | 187 (130) | 705 (512) | 206 (168) | 719 (592) | 450 (279) |
| 3, SIMD | 174 (120) | 185 (138) | 645 (465) | 176 (124) | 667 (527) | 283 (193) |
| Native, one core | 80 | 100 | 350 | 80 | 430 | 190 |
| Native, all cores | 80 | 90 | 90 | 40 | 140 | 70 |

Documents and data, for scale (three rounds, six runs; a 4.5 MB Word
document, 23.6 MB of CSV, a 41.4 MB workbook, 3.6 MB of Markdown, from
`bench/data`):

| Build | docx -> markdown | csv -> json | xlsx -> csv | markdown -> docx |
|---|---|---|---|---|
| `z` | 5,029 (4,526) | 184 (164) | 7,558 (7,412) | 241 (174) |
| `s` | 3,801 (3,538) | 158 (142) | 2,577 (2,417) | 202 (116) |
| 3 | 2,840 (2,328) | 125 (107) | 2,146 (2,095) | 218 (107) |
| 3, SIMD | 2,608 (2,270) | 131 (112) | 2,193 (2,097) | 216 (103) |
| Native, one core | 1,940 | 70 | 1,530 | 69 |

commit: this one (on 94f2574)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-12-10, against the browser's own encoders (Firefox 162)

LimeKit's page (`scripts/bench-sublime-canvas` in their repository,
served unchanged with each of our modules in turn): the module on the
page's main thread against `createImageBitmap`, `drawImage` and
`OffscreenCanvas.convertToBlob`, in headless Firefox 162 on the same
machine, not pinned. Their image, not ours: 4000 by 3000, two sine
gradients, an XOR pattern, and noise of 24 levels on every pixel (PNG
13.2 MB, JPEG at quality 90 5.2 MB). Each figure is the page's median of
five conversions (three for WebP); the page was loaded three times for
the small and fast modules and twice for the others, and the medians of
each load are given.

| | png -> jpeg (quality 85) | jpeg -> png | jpeg -> webp |
|---|---|---|---|
| Canvas (12 loads, the disturbed one apart) | 152 to 163 | 458 to 498 | 987 to 1,005 (lossy, 3.1 MB) |
| `z` (the small module) | 235, 237, 238 | 759, 760, 768 | 952, 954, 959 (lossless, `effort: "fast"`, 17.3 MB) |
| `s` | 196, 197 | 544, 545 | 313, 316 |
| 3 | 231, 445 | 516, 520 | 296, 299 |
| 2, SIMD | 153, 159 | 459, 460 | 231, 233 |
| 3, SIMD (the fast module) | 151, 151, 156 | 450, 451, 452 | 229, 229, 229 |

The small module's figures are LimeKit's own (241, 761, 995) to within
4%. The fast module is level with canvas on PNG to JPEG and JPEG to PNG
(151 against 154, 451 against 462) where the small one takes 1.5 and
1.6 times as long, and writes a lossless WebP in a quarter of the time
canvas takes for a lossy one. One load of level 3 without SIMD was
disturbed (PNG to JPEG 445 with canvas at 318 beside it, and canvas at
915 on JPEG to PNG).
In Firefox most of the PNG to JPEG gain is SIMD (231 to 151) and little
is the level, the other way round from V8: the split between the two
factors is the engine's, the product is about the same.

The same image into HEIC, `effort: "fast"`, in node, three runs each
(LimeKit: 46 s): the small module 46.3 s, the fast module 21.6, native
17.3 on one core and 1.37 on all. At the default effort: 50.1, 24.2,
19.4 and 1.46. Every pixel of this image carries noise, so the fast
effort's early exits rarely fire: it saves 8 to 11% here and 26 to 28%
on the photograph.

### 2026-12-10, pixels, fast PNG, and WebP decoding (branch `perf/wasm-quick-wins`)

The fast module of 1.1.4 against this branch's, in node as above (one
core, `taskset -c 12`, three rounds alternated, three runs each after a
warm-up; median, fastest in parentheses). The machine was busier than in
the block above (load average 9 to 11 throughout), so figures are high by
a tenth or more; the two columns saw the same conditions. Two 4000 by
3000 images: the Kodak mosaic ("photo"), and LimeKit's synthetic image
("synthetic": sine gradients, an XOR pattern, noise on every pixel).
`pam` rows are `convert` of the pixels as a PAM file (what a page did
before `encodeRGBA`); RGBA is opaque.

| | 1.1.4 photo | branch photo | 1.1.4 synthetic | branch synthetic |
|---|---|---|---|---|
| jpeg -> png | 611 (580) | 636 (604) | 519 (494) | 515 (484) |
| jpeg -> png, `effort: "fast"` | 614 (607) | 314 (309) | 519 (497) | 241 (237) |
| png -> jpeg | 217 (203) | 250 (219) | 168 (161) | 170 (162) |
| webp (lossless) -> ppm | 309 (297) | 198 (190) | 292 (273) | 173 (167) |
| webp (lossless) -> jpeg | 384 (378) | 331 (285) | 384 (369) | 273 (264) |
| webp (lossless) -> png | 802 (773) | 677 (661) | 770 (733) | 657 (648) |
| webp (lossless) -> png, fast | 794 (776) | 332 (311) | 769 (728) | 485 (415) |
| webp (lossy, libwebp q85) -> ppm | 321 (315) | 298 (281) | 375 (355) | 316 (307) |
| pam (RGB) -> jpeg | 113 (108) | 111 (106) | 112 (109) | 112 (107) |
| `encodeRGB` -> jpeg | | 108 (107) | | 109 (105) |
| pam (RGBA) -> jpeg | 127 (126) | 130 (125) | 131 (125) | 135 (127) |
| `encodeRGBA` -> jpeg | | 116 (114) | | 120 (112) |
| pam (RGB) -> png | 546 (515) | 512 (499) | 496 (469) | 470 (453) |
| pam (RGBA) -> png | 1,017 (990) | 1,011 (993) | 754 (734) | 727 (696) |
| `encodeRGBA` -> png | | 521 (513) | | 488 (460) |
| pam (RGBA) -> png, fast | 1,015 (1,006) | 295 (284) | 750 (718) | 322 (309) |
| `encodeRGBA` -> png, fast | | 155 (146) | | 274 (263) |

Sizes: the photo's PNG is 21,429,770 bytes at the default effort and
21,772,659 at fast (RGB), 23,063,997 and 24,907,468 as RGBA; the
synthetic image's 13,218,752 and 15,979,845 (RGB), 14,100,933 and
19,878,328 (RGBA). Balanced output is byte for byte 1.1.4's.

**Why pixels into PNG took twice JPEG to PNG.** Not the container: a PAM
header and a copy of each row are under 5 ms of 48 MB (`pam (RGB) ->
jpeg` against `encodeRGB`: 3 ms). The pixels came as RGBA with every
alpha 255. That is a third more samples, and every fourth filtered byte a
zero: the default level's matcher leaves its path for noise and walks
chains for matches that pay nothing (its search was 516 ms of the 904
against 205 of 462 for the same picture as RGB). `encodeRGBA` tests the
alphas (a vector fold) and writes opaque pixels as RGB. The page's
own share was building the PAM (14 to 17 ms for RGBA; 30 ms for the
JavaScript loop that flattened to RGB for JPEG).

**Copies of a 48 MB image**, each measured alone: into the module's
memory 2.7 ms; a PAM's header and row copies inside the module 0 to 5 ms;
the result copied out, 6 to 16 ms for 48 MB and 2 ms or less for a PNG or
JPEG (`copy: false` leaves it out). Through 1.1.4 a WebP or HEIC was
also copied whole before decoding (2 ms for 15 MB), and a two-pass
reader's input likewise; the input is now a file in memory that readers
borrow.

**The fast deflate level** against zlib-ng 2.3.3 (Python's `zlib`), on
the filtered rows of four images as the writer makes them, natively on
one core (`taskset -c 14`, fastest of three, load average 9; ours in the
writer's 256 KiB parts, zlib as one stream). Bytes are of the raw rows.

| Rows | fast (`Level::Quick`) | balanced | zlib level 1 | zlib level 6 |
|---|---|---|---|---|
| Photo, RGB, 36.0 MB | 60.47%, 132 ms | 59.54%, 439 ms | 59.47%, 309 ms | 57.46%, 662 ms |
| Photo, RGBA, 48.0 MB | 51.87%, 302 ms | 48.12%, 756 ms | 49.67%, 362 ms | 46.88%, 1,210 ms |
| Screenshot (an editor, 2560 by 1440), 11.1 MB | 3.63%, 4.5 ms | 3.52%, 8.8 ms | 3.60%, 5.9 ms | 3.44%, 16.8 ms |
| Graphic (flat shapes, type, gradients, 3000 by 2000), 18.0 MB | 0.67%, 3.9 ms | 0.61%, 6.4 ms | 0.66%, 4.1 ms | 0.59%, 14.9 ms |
| Synthetic, RGB, 36.0 MB | 44.47%, 213 ms | 36.84%, 396 ms | 41.00%, 214 ms | 34.52%, 411 ms |

Fast is level 1's ratio to within 1 to 2% on real images at 1.05 to 2.3
times its speed, and 8% behind it on the synthetic one at the same speed.
The screenshot and the graphic are drawn for this (Pillow, real source
text and system fonts), not captured.

**Against Firefox 162's canvas**, LimeKit's page as above (their image;
unpinned, load average 5 to 16; the fastest of seven conversions, since
medians moved by half under that load), with pairs added to a copy of
it: `effort: "fast"`, and `encodeRGBA` of `getImageData` in place of a
PAM. Canvas, the 1.1.4 fast module, this branch's; bytes in MB.

| | canvas | 1.1.4 fast | branch | branch over canvas |
|---|---|---|---|---|
| jpeg -> png | 491 to 500 (22.9) | 464 | 482 to 494 (22.7) | 0.98 |
| jpeg -> png, fast | | 479 | 228 to 242 (24.6) | 0.46 |
| png -> jpeg | 168 to 179 | 157 | 162 to 166 | 0.93 |
| webp -> jpeg | 273 to 280 | 333 | 237 to 241 | 0.86 |
| webp -> png | 567 to 595 (18.6) | 689 | 603 to 647 (13.2) | 1.01 to 1.14 |
| webp -> png, fast | | 710 | 430 (16.0) | 0.75 |
| pixels (PAM) -> jpeg | 50 to 54 | 155 | 152 | 3.0 |
| pixels (`encodeRGBA`) -> jpeg | | | 136 | 2.5 to 2.7 |
| pixels (PAM) -> png | 348 to 353 (18.6) | 779 | 755 (14.1) | 2.2 |
| pixels (PAM) -> png, fast | | 755 | 382 to 385 (19.9) | 1.02 to 1.09 |
| pixels (`encodeRGBA`) -> png | | | 489 (13.2) | 1.4 |
| pixels (`encodeRGBA`) -> png, fast | | | 313 to 318 (16.0) | 0.91 |

Beaten clearly: WebP to JPEG (14% sooner), and with the fast effort JPEG
to PNG (less than half the time, 7% more bytes than canvas) and WebP to
PNG (a quarter sooner, 14% fewer bytes). A tie: a canvas's pixels to PNG
with `encodeRGBA` and the fast effort (9% sooner, 14% fewer bytes; about
45 ms of the module's side, by the difference to node, is
`getImageData`, which canvas's encoder does not pay). Not beaten: JPEG from pixels, by 2.5 times, and PNG at the
default effort from pixels or WebP, where canvas deflates at about
zlib's level 1 (its PNG is 40% larger than ours).

**The JPEG encoder alone** against canvas's 50 ms: `encodeRGB` of 12
megapixels at quality 85 is 105 to 109 ms in node, 115 with the copy in
and the profiler on, of which: quantizing and Huffman-coding the blocks
(`encode_block`) 57 ms, half, at 200 ns a block; RGB to luma 15; chroma
from 2 by 2 sums 13; the forward DCT 13; gathering blocks 7; byte
stuffing 4; the copy in 4. With the DCT and the color conversion free it
would still be 74 ms: the entropy coder is the stage to attack first.

**Lossless WebP decoding**, 309 to 198 ms on the photo: of the 265 ms
before (quieter, profiled), reading prefix codes was 104 as a function
called four times a pixel, the pixel loop 80, the transforms 79. Now the
pixel loop with the reads inside it is 111 to 131 and the gradient
predictor 45, which is the dependency from each pixel to the next (three
forms of it, a channel at a time, as lanes of one word, as arrays, all
ran the same). Half the pixels of both encoders' streams are color-cache
hits and the rest literals, in no order a branch predictor learns. The
lossy decoder's time is the boolean decoder (a third), the loop filter
(a quarter), and the conversion to RGB; only the first was touched.

Natively (the command line, performance cores, fastest of seven,
alternated with 1.1.4's binary, load average 4 to 6): WebP (lossless) to
PPM 244 to 142 ms, libwebp's lossless photo to PNG 311 to 246, PPM to
PNG at fast 96 to 42; every other line within 3 ms of 1.1.4 (lossy WebP
to PNG 238 and 241, PPM to PNG 97 and 96, at max 255 and 254, JPEG to PNG
170 and 173, PNG to JPEG 52 and 51, PNG to WebP 102 and 91). `bench/run.sh
webp-png` passes every line.

The modules: 3,130,231 bytes (1.1.4: 3,113,980) and 5,040,089 (5,000,154).

commit: this one (on d86cec6)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

## Where the time goes

The distance from the small module to the command line on every core,
as a product of four factors, each a ratio of two rows above:

| Factor | png -> jpeg | jpeg -> png | heic -> jpeg | heic -> png | jpeg -> webp | png -> heic |
|---|---|---|---|---|---|---|
| Built for size: `z` over 3 | 1.72 | 1.67 | 1.38 | 1.69 | 2.70 | 1.96 |
| No SIMD: 3 over 3 with SIMD | 1.17 | 1.10 | 1.09 | 1.09 | 1.38 | 1.04 |
| WebAssembly itself: the fast module over native on one core | 1.69 | 1.30 | 1.47 | 1.24 | 1.41 | 1.31 |
| No threads: native on one core over native on all | 1.8 | 2.9 | 6.5 | 4.4 | 2.1 | 9.7 |
| All of it: `z` over native on all cores | 6.0 | 7.0 | 14 | 10 | 11 | 26 |

- **Built for size** is a factor of 1.4 to 2.7, and the one a build
  setting removes. `z` tells LLVM never to vectorise a loop and to inline
  almost nothing; `s` already gives back most of it (1.4 to 2.3) for 575
  KB, because it inlines again, and levels 2 and 3 add the loops.
- **SIMD** is 4 to 17%, and 38% for lossless WebP, on top of level 3. It
  is all automatic: the library has no vector code of its own, and LLVM
  turns loops into 128-bit ones only at levels 2 and 3. Counted in the
  library's code before linking, instructions that compute on vectors
  (not the loads and stores that copy structs): 0 at `z`, 20 at `s`,
  3,180 at 2, 5,612 at 3, in 35 functions of the HEVC code, 16 of WebP,
  11 of PNG and 10 of JPEG. That is why SIMD with `z` or `s` changes
  nothing but the size (29 KB smaller: struct copies in one instruction).
  The command line is at the same place: x86-64's baseline is SSE2, the
  same width, vectorised by the same compiler.
- **WebAssembly itself** costs 1.24 to 1.69 against the same code as
  machine code on one core: bounds-checked memory, a 32-bit address
  space, and V8's compiler in place of LLVM's backend. Nothing in the
  build removes it.
- **Threads** are the rest, and for the two cases that prompted this the
  largest part: 9.7 times for HEIC encoding (the wavefront rows of
  `io/hevc/encode`), 2.9 for JPEG to PNG. On this machine, 16 fast
  threads and 8 slow; a visitor's laptop has fewer.

**JPEG to PNG** is the PNG writer: decoding the JPEG takes 174 ms of
the fast module's 689, and writing the PNG (deflate, at the default
effort) the rest. The same holds natively (80 of 530 on one core), where
eight parts deflate at once and the whole takes 180. `effort: "fast"`
is the lever a page has (from the release after 1.1.4: until then fast
wrote what balanced does).

**HEIC encoding** is the mode search of the encoder, the same work as on
the command line, on one thread: 17.4 seconds natively on one core, 22.7
in the fast module. The build takes the module from 46.5 seconds to 22.7
and no further; `effort: "fast"` takes it to 16.3 on this photograph.

## What was built

`scripts/check-wasm.sh` now builds two modules and every release zip
carries both:

- `sublime.wasm`: as before (`opt-level = "z"`, no SIMD), 3,093,385
  bytes against `wasm/size-budget`. Runs on any engine with WebAssembly.
- `sublime-fast.wasm`: the `fast` profile of `wasm/Cargo.toml`
  (`opt-level = 3`) with `-C target-feature=+simd128`, 4,961,006 bytes
  against `wasm/size-budget-fast` (5,050,000). 1,867,621 bytes more to
  store and 507,943 more to download gzipped (+39%). It needs SIMD:
  Chrome and Edge 91 (May 2021), Firefox 89 (June 2021), Safari 16.4
  (March 2023), node 16.4. An engine without it refuses to compile the
  module, so a page falls back to `sublime.wasm`.

Both are tested the same way (`wasm/smoke.mjs`, `wasm/hostile.mjs`), and
`wasm/agree.mjs` holds them to the same bytes on a conversion through
each image codec and a few documents: the fast module is a build of the
same code, with no floating-point shortcuts. `wasm/sublime.js` needed no
change; `Sublime.load` takes either file.

Not chosen:

- **One module at `s`**: 1.4 to 2.3 times faster than `z` on the images
  (1.2 to 2.9 on the documents) for 575 KB (213 KB gzipped). The best trade if there is to be
  one module; it would take `wasm/size-budget` to about 3.75 MB, which
  is the maintainer's call and is not made here.
- **One module at 3 with SIMD**: every visitor would download 39% more,
  and Safari before 16.4 would get nothing.
- **Level 2 with SIMD** for the fast module: as fast as 3 on the images
  within the noise, and 338 KB smaller (4,623,353). Level 3 was kept
  because it is what the command line is built with, so the benchmarks
  in this directory describe the same code; switching is one line.
- **`lto = "thin"`, more codegen units**: no faster, no smaller. No LTO
  is 10 to 40% slower.
- **`wasm-opt`**: not installed here and not measured; still a toolchain
  dependency the build does not assume.
- **`panic = "abort"`** is already set, and is the only strategy
  `wasm32-unknown-unknown` has.

## Threads

Out of scope here; what it would take, with no dependency added:

1. **A target with threads.** `wasm32-unknown-unknown` has no
   `std::thread` (`spawn` returns an error; `cfg!(target_family =
   "wasm")` in the PNG, JPEG, WebP, HEIC and HEVC code is there for
   that). `wasm32-wasip1-threads` (tier 2, a `rustup target add`) has
   it: the standard library's threads over one import, `wasi
   thread-spawn`, with shared memory, atomics, and a stack and
   thread-local block per thread set up by the bundled libc. The
   library's `std::thread::scope` calls would then run as they are; the
   `cfg!` gates become "does this build have threads". The other
   route, `-C target-feature=+atomics` on `wasm32-unknown-unknown` with
   the standard library rebuilt (`-Z build-std`), needs nightly and
   leaves `std::thread::spawn` unimplemented, so every writer would need
   its own pool over raw imports, in `unsafe`.
2. **The host's half, in `sublime.js`.** `thread-spawn` is ours to
   implement: a pool of workers made before the first conversion (a
   thread blocked in a conversion cannot count on starting one: browsers
   start a worker from the creating thread's event loop), each instantiating the same compiled module on the
   same shared `WebAssembly.Memory` and waiting with `Atomics.wait`
   for a start request. The handful of WASI imports the standard library
   pulls in (clock, random, `fd_write` for a panic message, exit) need
   stubs. The conversion must itself run in a worker, since the main
   thread may not block. A trap now means discarding the memory and the
   whole pool. Views of a shared memory cannot be handed to
   `TextDecoder` or a `Blob` without a copy.
3. **The site's half.** `SharedArrayBuffer` exists only on a
   cross-origin isolated page: `Cross-Origin-Opener-Policy: same-origin`
   and `Cross-Origin-Embedder-Policy: require-corp` (or
   `credentialless`) on the document, and every embedded resource
   served to allow it. A host that cannot set headers (GitHub Pages)
   cannot use it, and third-party embeds on the page may stop working.
   Safari has it from 15.2.
4. **A third module.** The threaded build cannot be instantiated
   without shared memory, so it ships beside the other two, and the
   page picks by `crossOriginIsolated`.

A few weeks of work, most of it in the loader and in testing three
engines, for what the last row but one of the factor table shows: 2 to
10 times on 24 threads, less on a laptop's 4 to 8, and nothing for a
site that cannot set the two headers.

A way to most of the HEIC gain without shared memory: a HEIC may be a
grid of tiles coded independently (an iPhone's are 512 by 512), and
tiles need nothing from each other. A page could run one plain module
per worker, give each a band of the image, and have one of them
assemble the grid; the library would need an entry that codes one tile
and one that writes the container around given tiles. The output would
differ from the single-image file the command line writes.

## Not measured

- Chrome and Safari, and Firefox beyond the three conversions of
  LimeKit's page. The tables are V8 under node 26; Safari
  (JavaScriptCore) compiles the same module with another compiler and
  will give other ratios.
- An engine without SIMD refusing the fast module: asserted from the
  specification, not observed (node 26 cannot turn SIMD off).
- An idle machine. The first, quieter figures are in Method.
- Peak memory of the module, ARM, and phones.
- `wasm-opt`.
