# The WebAssembly module's speed

**Latest** (2026-12-10, on 1.1.4: the threaded module on 8 threads converts a 4000 by 3000 photograph in Firefox in under half the time of the browser's own canvas encoders, PNG to JPEG 102 ms against 221 and JPEG to PNG 194 against 451, and writes a HEIC in 4.1 s where the fast module takes 21.3 and the small one 34.9; pixels already on a canvas still reach JPEG faster through the canvas, 49 ms against 102; it is 4,695,739 bytes, 1,832,296 gzipped)

**The fast module since** (2026-12-10, branch `perf/wasm-quick-wins`, the fast module in Firefox 162 against canvas on a 4000 by 3000 image: WebP to JPEG 237 ms against 277; with `effort: "fast"` JPEG to PNG 228 against 500, WebP to PNG 430 against 574, a canvas's pixels to PNG through `encodeRGBA` 318 against 348; JPEG from pixels 136 against 50, not beaten; the modules are 3,130,231 and 5,040,089 bytes)

**The fast module's JPEG codec since** (2026-12-10, branch `perf/wasm-simd`, on 1.1.4 with seven hand-written vector kernels in the fast module's JPEG codec and no branch on a coefficient's sign in the writer: PNG to JPEG 209 ms to 167, PAM to JPEG 100 to 57, JPEG decoded alone 99 to 72, JPEG to PNG 562 to 539; in Firefox PNG to JPEG 150 to 105 where canvas takes 153 to 166; the kernels add 7,681 bytes to the fast module)

**Before that** (2026-12-10, on 1.1.3: the fast module converts a 4000 by 3000 photograph in half to two thirds of the small module's time, a quarter for lossless WebP: PNG to JPEG 270 ms against 543, JPEG to PNG 689 against 1,262, PNG to HEIC 22.7 s against 46.5; it is 4,961,006 bytes, 1,826,862 gzipped, against 3,093,385 and 1,318,919)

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
line. The module's size lines are in `binary.md`; the three budgets are
`wasm/size-budget`, `wasm/size-budget-fast` and
`wasm/size-budget-threads`.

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
`wasm/sublime.js` in node. The 1.1.4 block's were in `temp/wasm-threads/`
(`bench.mjs`, `rounds.sh`, and `page/` with the browser page and the
server that sends the isolation headers and starts Firefox or Chrome),
not committed either.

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

### 2026-12-10, vector kernels (on 1.1.4)

The fast module of 1.1.4 against the same with the seven kernels of
"Vector kernels" below. Same machine, node and photograph as above
(PAM is the PPM's pixels under the other header; the 4:2:2 file is
cjpeg's of it at quality 85). Median milliseconds of `convert` (fastest
run; runs): each build in six fresh processes pinned to one core, the
builds in rotation, one conversion per process eight times over. The
first sitting had a load average of 12 falling to 6 and its runs lie
close; the second 14 to 15. In the first the module also held a kernel
that was then taken out (RGB to Y, Cb and Cr, see Rejected), which only
the quality 95 row runs through.

| | 1.1.4 fast | With kernels | | 1.1.4 fast, second sitting | With kernels | |
|---|---|---|---|---|---|---|
| png -> jpeg | 217 (200; 48) | 181 (167; 48) | -16.5% | 211 (202; 48) | 173 (168; 48) | -17.8% |
| jpeg -> png | 557 (547; 48) | 525 (519; 48) | -5.8% | 595 (561; 48) | 571 (536; 48) | -4.0% |
| pam -> jpeg | 100 (97; 48) | 68 (63; 48) | -32.2% | 141 (101; 48) | 95 (64; 48) | -32.9% |
| jpeg -> pam (decoding alone) | 95 (92; 48) | 70 (66; 48) | -26.8% | 119 (98; 48) | 91 (75; 48) | -23.7% |
| pam -> jpeg, quality 95 | 167 (165; 48) | 122 (118; 48) | -27.2% | 198 (174; 48) | 155 (133; 48) | -21.5% |
| jpeg (4:2:2) -> pam | 106 (102; 48) | 84 (80; 48) | -21.0% | 112 (105; 48) | 89 (82; 48) | -20.5% |

JPEG to PNG moves least because 76% of it is deflate. Native on one
core, from the table above for scale: PPM to JPEG 80, JPEG to PPM 80.

**The sign of a coefficient.** With the kernels in, `encode_block` was
still 36 ms of PAM to JPEG's 68, and 8 of that the quantizer: the rest
is entropy coding, which no vector helps. The steer came from a profile
of the encoder by another branch (57 of 115 ms in `encode_block`). The
bit writer already gathers 64 bits and writes four bytes at a time, and
run and size are one table lookup; what was left was `magnitude`, which
branched on whether a coefficient is negative, a coin toss the
processor loses half the time, once per nonzero coefficient. Without
the branch (a negative value is coded as one less, in its low bits; an
arithmetic shift supplies the one), a third sitting, load average 11
falling to 4, the kernels' module of the rebased branch between the two:

| | 1.1.4 fast | With kernels | And no branch | |
|---|---|---|---|---|
| png -> jpeg | 209 (202; 48) | 176 (167; 48) | 167 (155; 48) | -19.9% |
| jpeg -> png | 562 (550; 48) | 539 (524; 48) | 539 (524; 48) | -4.1% |
| pam -> jpeg | 100 (97; 48) | 67 (64; 48) | 57 (53; 48) | -43.3% |
| jpeg -> pam | 99 (95; 48) | 72 (68; 48) | 72 (68; 48) | -26.9% |
| pam -> jpeg, quality 95 | 171 (167; 48) | 134 (130; 48) | 111 (106; 48) | -35.2% |

It is scalar code, so the small module and the command line have it
too, and it writes the same bytes. Tried beside it and left out:
keeping the bytes short of a 32-bit word in the bit buffer rather than
pushing them one at a time (0.4% and 1.3% over the branchless form, 64
and 48 runs).

LimeKit's page in headless Firefox 162 (their image and method, as in
the block above; the released 1.1.4 fast module and this one served in
turn, two loads each, the page's medians of five; load average 7 to
10):

| | png -> jpeg (quality 85) | jpeg -> png | webp -> jpeg | pixels -> jpeg |
|---|---|---|---|---|
| Canvas (four loads) | 154 to 159 | 464 to 488 | 268 to 282 | 50 to 60 |
| 1.1.4 fast | 150, 152 | 458, 464 | 325, 329 | 149, 162 |
| With kernels | 120, 119 | 429, 420 | 299, 292 | 125, 115 |
| And no branch on the sign (a second pair of loads: canvas 153 to 166, 465 to 470, 265 to 277, 48 to 52; 1.1.4 fast 150 and 151, 453 and 451, 331 and 323, 164 and 147) | 105, 105 | 424, 434 | 280, 288 | 103, 100 |

Writing PNG is not touched: WebP to PNG read 668 and 684 before, 715
and 670 after, and pixels to PNG 732 and 738 before, 786 after and
1,538 in a load that was disturbed (724 and 727 in the second pair,
against 771 and 724).

Sizes: the fast module 5,007,834 bytes (5,000,153 in 1.1.4; budget
5,050,000), 1,843,254 gzipped (1,839,464); on the main branch this was
rebased onto, which has since gained resizing, 5,041,003, which is 8,997 under
the budget. The small module, which has
no kernels, 3,114,138 (3,113,967). The command line's binary has none
either, but it is not the same bytes: 5,720,800 against 5,754,392 built
the same way from 1.1.4, 33,592 fewer, from the scalar loops being
regrouped into functions the kernels and the check can call. It writes
the same files (the photograph to JPEG at qualities 85 and 95, and the
4:2:0 and 4:2:2 files decoded, compared byte for byte, the decoded one
against djpeg as well) in the same time (PNG to JPEG 0.15 s, JPEG to
PPM 0.06 s, before and after).

commit: this one (on d86cec6)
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

commit: af7e1c2 and 07b40da (on d86cec6)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-12-10, 1.1.4, the threaded module

The three modules of this commit, `scripts/check-wasm.sh`'s builds:
`sublime.wasm` 3,113,975 bytes (1,328,815 gzipped), `sublime-fast.wasm`
5,000,153 (1,839,471), `sublime-threads.wasm` 4,695,739 (1,832,296).
The first two are byte for byte what they were before this commit.

**In node**, the photograph of the Method above. Each build in a fresh
node 26.14 process, one after another in each of four rounds, every pair
twice (HEIC encoding once), so eight runs a cell and four for HEIC
encoding; the first run of a pair in a process is in the median. Nothing
pinned: the threaded module cannot be, so the other two were not either,
which is why their figures are a little under the 1.1.3 table's. The
machine was in use (load average 4.2 to 8.1). Milliseconds, median
(fastest). `threads` is `SublimeThreads.load`'s option; 8 is its default
on this machine. `pam` is the photograph as a PAM (RGBA into PNG, RGB
into JPEG: what a page builds from a canvas's pixels). The time is
`convert` as the page sees it, the copy into and out of the module and
the messages to the worker included.

| Build | png -> jpeg | jpeg -> png | jpeg -> webp (lossless) | pam -> png | pam -> jpeg | heic -> jpeg | heic -> png | png -> heic | png -> heic, `effort: "fast"` |
|---|---|---|---|---|---|---|---|---|---|
| `sublime.wasm` | 451 (437) | 1,079 (1,059) | 1,147 (1,028) | 1,552 (1,520) | 162 (158) | 717 (687) | 1,583 (1,552) | 38,883 (38,136) | 33,784 (32,841) |
| `sublime-fast.wasm` | 212 (201) | 564 (556) | 290 (262) | 911 (900) | 98 (97) | 436 (425) | 858 (848) | 18,760 (18,504) | 16,131 (15,959) |
| threaded, 2 threads | 139 (125) | 356 (343) | 247 (181) | 494 (482) | 70 (66) | 216 (194) | 305 (299) | 9,766 (9,499) | 8,314 (8,178) |
| threaded, 4 threads | 123 (109) | 250 (229) | 216 (148) | 285 (262) | 55 (51) | 124 (104) | 218 (203) | 5,184 (5,090) | 4,529 (4,385) |
| threaded, 8 threads | 114 (106) | 220 (202) | 216 (131) | 216 (205) | 48 (45) | 84 (63) | 160 (155) | 3,164 (2,826) | 2,624 (2,544) |
| threaded, 16 threads | 111 (100) | 214 (186) | 218 (121) | 214 (205) | 42 (40) | 69 (58) | 162 (150) | 2,230 (2,124) | 1,947 (1,902) |
| Native, all cores (1.1.3, above; `pam` there from PPM) | 90 | 180 | 120 | 140 | 40 | 60 | 180 | 1,790 | |

Lossless WebP's median is its first run in each process (216 against 131
for the second, on every thread count): the writer's code is compiled
when first run, on each thread. JPEG to lossless WebP with `effort:
"fast"`: 912, 214, and 160, 132, 124, 112 on 2, 4, 8, 16 threads. Every
conversion gave the same bytes from all six builds in every run
(compared by SHA-256). With one thread asked for, the threaded module
takes what the fast one does (202, 554, 257, 902, 104, 427, 852 ms and
15.9 s in the order above, HEIC at the fast effort; one process, the
fastest of three). Loading it, 19 workers started and ready, took 52 to
57 ms (35 workers for 16 threads: 69 to 77) where the fast module's one
instance takes about 10.

Against the fast module, 8 threads are worth 1.9 times on PNG to JPEG,
2.6 on JPEG to PNG, 4.2 on pixels to PNG, 5.2 and 5.4 on HEIC to JPEG
and to PNG, and 5.9 on HEIC encoding (8.4 with 16). PNG to JPEG gains
least because reading the PNG is one inflating thread, about 100 ms,
whatever the writer does; pixels to JPEG stops at 2, since the JPEG
writer's work before its bands (the pixels' conversion) is on one
thread, as on the command line.

**In Firefox 162 and Chrome 158, against canvas.** A page of our own
(not LimeKit's: theirs serves no isolation headers and calls the module
synchronously, so it cannot load the threaded module; ours is modelled
on it and served with `Cross-Origin-Opener-Policy: same-origin` and
`Cross-Origin-Embedder-Policy: require-corp`). Headless, on the same
machine, not pinned, load average 4.4 to 8.8. The same photograph. Each
conversion is done four ways one after another in each of five rounds
after one warm-up: canvas (`createImageBitmap`, `drawImage`,
`OffscreenCanvas.convertToBlob`), `sublime.wasm` and `sublime-fast.wasm`
on the page's main thread as LimeKit's page calls them, and
`sublime-threads.wasm` through its loader (8 threads, 19 workers).
"Pixels" start from a canvas already drawn: canvas encodes it; Sublime is
given a PAM the page builds from `getImageData`, and reading the pixels
and building the PAM are in its time, as on LimeKit's page. HEIC
encoding ran once per load. The page was loaded three times in Firefox
and twice in Chrome; each figure is the median of the loads' medians
(the mean of the two, for Chrome). A load's own median is within 16% of
it, or the range is given.

| Firefox 162 | canvas | `sublime.wasm` | `sublime-fast.wasm` | `sublime-threads.wasm` | threads against canvas |
|---|---|---|---|---|---|
| png -> jpeg (quality 85) | 221 | 385 | 198 | 102 | 2.2 times as fast |
| jpeg -> png | 451 | 1,052 | 558 | 194 | 2.3 |
| jpeg -> webp | 888 (lossy, 2.2 MB) | 1,053 | 244 | 134 (lossless, 12.2 MB) | |
| jpeg -> webp, `effort: "fast"` | | 916 | 204 | 122 | |
| pixels -> png | 425 | 1,584 | 963 | 274 | 1.6 |
| pixels -> jpeg | 49 | 194 | 148 | 102 | half as fast |
| heic -> jpeg | cannot | 657 | 455 | 97 (83 to 101) | |
| heic -> png | cannot | 1,538 | 880 | 162 (156 to 198) | |
| png -> heic | cannot | 34,906 | 21,290 | 4,089 (3,893 to 5,058) | |
| png -> heic, `effort: "fast"` | cannot | 30,204 | 17,664 | 3,422 (3,080 to 3,731) | |

| Chrome 158 | canvas | `sublime.wasm` | `sublime-fast.wasm` | `sublime-threads.wasm` | threads against canvas |
|---|---|---|---|---|---|
| png -> jpeg (quality 85) | 193 | 442 | 202 | 109 | 1.8 times as fast |
| jpeg -> png | 402 | 1,085 | 572 | 204 | 2.0 |
| jpeg -> webp | 970 (lossy) | 1,064 | 279 | 146 (lossless) | |
| pixels -> png | 397 | 1,636 | 987 | 271 | 1.5 |
| pixels -> jpeg | 64 | 213 | 148 | 97 | two thirds as fast |
| heic -> jpeg | cannot | 732 | 437 | 89 | |
| heic -> png | cannot | 1,589 | 855 | 152 | |
| png -> heic | cannot | 38,379 | 18,793 | 3,139 | |
| png -> heic, `effort: "fast"` | cannot | 34,536 | 16,333 | 2,814 | |

Pixels to JPEG is the one conversion canvas keeps. Measured apart in
Firefox, on a busier machine where the whole took 133 ms:
`getImageData` 51 ms, building the RGB PAM in JavaScript 37, which
leaves about 45 for the conversion (48 in node). Canvas encodes pixels
it already holds in 49: reading them back costs as much as that, before
Sublime has started. An entry that takes RGBA as it comes would save the
second part, not the first.

From a lossless WebP of the photograph (12.2 MB; two more Firefox
loads, load average 9, medians of each): to JPEG canvas 261 and 271, the
small module 432 and 434, the fast one 303 and 310, the threaded one 256
and 260; to PNG 660 and 603, 1,316 and 1,272, 744 and 714, 363 and 343.
Reading a lossless WebP is one thread's work, about 200 ms of it, so
into JPEG the threaded module is level with canvas and into PNG 1.8
times as fast. LimeKit's own harness, run unchanged on the fast module
for reference (`npm run bench:sublime -- --dir`, their image, the module
on the main thread, no isolation): JPEG to PNG 547 against canvas at
691, PNG to JPEG 168 against 200, WebP to JPEG 535 against 383, WebP to
PNG 719 against 631, pixels to JPEG 159 against 51, pixels to PNG 810
against 375.

Other thread counts, one Firefox load each (load average 9 to 10, so 10
to 15% high): with 4 threads (11 workers) PNG to JPEG 166 against
canvas at 246, JPEG to PNG 309 against 469, pixels to PNG 440 (fastest
343) against 415, HEIC to JPEG 178, to PNG 284, PNG to HEIC at the fast
effort 5.9 s; with 16 threads (35 workers) 103, 224, 299, 96, 203 ms and
2.3 s. LimeKit's own image (their generator; one Firefox load, 8
threads, load average 9.5): PNG to JPEG 79 against canvas at 163 and
the fast module at 156, JPEG to PNG 256 against 518 and 470, pixels to
PNG 227 against 357, pixels to JPEG 98 against 50, HEIC to JPEG 71 and
to PNG 195 (fast module 369 and 907), PNG to HEIC 4.7 s against 28.9.
`SublimeThreads.load` (the module fetched from the same machine,
compiled, 19 workers ready) took 42 to 93 ms in Firefox and 35 to 57 in
Chrome.

