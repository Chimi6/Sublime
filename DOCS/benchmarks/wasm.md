# The WebAssembly module's speed

**Latest** (2026-12-10, on 1.1.4 with seven hand-written vector kernels in the fast module's JPEG codec and no branch on a coefficient's sign in the writer: PNG to JPEG 209 ms to 167, PAM to JPEG 100 to 57, JPEG decoded alone 99 to 72, JPEG to PNG 562 to 539; in Firefox PNG to JPEG 150 to 105 where canvas takes 153 to 166; the kernels add 7,681 bytes to the fast module)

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
- **Threads** are the rest, and for the two cases that prompted this the
  largest part: 9.7 times for HEIC encoding (the wavefront rows of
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
