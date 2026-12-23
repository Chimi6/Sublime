# Inflate

The inflater alone (`src/io/deflate/inflate.rs`), which PNG, ZIP, Word,
Excel, ODF and EPUB read through, against itself before a change and
against libdeflate 1.27. Not a conversion pair: there is no
`bench/run.sh` line for it.

## Method

One program holds the old inflater, the new one, and libdeflate (the
`libdeflate-sys` 1.27.0 crate, gcc, its BMI2 path chosen at run time), and
takes them in turn within each round, on one performance core. Ours is
pushed 256 KiB pieces and drained, as the PNG reader does; libdeflate
writes one whole warm buffer. Cycles, instructions and mispredicted
branches are user-mode counts (`perf_event_open`), medians over the
rounds, per byte of output. Every output is compared.

**Inputs**, all generated on the machine: the `jpeg-png` photo and flat
images at 2400 by 2400 as the `png` crate writes them; the photo's rows
through `gzip -6` (zlib's own matcher); eight wallpaper photographs from
`/usr/share/wallpapers`, 768 by 512 crops, filtered by Pillow, `gzip -6`; one of
them at 2560 by 1600 as our writer writes it; 24 MB of random CSV; 24 MB
of this repository's Markdown, repeated, at 6 and 1; 10 MB of worksheet
XML; the `ublue.png` wallpaper (RGBA).

## Results

### 2026-12-23, one call for a whole stream (`perf/ods-regression`)

`inflate`, the output's size known as for a ZIP entry, 1.7.1's, 1.8.0's and
this branch's in one program, alternated on one performance core, load
average 25 to 37. Microseconds of processor time **with the kernel's**,
medians of 9 (native) and 15 (fast WebAssembly settings, node):

| Output | native 1.7.1 | 1.8.0 | now | wasm 1.7.1 | 1.8.0 | now |
|---|---|---|---|---|---|---|
| ods XML, 34.8 MB | 24,997 | 21,871 | 22,165 | 12,017 | 8,415 | 9,304 |
| docx XML, 6.6 MB | 4,143 | 3,199 | 3,161 | 4,505 | 3,426 | 3,339 |
| Markdown, 3.0 MB | 3,000 | 2,027 | 1,956 | 2,764 | 2,178 | 1,589 |
| CSV, 3.3 MB | 4,578 | 3,076 | 2,990 | 4,704 | 3,046 | 3,094 |
| all literals, 3 MB | 4,964 | 3,832 | 3,964 | 5,645 | 4,440 | 4,409 |
| docx XML, 48,000 bytes | 25.4 | 30.4 | 19.3 | 31.6 | 34.8 | 28.9 |
| docx XML, 16,000 bytes | 11.2 | 18.8 | 10.5 | 12.7 | 15.4 | 10.4 |
| docx XML, 4,000 bytes | 5.0 | 6.2 | 5.8 | 4.5 | 6.8 | 6.9 |
| Markdown, 1,300 bytes | 3.1 | 4.4 | 4.6 | 4.1 | 6.1 | 6.0 |
| Markdown, 90 bytes | 1.6 | 2.2 | 2.2 | 2.2 | 3.1 | 3.0 |

- **At 16 and 48 KB of output** 1.8.0 was up to 68% slower than 1.7.1 and
  is now faster. Its slab lacked the room the loop wants behind
  the last of the output, so it was zeroed and copied a second time; and
  every match reaching past where a call of the loop started takes a slow
  way, which in a stream's first 16 KB is most of them, so the first calls
  are now short (512 bytes, then as much as there is). The loop itself has
  the same instructions (0.877 G to 0.876 on docx, 0.904 to 0.902 on CSV).
- **At 4 KB and less** a stream still takes 0.6 to 2.4 microseconds longer than
  in 1.7.1: the wider tables, and a window to zero.
- **Large streams have nothing to win back.** The 4 to 14% that one call
  was found to cost over pieces was in user cycles and with the pieces
  thrown away. Tried, each level within the noise: pieces copied into the
  caller's buffer (no slab, one copy) and a slab zeroed 64 KB at a time
  just ahead of the decoder. Refreshing the loop's history bound inside
  the loop costs 25 to 30% more instructions: a register spills.

**Checks.** 282,150 streams (zlib at every level, strategy and memory
level; whole, cut, extended, with bits flipped, under limits), 131,988 of
them errors: the bytes, errors and offsets of 1.8.0. 5,004 conversions of
fixtures by both binaries, 4,452 of them of damaged files: the same bytes,
messages and exit codes.

### 2026-12-21, entries of two symbols and loops over arrays (`perf/inflate-wall`)

i7-13700K, 15 rounds, load average 35 to 52, so cycles are higher than on a
quiet machine and the last few per cent are not to be read:

| Stream | old c/B | new c/B | libdeflate c/B | old ins/B | new ins/B | libdeflate ins/B |
|---|---|---|---|---|---|---|
| photo, png crate (all literals) | 4.40 | 4.55 | 4.52 | 12.73 | 10.91 | 9.55 |
| the same rows, gzip 6 | 14.54 | 9.85 | 9.78 | 26.12 | 15.11 | 15.72 |
| eight photographs, gzip 6 | 8.34 | 5.16 | 5.08 | 17.09 | 10.54 | 10.82 |
| a photograph, our writer | 7.04 | 4.43 | 4.28 | 14.63 | 9.35 | 9.47 |
| flat image | 0.44 | 0.42 | 0.57 | 1.27 | 1.21 | 0.89 |
| CSV, gzip 6 | 9.15 | 5.20 | 5.19 | 17.02 | 9.94 | 10.54 |
| Markdown, gzip 6 | 6.10 | 3.70 | 3.73 | 11.44 | 7.20 | 7.45 |
| Markdown, gzip 1 | 6.47 | 4.24 | 4.25 | 14.63 | 9.59 | 10.13 |
| worksheet XML, gzip 6 | 3.87 | 1.84 | 1.86 | 8.96 | 4.29 | 4.65 |
| RGBA wallpaper | 3.25 | 2.26 | 2.13 | 5.20 | 3.14 | 2.88 |

Apple M1 Max, idle (load average 1.4), the same files, 31 rounds, MB/s:

| Stream | old | new | libdeflate | new / libdeflate |
|---|---|---|---|---|
| photo, png crate (all literals) | 825 | 902 | 907 | 0.99 |
| the same rows, gzip 6 | 388 | 582 | 615 | 0.95 |
| eight photographs, gzip 6 | 653 | 1009 | 1125 | 0.90 |
| a photograph, our writer | 786 | 1136 | 1324 | 0.86 |
| flat image | 11938 | 13000 | 15317 | 0.85 |
| CSV, gzip 6 | 615 | 1046 | 1136 | 0.92 |
| Markdown, gzip 6 | 920 | 1436 | 1593 | 0.90 |
| Markdown, gzip 1 | 870 | 1233 | 1395 | 0.88 |
| worksheet XML, gzip 6 | 1446 | 2754 | 3083 | 0.89 |
| RGBA wallpaper | 1730 | 2559 | 2971 | 0.86 |

Much faster than before, and close to libdeflate without matching it on
every stream. On x86 it is from level to 8% behind where matches are
short (repeated runs); on ARM 1 to 16% behind.

**What is left on x86.** Cycles relative to libdeflate as it runs (BMI2),
medians of 7 paired runs, load average 68 to 87:

| Stream | libdeflate without BMI2 and SSSE3 | ours | ours built with BMI2 | ours, `inflate` in one call |
|---|---|---|---|---|
| the photo's rows, gzip 6 | 1.14 | 0.99 | 0.96 | 1.02 |
| eight photographs, gzip 6 | 1.17 | 1.02 | 1.00 | 1.08 |
| a photograph, our writer | 1.18 | 1.05 | 1.00 | 1.09 |
| CSV, gzip 6 | 1.18 | 1.01 | 0.97 | 1.05 |
| Markdown, gzip 6 | 1.18 | 1.02 | 0.98 | 1.08 |
| Markdown, gzip 1 | 1.20 | 1.02 | 0.96 | 1.04 |
| worksheet XML, gzip 6 | 1.20 | 0.99 | 0.95 | 1.12 |
| RGBA wallpaper | 1.13 | 1.08 | 1.03 | 1.11 |

BMI2's shifts are worth 3 to 6% to us, which covers the x86 gap on all of
these but the wallpaper. A normal build cannot have them: choosing a
function by processor at run time takes an `unsafe` call. They explain
nothing on ARM, where the cause of the gap has not been measured.

**What got slower.** Streams decoded by one call of `inflate` that are
under about 3 KB: 90 bytes of text 7,000 to 11,000 cycles, 1,300 bytes
18,000 to 23,000 (about a microsecond each; pushed in pieces, streams that
small are faster than before, all but the very smallest). The all-literal
photo is level on x86 (from 1% faster to 3% slower across runs) and 1 to 4%
slower in the fast WebAssembly module; there the match-heavy streams take
21 to 46% less time, and in the small module every stream takes under
half.

**Whole conversions** (user cycles, one core, 9 alternated runs, load
average about 50, same bytes): a 2560 by 1600 photograph's PNG to PPM 137 to
91 M; the wallpaper to PPM 121 to 112 M; a 9.3 MB worksheet to CSV 1,328 to
1,273 M (inflating is a small part of it).

**Checks.** 87,000 generated streams (random codes of all three block
types, libdeflate at every level, miniz_oxide) and 436,000 truncated,
extended or damaged copies, each whole, under an output limit, and in random
pieces: the same bytes and the same errors as the old inflater. In pieces,
the offset an error message gives differs in about one stream in a
thousand. 1,027 fixture conversions give the same bytes.