Also observed there: with the two headers on the document only, both
browsers refuse to start `sublime-threads-worker.js` (a worker's script
must carry the embedder policy too) and `load` rejects, naming the
script and the header; with no headers at all the loader falls back to
`sublime-fast.wasm` in one worker (`threaded` false) and converts.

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
  was all automatic when this was measured (the library had no vector
  code of its own; "Vector kernels" below is what it has since), and LLVM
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
- **Threads** are the rest (the threaded module, built since, gets back
  1.9 to 5.9 of it on 8 threads: the 1.1.4 results above), and for the
  two cases that prompted this the largest part: 9.7 times for HEIC encoding (the wavefront rows of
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

`scripts/check-wasm.sh` builds three modules and every release zip
carries them (the third since 1.1.4; see Threads below):

- `sublime.wasm`: as before (`opt-level = "z"`, no SIMD), 3,093,385
  bytes against `wasm/size-budget`. Runs on any engine with WebAssembly.
- `sublime-fast.wasm`: the `fast` profile of `wasm/Cargo.toml`
  (`opt-level = 3`) with `-C target-feature=+simd128`, 4,961,006 bytes
  against `wasm/size-budget-fast` (5,050,000). 1,867,621 bytes more to
  store and 507,943 more to download gzipped (+39%). It needs SIMD:
  Chrome and Edge 91 (May 2021), Firefox 89 (June 2021), Safari 16.4
  (March 2023), node 16.4. An engine without it refuses to compile the
  module, so a page falls back to `sublime.wasm`.

- `sublime-threads.wasm`: the `fast` profile and SIMD again, for
  `wasm32-wasip1-threads` with the crate's `threads` feature, its memory
  shared and allowed to 4 GiB (`-C link-arg=--max-memory=4294967296`):
  4,695,739 bytes against `wasm/size-budget-threads` (4,760,000),
  1,832,296 gzipped. It needs a cross-origin isolated page and its own
  loader, `wasm/sublime-threads.js` with `wasm/sublime-threads-worker.js`,
  which falls back to the other two without isolation. Tested by
  `wasm/threads.mjs` (the smoke and hostile-input checks through the
  loader, crashes, the fallback).

The first two are tested the same way (`wasm/smoke.mjs`,
`wasm/hostile.mjs`), and
`wasm/agree.mjs` holds all three to the same bytes (the threaded one at
2, 5 and 8 threads) on a conversion through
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

## Vector kernels

Added 2026-12-10 on 1.1.4 (branch `perf/wasm-simd`). The fast module's
SIMD had been the compiler's alone. This section is what the compiler
made of the JPEG, PNG and checksum loops, the seven loops that now have
a hand-written kernel (`src/simd/wasm32.rs`), and the ones that were
tried or weighed and left alone. The rule for keeping one: 5% or more
off a whole conversion, the kernel alone against the same source
without it.

### What the vectoriser emitted

Counted in the 1.1.4 fast module built with its name section kept (a
throwaway decoder of the code section: per function, the instructions
that compute on vectors, loads, stores and constants apart), beside
each function's share of a profile (`node --cpu-prof`, six conversions
of the photograph; milliseconds per conversion).

