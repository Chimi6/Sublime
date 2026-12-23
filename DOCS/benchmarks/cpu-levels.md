# Newer processors (x86-64 levels)

**Latest** (2026-12-23, 1.8.0): built for processors since about 2013
(x86-64-v3), images take 1.09x fewer cycles (median; 0.99 to 1.52), audio
1.07x (0.99 to 1.40), documents, tables and ZIP nothing that can be told
from noise. Every output is the same. The static Linux download loses far
more to musl's `memcpy`: up to 4.9x on data.

## Question

Every x86-64 download is built for the 2003 baseline (SSE2). What would
BMI2, AVX2 and FMA bring, and how could people get it? A measurement and
a recommendation; nothing here changes what ships.

## Method

- One source (a2174c76), rustc 1.100.1, the release profile, `RUSTFLAGS=-C
  target-cpu=` `x86-64`, `x86-64-v2` and `x86-64-v3`, a target directory
  each. The gnu target, as the other pages; the musl build is below.
- i7-13700K, Linux 7.2.7. Pinned to cpu 8 (a P-core), so on one thread; the
  versions in turn, forwards then backwards, 7 rounds, medians. User cycles
  and instructions from `perf_event_open`, threads included; processor time
  is user plus system. A run was taken again when the core's other
  hardware thread was over 5% busy.
- With threads: the 16 P-core threads (cpus 0-15), 7 rounds.
- Load: other work kept 1 to 3 of 24 cpus busy just before each pinned
  block. HEIC writing (4.3 busy after it) was taken again on a quiet
  machine and agreed (1.10x); HEIC reading with threads (6.9) was replaced.
- Images convert to and from PPM and audio to and from WAV, so that one
  codec is timed. Inputs: two wallpaper photographs and crops of them,
  three minutes of rock and chamber music encoded by ffmpeg, generated
  tables, this repository's Markdown. The HEIC input is our own writer's
  (no x265 here). Deflate and inflate are the library's functions, called
  by a small program.
- **Noise.** The three-level runs repeat within about 1% (Opus and HE-AAC
  were unsteadier, and gave the same medians again), but moving code moves
  the clock: a build whose document code is instruction for instruction
  the same differed by -4% to +5% there. Read nothing under 5% as a gain
  or a loss.

## Results

Ratios are baseline over the newer build: above 1 is faster. "Ten" is the
experiment below.

