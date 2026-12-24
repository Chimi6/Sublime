# Download size

**Latest** (2026-12-24, after 1.10.0): the binary is 7% (737 KB) smaller and the
WebAssembly modules 3% to 8% (compressed, 4% to 10%), with every output the
same and no conversion slower. What went is code compiled many times over,
tables a module can work out, and code a module cannot reach. No compiler
setting changed.

Where the bytes were in December, and what was tried then, is in
`binary.md`. This page is the work since.

## Rule

Speed and quality first: a change is kept only when no conversion gets
measurably slower, no output byte, message, or exit code changes, and peak
memory stays. "Within noise" is what the same binary measured against itself
gives.

## Method

- **Base**: 1.10.0 (a7e69b70) against 5d60af8a, built here with the release
  profile and the scripts' flags. Speeds are of rustc 1.100.1, sizes of
  1.101.0, which the release is built with. Machine: i7-13700K, Linux 7.2.7.
- **The compiler alone**: 1.101.0 for 1.100.1 changes 1.10.0 by -5,104 bytes
  (the binary) and -0.3% to +0.2% (the modules), and its speed by nothing
  that can be told (instructions within 0.9% either way, 1.000 in the
  middle). The savings are the same with both.
- **What to look at.** An unstripped build with line tables; every sixteenth
  byte of code asked of `addr2line -i`, and the bytes credited to each
  function along the inlined chain, by how many places it was compiled into.
- **Identity.** 56,722 conversions: every fixture to every format it
  reaches, some with options (pages, sizes, quality, spans, strict): exit
  code, both streams and the files' bytes. EPUB holds the time, and Pages
  and Numbers fresh UUIDs, in either version: those are compared with both
  masked.
- **Speed.** User-space instructions and cycles (`perf_event_open`), one
  pinned P-core, the two binaries in turn, the least of 15 rounds (120 for
  the small files). 65 conversions of large files (0.2 to 16 MB) and 55 of
  small ones (a page, a card, a second of sound), so that starting up counts.
  Threads: wall and processor time of alternated runs.
- **Moving code moves the clock.** 1.10.0 built twice from sources that
  differ in the version number alone differs by up to 3.3% in cycles on XML
  and JSON Lines with the same instructions to the last. In the table
  below the same two shapes and XLSX to JSON read up to 1.06; with every
  function and loop aligned, for the test only, XML and JSON Lines read
  0.97. So instructions are the measure, and cycles the check.
- **The modules.** Node 26 with the optimising compiler alone
  (`--no-liftoff`), 81 conversions, old and new module in one process in
  turn, the best of 15 (threads: 21, on 4 threads).

## Results

### Sizes