| Function | ms | Instructions | Vector | What it is |
|---|---|---|---|---|
| `jpeg::writer::encode_block` | 47 of 104 (PAM to JPEG) | 666 | 16 | The quantizer as 64-bit multiplies, two lanes a vector; the zigzag gather and its mask scalar, 63 steps; then entropy coding |
| `JpegRows::row` (luma of RGB) | 14 | 2,445 | 108 | Bytes gathered one lane at a time (36 `load8_lane`, 12 `load8_splat`), then 32-bit lanes |
| `jpeg::writer::fdct` | 13 | 673 | 217 | Vectorised, 48 shuffles to turn the block |
| `JpegRows::chroma_row` | 11 | 949 | 246 | 32-bit lanes, 60 shuffles |
| `jpeg::writer::encode_band` | 6 | 2,931 | 0 | Samples centred on zero one at a time |
| `jpeg::reader::emit_mcu_row` (upsampling, YCbCr to RGB) | 27 of 100 (JPEG to PAM) | 3,141 | 206 | Four pixels a vector in 32-bit lanes; 50 `extract_lane` and 16 `replace_lane` to interleave the three channels |
| `jpeg::reader::idct` | 22 | 761 | 142 | Half vector: 16 `extract_lane`, 16 `replace_lane`, 28 shuffles |
| `jpeg::reader::decode_block`, `Bits::decode` | 19, 8 | 1,630 | 0 | Entropy decoding, serial |
| `Inflater::fast_symbols` | 58 of 218 (PNG to JPEG) | 1,027 | 0 | Huffman decoding, serial; matches copied a word at a time |
| `png::reader::unfilter_row` and `paeth_bytes::<3>` | 30 | 2,700 and 169 | 15 and 19 | Paeth a pixel at a time: each pixel waits for the one before |
| `crc32_update` | 5 | 866 | 0 | Sixteen table lookups a step, four streams |
| `adler32_update` | 7 of 571 (JPEG to PNG) | 720 | 0 | Sums kept in the lanes of 64-bit words |
| `png::writer::apply_filter` | 7 | 882 | 37 | Vectorised |
| `Matcher::longest`, `deflate_lazy`, `write_block` | 236, 136, 64 | | | Deflate, 76% of JPEG to PNG; not touched here |

