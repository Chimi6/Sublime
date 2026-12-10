# The WebAssembly module's speed

**Latest** (2026-12-10, on 1.1.4: the threaded module on 8 threads converts a 4000 by 3000 photograph in Firefox in under half the time of the browser's own canvas encoders, PNG to JPEG 102 ms against 221 and JPEG to PNG 194 against 451, and writes a HEIC in 4.1 s where the fast module takes 21.3 and the small one 34.9; pixels already on a canvas still reach JPEG faster through the canvas, 49 ms against 102; it is 4,695,739 bytes, 1,832,296 gzipped)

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
- **Threads** are the rest (the threaded module, built since, gets back
  1.9 to 5.9 of it on 8 threads: the 1.1.4 results above), and for the
  two cases that prompted this the largest part: 9.7 times for HEIC encoding (the wavefront rows of
  `io/hevc/encode`), 2.9 for JPEG to PNG. On this machine, 16 fast
  threads and 8 slow; a visitor's laptop has fewer.

**JPEG to PNG** is the PNG writer: decoding the JPEG takes 174 ms of
the fast module's 689, and writing the PNG (deflate, at the default
effort) the rest. The same holds natively (80 of 530 on one core), where
eight parts deflate at once and the whole takes 180. `effort: "fast"`
is the lever a page has today.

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