| | 1.10.0 | now | | gzip | now | brotli | now | |
|---|---|---|---|---|---|---|---|---|
| Command line | 10,578,056 | 9,841,304 | -7.0% | 5,226,398 | 4,942,612 | | | |
| `sublime` | 6,039,034 | 5,682,090 | -5.9% | 2,694,654 | 2,550,383 | 2,141,812 | 2,060,608 | -3.8% |
| `sublime-fast` | 10,194,006 | 9,462,342 | -7.2% | 3,825,391 | 3,612,087 | 2,887,742 | 2,744,829 | -4.9% |
| `sublime-threads` | 9,515,351 | 8,744,762 | -8.1% | 3,784,687 | 3,555,840 | 2,868,539 | 2,729,889 | -4.8% |
| `sublime-audio` | 1,764,091 | 1,686,435 | -4.4% | 797,368 | 749,247 | 648,023 | 609,257 | -6.0% |
| `sublime-data` | 699,070 | 665,787 | -4.8% | 299,606 | 276,324 | 248,173 | 227,905 | -8.2% |
| `sublime-data-extra` | 863,146 | 826,880 | -4.2% | 368,320 | 343,064 | 302,870 | 282,383 | -6.8% |
| `sublime-documents` | 2,748,315 | 2,556,433 | -7.0% | 1,188,244 | 1,116,179 | 950,110 | 907,810 | -4.5% |
| `sublime-images` | 588,692 | 552,756 | -6.1% | 260,244 | 234,470 | 218,304 | 196,428 | -10.0% |
| `sublime-images-animation` | 711,329 | 663,244 | -6.8% | 311,360 | 281,510 | 258,501 | 233,743 | -9.6% |
| `sublime-images-heic` | 895,177 | 831,509 | -7.1% | 384,128 | 346,559 | 316,486 | 286,449 | -9.5% |
| `sublime-images-svg` | 1,167,606 | 1,094,391 | -6.3% | 509,778 | 471,424 | 416,695 | 387,816 | -6.9% |
| `sublime-media` | 956,143 | 892,563 | -6.6% | 437,145 | 392,835 | 359,581 | 322,284 | -10.4% |
| `sublime-pdf` | 1,505,457 | 1,421,416 | -5.6% | 756,195 | 716,858 | 640,299 | 610,030 | -4.7% |
| `sublime-audio-fast` | 3,075,963 | 2,929,937 | -4.7% | 1,142,218 | 1,082,874 | 874,300 | 826,539 | -5.5% |
| `sublime-data-extra-fast` | 1,404,252 | 1,341,215 | -4.5% | 516,011 | 485,598 | 398,371 | 374,741 | -5.9% |
| `sublime-data-fast` | 1,120,494 | 1,070,556 | -4.5% | 418,220 | 389,577 | 325,676 | 303,577 | -6.8% |
| `sublime-documents-fast` | 4,328,299 | 3,994,310 | -7.7% | 1,618,946 | 1,521,852 | 1,232,397 | 1,171,627 | -4.9% |
| `sublime-images-animation-fast` | 1,074,646 | 995,846 | -7.3% | 412,427 | 375,106 | 325,986 | 295,620 | -9.3% |
| `sublime-images-fast` | 847,202 | 806,288 | -4.8% | 330,217 | 304,353 | 264,948 | 243,131 | -8.2% |
| `sublime-images-heic-fast` | 1,388,490 | 1,289,310 | -7.1% | 517,710 | 473,719 | 406,471 | 372,695 | -8.3% |
| `sublime-images-svg-fast` | 1,801,056 | 1,695,143 | -5.9% | 692,367 | 644,221 | 541,042 | 504,972 | -6.7% |
| `sublime-media-fast` | 1,640,921 | 1,554,198 | -5.3% | 621,314 | 577,110 | 478,053 | 440,226 | -7.9% |
| `sublime-pdf-fast` | 2,232,848 | 2,082,718 | -6.7% | 957,200 | 903,244 | 776,449 | 736,512 | -5.1% |
| `sublime-audio-threads` | 2,977,612 | 2,778,510 | -6.7% | 1,163,527 | 1,087,317 | 893,930 | 835,860 | -6.5% |
| `sublime-images-animation-threads` | 1,039,116 | 978,760 | -5.8% | 419,807 | 389,249 | 335,107 | 308,683 | -7.9% |
| `sublime-images-heic-threads` | 1,459,586 | 1,356,357 | -7.1% | 570,192 | 522,781 | 444,841 | 409,455 | -8.0% |
| `sublime-images-svg-threads` | 1,704,159 | 1,613,947 | -5.3% | 690,151 | 648,912 | 543,847 | 513,314 | -5.6% |
| `sublime-images-threads` | 829,552 | 807,101 | -2.7% | 339,830 | 320,523 | 275,442 | 257,732 | -6.4% |
| `sublime-media-threads` | 1,529,951 | 1,443,166 | -5.7% | 620,062 | 574,964 | 479,628 | 441,703 | -7.9% |
| `sublime-pdf-threads` | 2,105,292 | 1,972,720 | -6.3% | 952,634 | 905,965 | 780,947 | 745,753 | -4.5% |

### Speed, the binary

New over old: under 1 is faster.