### Kept

Each row is one kernel alone in the fast module, against the same
source built with no kernel (which is itself 2 to 3% faster than 1.1.4
at writing JPEG: the scalar loops were regrouped around the kernels,
and a block's samples no longer wait in an array for the other chroma
block). Median milliseconds of `convert` in node, pinned; one
conversion per process, eight times over, in six or eight processes
per build taken in rotation. Three sittings: 48 runs under a load
average of 6 to 7, 120 runs as it rose from 7 to 20, and 48 or 64 runs
at 5 to 6.

| Kernel | Replaces | Conversion | Gain, three sittings |
|---|---|---|---|
| `idct` | Both passes of the inverse DCT, four lanes at a time in the scalar code's own 32-bit arithmetic; samples packed by saturating narrows | JPEG to PAM | 11.2%, 11.9%, 13.3% |
| `ycbcr_to_rgb` | YCbCr to RGB sixteen pixels a step in 16-bit lanes (the factors over 2^15 split as libjpeg-turbo splits them), three channels interleaved by shuffles | JPEG to PAM | 7.9%, 8.4%, 6.8% |
| `h2v2_fancy` | The 2 by 2 "fancy" chroma upsampling, sixteen columns a step | JPEG to PAM | 5.7%, 8.9%, 5.5% |
| `quantize` | The quantizer by one 32-bit multiply a lane, and the zigzag mask from a byte per coefficient moved to zigzag order by sixteen swizzles; the coefficients stay in natural order and the coding loop looks up the few that are not zero | PAM to JPEG | 7.9%, 8.4%, 8.2% (quality 95: 10.9%, 17.3%, 11.6%) |
| `fdct_samples` | A block's samples centred on zero and both passes of the forward DCT | PAM to JPEG | 5.9%, 8.4%, 5.2% (quality 95: 6.3%, 9.7%, 6.1%) |
| `luma_row` | Luma of a row of RGB, sixteen pixels a step, by two `i32x4.dot_i16x8_s` | PAM to JPEG | 5.9%, 3.5%, 6.2%, and 8.1% in a fourth sitting of 64 |
| `chroma_pair` | Cb and Cr of each 2 by 2 block of RGB, eight a step | PAM to JPEG | 2.0%, 4.6%, 6.2%, and 6.8% in a fourth sitting of 64 |