| Work | Baseline cycles, instructions | CPU ms | v2 cycles | v3 cycles | v3 instructions | v3 CPU time | v3 CPU time, threads | ten, cycles |
|---|---|---|---|---|---|---|---|---|
| PNG read, 2560x1920 photo | 0.12 G, 0.34 G | 27 | 1.01x | 0.99x | 1.07x | 0.99x | 1.00x | 1.01x |
| PNG write | 0.30 G, 0.87 G | 63 | 1.02x | 1.07x | 1.07x | 1.06x | 1.06x | 1.00x |
| JPEG read, 5120x2880, 4:2:0 | 0.41 G, 1.44 G | 86 | 1.17x | 1.52x | 1.55x | 1.45x | 1.46x | 1.37x |
| JPEG read, progressive 4:4:4 | 1.12 G, 3.35 G | 238 | 1.10x | 1.19x | 1.34x | 1.17x | 1.17x | 1.18x |
| JPEG write | 0.41 G, 1.73 G | 84 | 1.13x | 1.46x | 1.70x | 1.41x | 1.40x | 1.36x |
| WebP read, lossy | 1.67 G, 4.27 G | 324 | 0.96x | 0.99x | 1.02x | 0.99x | 0.99x | 0.99x |
| WebP read, lossless | 0.26 G, 0.77 G | 58 | 1.00x | 1.03x | 1.16x | 1.03x | 1.02x | 0.99x |
| WebP write | 0.29 G, 0.88 G | 66 | 1.07x | 1.21x | 1.30x | 1.19x | 1.16x | 1.13x |
| HEIC read | 0.94 G, 2.85 G | 184 | 1.04x | 1.02x | 1.13x | 1.02x | 1.02x | 0.99x |
| HEIC write, 1280x960 | 10.71 G, 32.96 G | 2031 | 1.00x | 1.10x | 1.13x | 1.10x | 1.09x | 1.00x |
| Resize to a quarter | 0.08 G, 0.48 G | 22 | 1.05x | 1.14x | 1.36x | 1.08x | 1.10x | 1.00x |
| Resize, four times larger | 0.06 G, 0.28 G | 14 | 0.96x | 1.11x | 1.70x | 1.08x | 1.07x | 1.00x |
| SVG, 5,000 shapes | 3.75 G, 10.56 G | 718 | 1.03x | 1.01x | 1.20x | 1.01x | 1.01x | 1.01x |
| SVG, shadows and text | 1.24 G, 4.08 G | 276 | 1.01x | 1.07x | 1.30x | 1.07x | 1.06x | 1.00x |
| MP3 read, 3 min | 0.45 G, 1.61 G | 92 | 1.02x | 1.20x | 1.41x | 1.18x | 1.15x | 1.11x |
| AAC read | 0.38 G, 1.40 G | 79 | 1.01x | 1.03x | 1.15x | 1.03x | 1.04x | 1.02x |
| HE-AAC read | 0.63 G, 2.28 G | 126 | 1.00x | 1.07x | 1.45x | 1.07x | 1.14x | 1.00x |
| Opus read | 1.57 G, 4.48 G | 307 | 1.00x | 1.03x | 1.12x | 1.03x | 1.02x | 1.00x |
| Vorbis read | 0.66 G, 2.25 G | 134 | 1.00x | 1.21x | 1.12x | 1.19x | 1.18x | 1.21x |
| FLAC read | 0.52 G, 1.54 G | 104 | 1.01x | 1.00x | 1.09x | 1.00x | 1.00x | 1.00x |
| MP3 write | 8.22 G, 36.64 G | 1588 | 1.04x | 1.08x | 1.20x | 1.07x | 1.08x | 1.01x |
| AAC write | 3.34 G, 11.19 G | 639 | 1.03x | 0.99x | 1.10x | 1.00x | 1.00x | 1.00x |
| FLAC write | 0.76 G, 3.45 G | 151 | 1.12x | 1.40x | 1.70x | 1.38x | 1.42x | 1.13x |
| XLSX to CSV, 300,000 rows | 2.06 G, 8.64 G | 399 | 1.02x | 1.01x | 1.01x | 1.01x | 1.01x | 1.03x |
| CSV to XLSX | 0.98 G, 4.14 G | 191 | 1.03x | 1.04x | 1.00x | 1.04x | 1.04x | 1.04x |
| ODS to CSV | 2.34 G, 9.37 G | 463 | 0.99x | 1.02x | 1.02x | 1.02x | 1.03x | 1.05x |
| CSV to ODS | 0.98 G, 4.04 G | 192 | 1.03x | 1.01x | 0.99x | 1.01x | 1.02x | 0.99x |
| DOCX to text, marked up | 0.19 G, 0.64 G | 45 | 1.01x | 1.00x | 1.04x | 0.99x | 1.01x | 0.99x |
| DOCX to text, prose | 0.10 G, 0.32 G | 26 | 0.99x | 1.01x | 1.03x | 1.00x | 0.99x | 1.00x |
| Markdown to DOCX | 0.33 G, 0.83 G | 68 | 0.99x | 1.03x | 1.00x | 1.03x | 1.03x | 1.00x |
| CSV to JSON | 0.18 G, 0.96 G | 42 | 1.00x | 0.95x | 1.03x | 0.96x | 0.97x | 0.96x |
| JSON to CSV | 0.82 G, 4.17 G | 168 | 1.07x | 1.06x | 1.01x | 1.06x | 1.06x | 0.96x |
| PDF to text, by Ghostscript | 0.21 G, 0.72 G | 41 | 1.00x | 1.00x | 1.05x | 1.00x | 1.00x | 0.99x |
| PDF to text, by Sublime | 0.39 G, 1.56 G | 77 | 0.96x | 0.95x | 1.04x | 0.96x | 0.96x | 0.97x |
| Deflate, CSV | 0.36 G, 1.32 G | 75 | 1.00x | 0.99x | 0.96x | 0.99x | n/a | n/a |
| Deflate, pixels | 0.16 G, 0.56 G | 40 | 1.00x | 1.05x | 1.01x | 1.04x | n/a | n/a |
| Inflate, CSV | 0.11 G, 0.41 G | 36 | 1.00x | 1.02x | 1.08x | 1.01x | n/a | n/a |
| Inflate, pixels | 0.44 G, 1.11 G | 101 | 1.00x | 1.00x | 1.11x | 1.00x | n/a | n/a |