| Conversions | How many | Instructions, mean | highest | Cycles, mean | lowest to highest |
|---|---|---|---|---|---|
| Images, large files | 17 | 0.998 | 1.000 | 0.996 | 0.96 to 1.01 |
| Images, small files | 4 | 0.999 | 0.999 | 0.987 | 0.98 to 1.00 |
| Audio, large files | 8 | 1.000 | 1.000 | 1.009 | 0.99 to 1.03 |
| Audio, small files | 7 | 1.000 | 1.002 | 0.993 | 0.98 to 1.00 |
| Video copies and subtitles, large files | 5 | 1.007 | 1.032 | 0.991 | 0.98 to 1.00 |
| Video copies and subtitles, small files | 4 | 1.001 | 1.003 | 0.985 | 0.98 to 0.99 |
| SVG and PDF drawing, large files | 3 | 0.994 | 0.996 | 0.981 | 0.96 to 0.99 |
| SVG and PDF drawing, small files | 2 | 0.998 | 0.999 | 0.986 | 0.98 to 0.99 |
| Spreadsheets, large files | 7 | 0.988 | 0.999 | 1.002 | 0.97 to 1.06 |
| Spreadsheets, small files | 8 | 0.949 | 0.999 | 0.970 | 0.96 to 0.98 |
| Data, large files | 9 | 0.988 | 1.003 | 1.004 | 0.97 to 1.06 |
| Data, small files | 11 | 0.999 | 1.000 | 0.979 | 0.96 to 0.99 |
| Pages, large files | 3 | 0.926 | 0.934 | 0.957 | 0.92 to 0.98 |
| Pages, small files | 6 | 0.943 | 0.994 | 0.984 | 0.96 to 1.00 |
| Word, OpenDocument, RTF, large files | 10 | 0.977 | 0.999 | 0.988 | 0.95 to 1.00 |
| Word, OpenDocument, RTF, small files | 6 | 0.982 | 0.998 | 0.983 | 0.98 to 0.99 |
| Markdown, HTML, EPUB, PDF text, large files | 5 | 0.976 | 1.000 | 0.987 | 0.94 to 1.02 |
| Markdown, HTML, EPUB, PDF text, small files | 5 | 0.992 | 1.000 | 0.977 | 0.96 to 1.00 |

Highest in instructions: MPEG-TS to MP4 at 1.032 (0.3 ms of 9 on 6.5 MB of
video, if they were all felt; cycles 0.97 to 1.02 over five runs), Matroska
to MP4 at 1.005, everything else at 1.003 or under. Peak memory (anonymous)
is the same within 2%. With threads, HEIC and FLAC (40 to 250 alternated
runs) are within the error of the mean.

### Speed, the modules

Time, new over old: the mean, and the highest in brackets.

| Conversions | How many | small | fast | threaded |
|---|---|---|---|---|
| Images, large files | 12 | 1.000 (1.05) | 0.996 (1.03) | 0.997 (1.05) |
| Images, small files | 3 | 0.916 (0.99) | 0.832 (0.90) | 0.891 (0.94) |
| Audio, large files | 8 | 1.001 (1.02) | 0.999 (1.03) | 0.983 (1.04) |
| Audio, small files | 4 | 0.990 (1.00) | 0.958 (0.99) | 0.956 (0.98) |
| Video copies and subtitles, large files | 3 | 1.010 (1.04) | 0.979 (1.06) | 1.017 (1.04) |
| Video copies and subtitles, small files | 1 | 0.887 (0.89) | 0.849 (0.85) | 0.949 (0.95) |
| SVG and PDF drawing, large files | 3 | 0.997 (1.00) | 0.996 (1.00) | 0.953 (1.00) |
| SVG and PDF drawing, small files | 1 | 0.923 (0.92) | 0.765 (0.77) | 0.617 (0.62) |
| Spreadsheets, large files | 6 | 0.965 (1.01) | 0.995 (1.05) | 0.999 (1.02) |
| Spreadsheets, small files | 7 | 0.922 (0.98) | 0.857 (0.96) | 0.879 (0.94) |
| Data, large files | 5 | 0.982 (1.02) | 0.992 (1.01) | 0.967 (1.01) |
| Data, small files | 4 | 0.566 (0.82) | 0.470 (0.65) | 0.779 (0.85) |
| Pages, large files | 2 | 0.988 (1.00) | 0.942 (0.96) | 0.961 (0.98) |
| Pages, small files | 3 | 0.951 (0.98) | 0.935 (0.96) | 0.932 (1.00) |
| Word, OpenDocument, RTF, large files | 6 | 0.993 (1.01) | 0.977 (1.00) | 0.978 (1.02) |
| Word, OpenDocument, RTF, small files | 4 | 0.949 (0.98) | 0.891 (0.94) | 0.882 (0.93) |
| Markdown, HTML, EPUB, PDF text, large files | 5 | 0.988 (1.00) | 0.982 (1.00) | 0.983 (1.01) |
| Markdown, HTML, EPUB, PDF text, small files | 4 | 0.821 (0.94) | 0.705 (0.85) | 0.914 (1.00) |