`chroma_pair` is the nearest the line: over 5% in the two quiet
sittings and under it in the two disturbed ones; the profile puts it
at 5.9 ms of 104 (`chroma_row` 10.9 to 5.0 ms). The same profile:
`row` 13.7 to 5.4 ms, `idct` 22 to 13, `emit_mcu_row` 27 to 12,
`encode_block` 46 to 36 (the quantizer and the mask took 17 of the 46
and take 8; the rest is entropy coding), `fdct` with the centring 19
to 11.

### Rejected

| Tried | Measured | Why not |
|---|---|---|
| Paeth unfiltering a pixel at a time, its bytes side by side in 16-bit lanes (3 and 4 bytes a pixel) | PNG to PAM, RGB: 154 to 149 ms (2.9%, 24 runs). An RGBA PNG: 178 to 167 (5.8%) | Each pixel waits for the one before, and the scalar code already runs the three bytes' chains at once. Over the line only for decoding an RGBA PNG alone; under it once the pixels go on to any writer |
| `h2v1_fancy` (4:2:2 files, written by cjpeg) | JPEG to PAM 121 to 115 (4.4%, 27 runs; a first sitting 2.4%) | Under 5% |
| RGB to all three of Y, Cb, Cr (quality 90 and over, where chroma is not halved) | PAM to JPEG at quality 95: 3.7%, 4.0%, 5.3%, 10.2% (48, 48, 64 and 120 runs) | On the line, mostly under it |
| The forward DCT without the centring of samples | PAM to JPEG 3% by the fastest run, 7.6% by a disturbed median of 16 | Replaced by `fdct_samples` |
| MP3's synthesis window (2026-12-20, `perf/mp3-decode`): the sixteen outputs `j` and `32 - j` of a step as four vectors each, held over the eight pairs of steps | `decodeAudio` of an hour of MP3 under node: 2.16 and 2.09 s without, 2.10 and 2.11 s with (two rounds each, alternated) | Nothing to take: the scalar loop, written over rows of 16 that lie side by side, is what the vectoriser makes of it already |
| MP3's 32-point cosine transform, its last three halvings (8 points) four lanes at a time with every value in a vector (`perf/mp3-decode`) | the same: 2.10 and 2.13 s without, 2.10 and 2.12 s with | The same: the scalar code holds the eight values of a lane in locals over 36 lanes side by side, and is vectorised as it stands |