| Area | v2 cycles, median (range) | v3 cycles, median (range) |
|---|---|---|
| Images (14) | 1.02x (0.96 to 1.17) | 1.09x (0.99 to 1.52) |
| Audio (9) | 1.01x (1.00 to 1.12) | 1.07x (0.99 to 1.40) |
| Documents and data (11) | 1.00x (0.96 to 1.07) | 1.01x (0.95 to 1.06) |
| Deflate and inflate (4) | 1.00x (1.00 to 1.00) | 1.01x (0.99 to 1.05) |

Seven of 38 reach about 1.2x or more: JPEG both ways, FLAC and WebP writing,
Vorbis and MP3 reading. v2 is not worth a build. Instructions fall more than cycles: many loops wait on memory or on
the last result, not on the width of a vector.

## Outputs

- The 38 rows above, and 8,404 conversions of the test fixtures (each file
  into four or five formats; 6,381 wrote one): v2 and v3 write the
  baseline's bytes and refuse the same files. So does the ten-function
  build, on all of these but the four ZIP rows, which it was not built for.
- `cargo test --release` built for v3 (link-time optimisation off, to
  build in reasonable time): 1,456 passed, none failed.
- **FMA changes nothing.** Rust never fuses `a * b + c` by itself, and the
  source has no `mul_add`. The v3 binary holds two fused instructions, both
  the remainder in `Gradient::color` (`rem_euclid(1.0)` and `(2.0)`), exact
  for a power of two. Calling `mul_add` would change results, and is slow
  without FMA: do not.

## Ways to deliver it

| | Second download | Run-time detection | Launcher | Build it yourself |
|---|---|---|---|---|
| Gain | all of the above | about half on average, most of it where it is large | all | all |
| Size | +4.4 MB archive (4.2 today); binary 8,845,424 bytes, +3.3%, over `size-budget` | +43,840 bytes for ten functions (+0.5%) | both binaries, 8.7 MB zipped | none |
| Old processor | dies with "Illegal instruction", no message | works, baseline code | works | their choice |
| Who picks | the user, who must know the processor | nobody | nobody | the user |
| `unsafe` | none | one block | none on Unix | none |
| Other cost | a target per system to build and test | `forbid` relaxed, Rust 1.86 | two files to keep together, 0.2 ms a start; Windows has no `exec`; library users get nothing | a line in the README |

- **Old processors** were tried in qemu 10.2.2: v3 dies on `qemu64`,
  `Nehalem` and `IvyBridge` and runs on `Haswell`; v2 dies on `qemu64`; the
  ten-function build runs on all four, with the same output.
- **Detection, how much `unsafe`.** Since Rust 1.86 a safe function may
  carry `#[target_feature]`; only calling it from ordinary code is unsafe.
  No intrinsics are needed: the same safe loop is compiled twice. One
  50-line module holds all of it, a trait whose `run` is
  `#[inline(always)]` and one function that runs it:

  ```rust
  if has_v3() {
      // SAFETY: `has_v3` found every feature that `with_v3` enables.
      return unsafe { with_v3(work, arguments) };
  }
  work.run(arguments)
  ```

  Each hot function becomes a `Work`, in safe code. Passing
  a plain function in place of the trait compiles and gains little (most of
  the bodies were not inlined into the v3 copy). `forbid(unsafe_code)` cannot be lifted for one
  module: it becomes `deny` with one `allow`, or the module becomes a crate
  of its own as `wasm/` is (not built). `rust-version` goes from 1.85 to
  1.86. `simd::check` could hold the two copies to each other.
- **ARM and wasm** gain nothing and lose nothing: NEON is in every 64-bit
  ARM build already, the fast wasm modules have their own kernels, and the
  detection compiles away on both.