A module measured against its own copy moves by 1.5%, the short video
copies by up to 7%; the ones over 1.03 above did not repeat with the two
modules in the other order. Small conversions gain most because the list of formats,
which each call gathered again, is gathered once.

## What changed

| Change | Binary, bytes |
|---|---|
| Sorts off the hot paths go through the one in `src/order.rs` (the standard library compiles its sort for every type and comparison), and pairs are sorted as words | -242,552 |
| Headers, setups, error conversions and other seldom run code is compiled once, not into each caller (`#[inline(never)]`) | -163,608 |
| A hash map whose table is compiled once (`src/map.rs`) for the standard one's 79 copies | -151,768 |
| CTB rows, frames and pictures looked up without ordered maps | -73,064 |
| One queue between threads (`src/channel.rs`) for `std::sync::mpsc`, which compiles three kinds of queue a type | -72,960 |
| The iWork schema: eight bytes a record for twelve and sixteen, and names that share their letters | -31,968 |
| The map in the data formats, PDF and SQLite too; one search less in the YAML writer | -15,232 |
| Giving back what the first two cost: a few items sorted without asking for memory, the hash by one multiplication, names compared before anything is built | +10,624 |

In the modules, besides: the checksum tables of ZIP, Ogg and FLAC are
worked out on first use, 16 to 32 KB that hardly compress: 18 microseconds
on a module's first PNG, 0.50 to 0.52 ms, where loading the module and
converting it take 3.24 ms for 3.42; and a module without threads no longer has the code that
would start them (`crate::threads::count!` is the number one there).

Each row is the binary built at that step.

## Tried and left out

| What | Bytes (binary) | Why not |
|---|---|---|
| `opt-level = 2` | -600 KB | 15 to 29% more instructions in writing WebP and FLAC, resizing, tracing, and reading MP3 |
| `opt-level = "s"` | -2.4 MB | not timed again: 10 to 40% slower on every shape in `binary.md` |
| A lower inlining limit (`-inline-threshold=50`), the hot helpers marked `#[inline]` | -920 KB | pictures and sound the same; documents 2 to 6% slower, spreadsheets 2 to 5% |
| `-C force-unwind-tables=no` | 0 | the standard library's tables are what is there |
| Packed relocations (`-z pack-relative-relocs`) | -286 KB (-26 KB compressed) | Linux only: our download carries its own glibc and could have it, a plain build would then need glibc 2.36. Open |
| Splitting the document formats into a crate built for size | some -0.5 MB, reckoned from the "s" build, not built | slower documents |
| The two iWork templates out of their ZIP packages | -11 KB | a container of our own for it |
| `Read::read_to_end` through one reader; EBML elements and WebP's header bits by call | under -10 KB each | not worth the code |
| MPEG-TS start codes searched a word at a time | 0 | 7% faster in the binary, 5% slower in the small module |