Not written, because the profile bounds what they could give: Adler-32
(7 ms of 571 in JPEG to PNG, 1.2% if it cost nothing), CRC-32 (5 of
218 in PNG to JPEG, 2.4%; WebAssembly SIMD has no carry-less multiply,
so a vector CRC is table lookups again), the PNG writer's filters (7
of 571, vectorised already), PNG's Average filter (3.5 of 119), and
inflate's match copy (not among the functions the profile names; the
58 ms of `fast_symbols` is Huffman decoding). Weighed and left: an
inverse DCT in 16-bit lanes with `i32x4.dot_i16x8_s` where the
coefficients fit (two range tests a block to keep it exact for any
file; 2 to 3 ms of 70 by a count of instructions). What is left of
JPEG in either direction is entropy coding, which is serial.

### No `unsafe`

The exception to `unsafe_code = "forbid"` that these kernels were
allowed was not needed. In a build with `simd128` on, the intrinsics of
`core::arch::wasm32` are safe functions except those that take a
pointer, and a vector can be had without one: sixteen bytes of an array
read as a `u128` and split into two 64-bit lanes compile to one
`v128.load`, the reverse to one `v128.store`, and four `i32` of a block
through `i32x4(..)` and back nearly always the same (in the built
module `idct` has 24 `v128.load`, 15 `v128.load32_lane` and 25
`v128.store`; `fdct_samples` eight `v128.load8x8_u` and sixteen
`v128.store`). Slices are indexed with
their bounds checked like any others. No instruction of relaxed SIMD is
used.

### The same bytes

A kernel does the start of a scalar loop and the loop does the rest;
the loop is all there is in the small module and on the command line.

- `sublime::simd::check` runs every kernel beside its loop: rows of
  every length from 0 to 70 at three places in their buffers, 4,000
  blocks through the inverse DCT (coefficients as files hold them,
  sparse and dense, and of any 32-bit value at all, which wraps the
  same way in both), 2,000 through the forward one, and the quantizer
  at every table entry from 1 to 255 around each step of the quotient
  and past its range. `cargo test` runs it where there are no kernels;
  `scripts/check-wasm.sh` builds it as the fast module is built
  (`wasm/examples/simd_check.rs`) and runs it in node. Nine deliberate
  faults, one or two in each kernel, were each named by it; a
  tenth, one factor of the colour conversion off by one, was not,
  and changes no pixel: no value of Cr reaches the rounding it moves.
- `wasm/agree.mjs` now also converts noise of every width from 1 to 70
  (heights 1, 2 and 19, qualities 85 and 95) to JPEG and back in both
  modules, and the bytes must be the same.
- Every JPEG, PNG and Netpbm fixture and the big inputs, a 4:2:2 file
  among them (796 conversions) through the 1.1.4 fast
  module and this one: the same bytes each time. `tests/jpeg_suite.rs`
  (bit-exact against libjpeg-turbo) passes as before.

## Threads

Built on 1.1.4 as a third module; the results are above. What it took,
with no dependency added, and what was found on the way.

1. **The target.** `wasm32-wasip1-threads` (tier 2, a `rustup target
   add` on stable 1.100.1) has the standard library's threads: `spawn`
   goes through the bundled C library's `pthread_create` to one import,
   `wasi` `thread-spawn`, with a shared imported memory, atomics, and a
   stack and thread-local block per thread. The library's
   `std::thread::scope` calls run as they are. The other route was
   checked and is closed on stable: a `cdylib` for
   `wasm32-unknown-unknown` built with `-C target-feature=+atomics` links
   the standard library as shipped, and `std::thread::Builder::spawn`
   returns an error there (observed); rebuilding the standard library
   for it (`-Z build-std`) needs nightly and was not tried.
   Two things the target does not give: `available_parallelism` (the
   host tells the module, `set_threads`), and a way to tell this target
   from `wasm32-wasip1` in a stable `cfg` (`target_feature = "atomics"`
   is not set on stable), hence the library's `wasm-threads` feature.
2. **The gates.** `src/threads.rs` holds the question every threaded
   reader and writer asks: `AVAILABLE` (not WebAssembly, or the threaded
   build) and `count!()`. The count is a macro that expands to the
   standard library's call exactly as each site had it, because the
   other two modules had to stay the bytes they were (they did:
   `sha256` unchanged). As a function it gave the same answers and a
   small module 3,576 bytes smaller, since LLVM then removed the
   threaded branches it cannot prove dead today; that is a change to
   those two modules' bytes for another day.