## The functions worth it

Each switched on alone in one build, as cycles of the whole conversion:

| Function | Work | Saves |
|---|---|---|
| `jpeg::reader::idct` | JPEG read; progressive | 17%; 11% |
| `vorbis::decoder::decode_spectra` (channel coupling) | Vorbis read | 16% |
| `jpeg::writer::encode_band` (transform, quantize, code) | JPEG write | 16% |
| `webp::writer::span_cost` | WebP write | 12% |
| `jpeg::reader::ycbcr_to_rgb` | JPEG read; progressive | 11%; 5% |
| `jpeg::writer::luma_row` | JPEG write | 8% |
| `flac::lpc::residual_narrow` | FLAC write | 7% |
| `mp3::filter::Synthesis::window` | MP3 read | 6% |
| `mp3::reader::Stream::take` (to 16 bits) | MP3 read | 6% |
| `flac::encode::fixed_sums` | FLAC write | 5% |

These ten built together (the "ten" column) bring 53% of the cycles v3
saves, averaged over the 23 image and audio rows (5.3% against 9.9%). By
path: JPEG read 79%, progressive 96%, JPEG write 83%, Vorbis all, WebP
write 67%, MP3 read 60%, FLAC write 40%.

Next in line: `flac::lpc::dot` (5%), `draw::filter::box_blur` (5% of an SVG
with shadows), `image::resample::across` (6 to 10%, some of it lost again to
moved code), HEVC `reconstruct` and `rdoq::quantize` (3% and 1%). Not worth
it: `jpeg::reader::h2v2_fancy` (7% slower alone), `Rasterizer::fill`,
`paint_region`.

## The Linux download: musl

The release is static musl, whose `memcpy` starts a string instruction for
every copy however short: 70% of CSV to JSON and 56% of JSON to CSV is
spent in it. The CPU level does not help. Linked statically against glibc
2.39 (`-C target-feature=+crt-static` on the gnu target, in an Ubuntu 24.04
container) the file stays one that needs no library, and picks its
`memcpy` when it runs. Baseline builds, 5 rounds:

| Work | musl cycles | musl built for v3 | static glibc |
|---|---|---|---|
| HEIC read | 1.03 G | 1.02x | 1.09x |
| MP3 read, 3 min | 0.50 G | 1.24x | 1.11x |
| HE-AAC read | 0.81 G | 1.06x | 1.31x |
| XLSX to CSV, 300,000 rows | 3.55 G | 1.01x | 1.72x |
| CSV to XLSX | 1.84 G | 1.01x | 1.90x |
| ODS to CSV | 4.28 G | 1.00x | 1.82x |
| CSV to ODS | 1.86 G | 0.97x | 1.82x |
| DOCX to text, marked up | 0.27 G | 0.99x | 1.35x |
| DOCX to text, prose | 0.13 G | 1.00x | 1.31x |
| Markdown to DOCX | 0.52 G | 1.02x | 1.63x |
| CSV to JSON | 0.87 G | 0.99x | 4.87x |
| JSON to CSV | 2.36 G | 1.00x | 2.68x |
| PDF to text, by Ghostscript | 0.36 G | 1.00x | 1.67x |
| PDF to text, by Sublime | 0.55 G | 0.98x | 1.40x |

It is 9,835,392 bytes against 8,685,888. No `unsafe`, no choice for the
user; it does change the release workflow, and glibc's LGPL wants a line
in `NOTICE`. ARM's musl was not measured.

## Recommendation

1. Link the Linux download against static glibc. It is worth more than
   everything above to anyone converting documents or tables on Linux.
2. If one `unsafe` block is acceptable, detect at run time in the ten
   functions. It is the only way that reaches everyone who downloads.
3. No second download: 1.0x to 1.1x for most work does not pay for a file
   that dies without a word on the wrong machine.
4. Either way, one README line for those who build it themselves:
   `RUSTFLAGS="-C target-cpu=native" cargo build --release`.

## Not measured

Other processors (AMD, and Intel's small cores, run AVX2 differently),
Windows and macOS builds, x265 or phone HEIC files, hand-written AVX2.