3. **The host's half** (`wasm/sublime-threads.js` on the page,
   `wasm/sublime-threads-worker.js` in each worker). A pool of workers
   made before the first conversion, each an instance of the compiled
   module on the shared memory, asleep in `Atomics.wait` on a word of a
   control block; `thread-spawn` claims one with a compare-and-swap and
   wakes it. The conversion runs in a worker of its own. Thirteen
   `wasi_snapshot_preview1` imports are answered with stubs (listed in
   `wasm/README.md`); `fd_write` keeps what is written, so a panic's
   message reaches the page. A trap anywhere ends every worker and the
   memory, and both are made again.
4. **A pool cannot be waited for.** The first design had `thread-spawn`
   wait, when every worker was busy, for one to finish. None did: a
   spawn waited twenty seconds for threads whose work takes
   milliseconds. The likely cause, not confirmed in the C library's
   source: musl, which it derives from, holds its thread-list lock
   across a spawn and takes it again when a thread ends. So the pool is
   sized for the most that are alive at once, which was twice the thread
   count plus one (17 busy at 8 threads, 9 at 4, 33 at 16, first reached
   by HEIC to JPEG, where the decoder's threads and the writer's are
   alive together); `2n + 2` are started, and a spawn that still finds
   none asks the page for one more worker and waits for that one.
5. **The allocator was the bottleneck of HEIC encoding.** With the C
   library's allocator the encoder (the photograph, `effort: "fast"`,
   in node) took 16.0 s on one thread, 5.3 s on 4, 5.7 s on 8, 7.8 s on
   16 and 11.8 s on 24, with processor time rising from 22 s on 4
   threads to over two minutes on 16: it allocates 15 million small
   blocks for this picture, and the C library has one heap behind one
   spinning lock. The module now has an allocator in front of it (the
   end of `wasm/src/lib.rs`): size classes up to 32 KiB in 64 sets of
   free lists, a set per thread in turn. The same runs: 15.9, 4.5, 2.6
   and 1.9 s on 1, 4, 8 and 16 threads. The other conversions allocate a few thousand to a hundred
   thousand blocks and did not change.

6. **A thread that has not heard the memory grew.** Found after the
   release: `agree.mjs` failed once in CI, "memory access out of bounds"
   on the first conversion of a new instance (HEIC to PNG, 2 threads).
   In node 26 (V8 14.6) on this machine, a new instance for every
   conversion, 16 such loops at once: 8 to 19 crashes in 2,400 on 2
   threads (four runs), 68 on 3, 114 on 5, 70 in 1,200 on 8, 22 in 480
   on 16; HEIC to JPEG 14 in 2,400, PNG to HEIC 10 in 640; one loop
   alone, 1 in 400. The branch that failed in CI (`perf/wasm-simd`) and
   `main` are alike (11 and 14 in 2,400; 115 and 114 on 5 threads). On
   one instance used again and again: none in 2,400, since its memory
   stops growing. The command line, 300 runs and 60 of a debug build:
   one output, no failure.

   With names kept in the module, every trap is at a `memory.fill` or
   `memory.copy` (the bytes at the five offsets seen are `fc 0b 00` four
   times and `fc 0a 00 00` once), the first touch of a block just
   allocated: the HEVC decoder's buffers, a hash table's control bytes,
   a vector moved by `realloc`. The cause is V8's, and a module of a few
   instructions shows it (one thread grows a shared memory by a page
   while another waits, then touches the new page; 300 rounds each):

   | The waiting thread | then | failed |
   |---|---|---|
   | spins in a loop on an atomic load | `memory.fill` in the new page | 186 traps |
   | spins | `memory.size` | 201 stale |
   | spins | an ordinary store | 0 |
   | spins | `memory.grow(0)`, then the fill | 0 |
   | spins | calls a function that fills | 0 |
   | sleeps in `memory.atomic.wait32` | the fill | 0 |

   A thread takes in another's growth when it next enters a function (or
   wakes from a wait), not at a loop's turn, and until then its
   `memory.size` and the bounds of its bulk instructions are the old
   ones, though the pages are there. The C library's allocator lock is
   such a loop: a thread spins for it while the holder grows the memory,
   takes the lock, is given a block in the new pages, and returns to a
   caller that fills it, with no function entered on the way. A probe in
   the module's allocator found a block ending past the thread's
   `memory.size` 53 times in 2,400 conversions, each within the real
   size, each cured by `memory.grow(0)`, and that build did not crash.

   The fix is that probe as the allocator's last step (`seen`, at the
   end of `wasm/src/lib.rs`): 0 crashes in the 17,920 conversions of the
   runs above, which had 308. The loader guards its own views of the
   memory the same way (`reaching`), and a pool worker grows the memory
   by nothing before it runs a thread: with the memory grown while the
   workers were still starting, a worker's `memory.buffer` was the old
   one 6 times in 3,200 (a `RangeError` in an import), and never after.
   `wasm/threads-stress.mjs` (200 first conversions, 8 instances at
   once, 5 threads) failed in each of 34 runs before the fix, on 24
   threads and pinned to 4 and to 2 cores, and takes 6 s (23 s on 4
   cores) now that it passes. What is not covered is in `DOCS/STATE.md`.

7. **The same thread, inside the C library (1.6.0).** `threads stress`
   failed in CI on `feat/audio-1.6` ("heic -> png: memory access out of
   bounds"), and once on this machine under load (heic -> jpeg). With
   names kept, the trap was a `memory.fill` (`fc 0b 00`) inside the C
   library's `calloc`, called for `vec![0; n]` by `hevc::Samples::new`.
   `calloc` is `dlmalloc` and then a fill of the block, inline; `realloc`
   is the same with a `memory.copy` when it moves the block. A thread
   that waited in `dlmalloc` for the lock while another grew the memory
   comes back with a block in the new pages, and the fill or copy runs
   before the module's allocator gets the block back and `seen` can
   bring the thread up to date. The fix of item 6 covered the blocks
   `calloc` and `realloc` return, not what they do to them first.

   The HEIC conversions meet it too rarely to measure here: none in
   6,000 first conversions of each of 1.5.0, the 1.6 branch and the fix
   (16 at once, 5 threads, 8 cores with 4 busy loops each). So the
   module's test has a call that meets it often: `stress_memory` (the full
   threaded module only, `sublime.stressMemory(threads, rounds)`), eight
   threads each asking 256 times for a cleared block of 33 to 49 KiB,
   past what the module's allocator keeps, while the memory grows.
   On a new instance, 60 instances six at once, 24 threads unpinned:

   | Build | Instances crashed |
   |---|---|
   | 1.5.0 with the call | 45 of 180 (19, 15, 11) |
   | `feat/audio-1.6` with the call, the same runs | 51 of 180 (13, 20, 18) |
   | `feat/audio-1.6` with the call, other runs | 234 of 480 (15 to 39 in 60) |
   | `calloc` fixed, `realloc` not | 0 of 300; with vectors grown by `reserve_exact`, 1 of 180, in `realloc` |
   | the fix | 0 of 600 (both shapes); the module as built for release, 0 of 600 with 12 busy loops beside it |

   Where the stacks were kept, every crash was in `calloc`, but two in
   `realloc` with vectors grown by `reserve_exact` (one on 1.5.0, one with
   only `calloc` fixed).

   So 1.5.0 had the bug as much as the 1.6 branch: no merge of the
   branch made it likelier, and the branch's failures in CI were the
   rare event of item 6's old test coming up twice. The fix: the
   module's allocator asks the C library only for `malloc` and `free`
   (and for `realloc` to shrink a block, which it does where the block
   is), and clears and moves blocks itself, after `seen`; the block a
   vector is moved out of is passed through `seen` too, for a vector
   another thread made. `calloc` cleared every block anyway (the C
   library has no pages it knows to be new), so clearing here costs
   nothing; what `realloc` could grow in place is now copied. HEIC to
   PNG and to JPEG, PNG to JPEG and to HEIC, JPEG to PNG on a 4032-pixel
   picture, 8 threads: within the run-to-run spread of the machine
   (HEIC to PNG 103 to 124 ms before, 102 to 114 after). The module is
   2,572 bytes smaller.

   Left: the C library's own thread start (`__pthread_create`) takes a
   block with `malloc` and clears part of it inline, as `calloc` did; a
   thread starting while another grows the memory could still trap
   there. It was not seen in any run; only the engine can end it.

   Separately, CI on `feat/he-aac` ended with node's own fatal error
   (`Check failed: jit_page_->allocations_.erase(addr) == 1` in
   `ThreadIsolation::UnregisterWasmAllocation`, exit code 133) during
   the same test: V8's bookkeeping of compiled code as instances are
   dropped, not a memory access of the module. It was not seen here
   (node 26.14) and is not addressed.

What it costs a site: the two headers (`Cross-Origin-Opener-Policy:
same-origin`, `Cross-Origin-Embedder-Policy: require-corp`) on the page
and on the worker script, and with them every cross-origin embed
answering to `require-corp`; a third module to host; `2n + 3` workers
held while the page lives. A site that cannot set headers gets the
fallback (the fast or small module in one worker, the same API).

Still open: a way to most of the HEIC gain without shared memory. A HEIC
may be a grid of tiles coded independently (an iPhone's are 512 by 512),
and tiles need nothing from each other. A page could run one plain
module per worker, give each a band of the image, and have one of them
assemble the grid; the library would need an entry that codes one tile
and one that writes the container around given tiles. The output would
differ from the single-image file the command line writes.

## Not measured

- Safari. The 1.1.3 tables are V8 under node 26 and the 1.1.4 ones add
  Firefox and Chrome; Safari (JavaScriptCore) compiles the same modules
  with another compiler and will give other ratios, and the threaded
  loader has not been run in it at all (it uses nothing Safari 16.4
  lacks on paper: shared memory, `Atomics.wait` in workers, a compiled
  module posted to a worker).
- The threaded module on a machine with few cores, or a phone: the pool
  is `2n + 2` workers, and what they cost in memory there was not
  measured. On this machine's 24 threads, 4 threads of the module are
  what a 4-core machine would ask for, not what it would deliver.
- The threaded module's peak memory, and what its allocator holds back.
- Its start with a cold cache over a network: the 35 to 93 ms above is
  from the same machine.
- An engine without SIMD refusing the fast module: asserted from the
  specification, not observed (node 26 cannot turn SIMD off).
- An idle machine. The first, quieter figures are in Method.
- Peak memory of the module, ARM, and phones.
- `wasm-opt`.
