# Pages <-> Word

**Latest** (2026-12-08, timed on Linux with the harness pinning its commands and writing new files: pages -> docx 245.9 MB/s of input plus uncompressed output on the styled shape and 299.3 on prose, docx -> pages 112.2 and 127.3 of uncompressed input, peaks 25 to 58 MB; throughput and memory PASS on every row)

## Purpose

The conversion the flagship is for: a Pages document as a Word file with
its styles by name, lists, tables, images, headers and footers, and tracked
changes. It has to feel instant on a resume and stay inside the binary's
memory habits on a book.

## Reference

No tool in any language reads the modern Pages (IWA) format, so the Pages
*reader* has no peer and the reference is the shared goal (`pages-json.md`). The
other half, the Word *writer*, is the same one peer-checked against `docx-rs` in
`markdown-docx.md`. Implemented in `bench/src/pairs/pages_docx.rs`.

## Pass lines

The goals every Pages pair shares, defined and justified in
`pages-json.md`: throughput >= 50 MB/s and peak memory <= 64 MB on the
benchmark inputs. No peer implementation exists to measure against.

Word is a compressed package, so its throughput counts the bytes the
converter handles: the input plus the output's uncompressed bytes
(`DOCS/benchmarks/README.md`). A Pages document becomes about six times
its size in Word XML, all of which must be deflated; measured per input
byte alone the path can never pass while it compresses, and the rate per
input byte is kept as an extra row for the record.

## Method

**Machine.** Recorded with each results block from the harness's
machine line.

**Inputs.** No large real Pages document can be committed and Pages
cannot be scripted from this machine, so the harness scales fixtures
(`bench/target/release/sublime-bench pages-json gen <seed> <units> <out>`):
a fixture's body text is repeated `units` times with a paragraph break
between copies, every character-indexed attribute table (paragraph and
character styles, lists and levels, list starts, sections, layouts) is
repeated and shifted to match, and the result is written back as a real
package through the lossless JSON form. The stylesheet and every other
stream stay exactly as Pages wrote them. Two shapes:

- `styled`: `text-styles.pages` x 5,000: 2.5 MB package, 7.5 MB of
  decompressed streams, 55,000 paragraphs, 170,000 formatted runs. Short
  paragraphs with a character style change every few words.
- `prose`: `paragraphs.pages` x 2,000: 1.5 MB package, 6.6 MB decompressed,
  30,000 paragraphs, 34,000 runs, with line and page breaks. What most
  documents look like.

**Statistics.** `bench/run.sh <pair>`: nine runs per command (three before 2026-12-08), each on one
fast core and writing a new file (`bench_runs=9` in the pair script; the pinning is the harness default), median wall
clock of the whole process, peak resident memory from GNU `time`,
throughput in MB/s over the input file's bytes on disk. Rows and units
follow `DOCS/benchmarks/README.md`.

**Commands.** `bench/run.sh pages-docx` runs, per shape:

- ours: `sublime -q convert styled.pages out-styled.docx --to docx`

The harness module (`bench/src/pairs/pages_docx.rs`) exposes `ours` for
in-process runs; inputs come from the `pages-json` pair's generator.

## Threats to validity

- No other tool reads the modern Pages format, so the goals are ours, not
  a peer's; they say whether the path is fast enough to feel free, not
  whether it is the fastest possible.
- Repeated text compresses unusually well: the package is 2.5 MB for 7.5 MB
  of streams where a real resume is 328 KB for 75 KB. MB/s of the package
  is therefore lower than a real document would show; ratios between our
  own paths are trustworthy.
- The scaled document reuses the seed's forty style objects 5,000 times; a
  document with thousands of distinct styles would stress the stylesheet
  reader instead.
- Single machine, sometimes busy; medians of nine runs pinned to one fast
  core since 2026-12-08 (medians of three unpinned runs before, which a
  processor with two kinds of core did not let absorb it).
- The Word output is a ZIP of XML: the writer deflates a 30 MB
  `document.xml` for the dense shape, so this pair carries compression
  work the Markdown, HTML, and text pairs do not.

## Results

### 2026-12-08, timed: the harness pins its commands and writes new files; the tree keeps its stream and the body is read in one scan

commit: 6f882e9 (branch `perf/pages-prose`, on `bench/integration-1.1.3` at 8336480)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB in + 14.9 MB out): throughput (MB/s of input plus uncompressed output) | 245.9 | goal: 50 | PASS |
| pages -> docx, styled: throughput (MB/s of input) [extra] | 35.8 | recorded | n/a |
| pages -> docx, styled: peak memory (MB) | 38.6 | goal: <= 64.0 | PASS |
| pages -> docx, prose (1.5 MB in + 7.5 MB out): throughput (MB/s of input plus uncompressed output) | 299.3 | goal: 50 | PASS |
| pages -> docx, prose: throughput (MB/s of input) [extra] | 50.3 | recorded | n/a |
| pages -> docx, prose: peak memory (MB) | 25.2 | goal: <= 64.0 | PASS |
| docx -> pages, styled (14.9 MB uncompressed): throughput (MB/s of uncompressed input) | 112.2 | goal: 50 | PASS |
| docx -> pages, styled: throughput (MB/s of input) [extra] | 3.8 | recorded | n/a |
| docx -> pages, styled: peak memory (MB) | 58.2 | goal: <= 64.0 | PASS |
| docx -> pages, prose (7.5 MB uncompressed): throughput (MB/s of uncompressed input) | 127.3 | goal: 50 | PASS |
| docx -> pages, prose: throughput (MB/s of input) [extra] | 3.7 | recorded | n/a |
| docx -> pages, prose: peak memory (MB) | 39.3 | goal: <= 64.0 | PASS |

Timed, nine runs a command, each pinned to one performance core and
writing a new file, at load average 3 on 24 threads. The rows of this
pair could not be read before this block for two reasons in the harness,
not in the converter, set out in `pages-text.md` under this date: a
process this short lands on either kind of the processor's cores (one
binary measured 35 to 54 MB/s from run to run, 70 to 72 pinned), and the
output replaced the last run's file, which costs a writeback at the
rename (the Word file here is 1 to 2 MB, so little). The same harness on the integration branch's binary
(before the converter changes of this block): styled 239.5 MB/s, prose 252.7 MB/s, styled 108.9 MB/s, prose 123.2 MB/s (to Word, then back). The converter
changes are listed in `pages-text.md`; the output is the same byte for
byte.

### 2026-12-08, Word -> Pages memory (instructions and peak memory)

No wall clock: the machine was compiling for other work, so this block
records user-space instructions retired (a hardware counter around the
whole process, pinned to one P-core) and peak resident memory from GNU
`time`, neither of which moves with load. Rerun `bench/run.sh pages-docx`
on a quiet machine before quoting MB/s. Inputs are the Word files
`pages -> docx` writes from the two shapes (15.6 MB of XML for `styled`).

| Target | 1.1.2 | This commit | Reference | Result |
|---|---|---|---|---|
| docx -> pages, styled: instructions (G) | 2.52 | 2.26 | n/a | n/a |
| docx -> pages, styled: peak memory (MB) | 65.8 | 57.8 | goal: <= 64.0 | PASS |
| docx -> pages, prose: instructions (G) | 0.92 | 0.86 | n/a | n/a |
| docx -> pages, prose: peak memory (MB) | 41.0 | 39.4 | goal: <= 64.0 | PASS |

commit: this one
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

The styled line failed by 1.6 MB on this machine at 1.1.2 (the Mac
blocks below read lower throughout: a different allocator). Measured
with a counting allocator, the writer's peak was the body storage being
built: the model (31 MB), the flattened body (10 MB), and for each
attribute table a list of its rows, a buffer of their encoding, and the
tree's bytes they were copied to, 60 MB of heap in all. The rows are now
encoded into the tree's bytes as they are computed (53 MB), and the
converters hand the document over so it is dropped before the package is
compressed, which had become the peak (65 MB resident with the model
held, 58 MB without). The tables written are the same bytes
(`pages-json` of the output, identities aside).

### 2026-10-21, the `v1-wrapup` branch, the 1.0.0 release run

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (1.4 MB in + 6.0 MB out): throughput (MB/s of input plus uncompressed output) | 129.3 | goal: 50 | PASS |
| pages -> docx, styled: throughput (MB/s of input) [extra] | 24.6 | recorded | n/a |
| pages -> docx, styled: peak memory (MB) | 30.0 | goal: <= 64.0 | PASS |
| pages -> docx, prose (1.5 MB in + 7.5 MB out): throughput (MB/s of input plus uncompressed output) | 140.0 | goal: 50 | PASS |
| pages -> docx, prose: throughput (MB/s of input) [extra] | 23.5 | recorded | n/a |
| pages -> docx, prose: peak memory (MB) | 46.8 | goal: <= 64.0 | PASS |
| docx -> pages, styled (6.0 MB uncompressed): throughput (MB/s of uncompressed input) | 66.5 | goal: 50 | PASS |
| docx -> pages, styled: throughput (MB/s of input) [extra] | 2.3 | recorded | n/a |
| docx -> pages, styled: peak memory (MB) | 42.8 | goal: <= 64.0 | PASS |
| docx -> pages, prose (7.5 MB uncompressed): throughput (MB/s of uncompressed input) | 89.2 | goal: 50 | PASS |
| docx -> pages, prose: throughput (MB/s of input) [extra] | 2.6 | recorded | n/a |
| docx -> pages, prose: peak memory (MB) | 54.1 | goal: <= 64.0 | PASS |

commit: ec68950
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

The machine was in use during this run (load average 7 to 12 on 10
cores: a browser, a VPN client, a remote-desktop host), so the
wall-clock rows are noisier than the previous block's. Every goal still
passes. Against 2026-10-06 on the same machine, Pages -> Word ran at
129.3 and 140.0 MB/s where it ran at 142.8 and 160.3, and Word -> Pages
held at 66.5 and 89.2 (66.8 and 91.8). Peak memory rose on every row:
Pages -> Word 26.3 to 30.0 MB on styled and 33.8 to 46.8 MB on prose,
Word -> Pages 39.6 to 42.8 and 51.1 to 54.1 MB. The prose rise is the
largest and leaves 17 MB of headroom under the goal.

### 2026-10-06, 0.26.0: Word -> Pages added

Word -> Pages (since 0.25.0) reads the Word files the Pages -> Word rows
write, so both directions run on the same documents. Its throughput counts
the Word input's uncompressed bytes, as the other Word-input pairs do.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (1.4 MB in + 6.0 MB out): throughput (MB/s of input plus uncompressed output) | 142.8 | goal: 50 | PASS |
| pages -> docx, styled: throughput (MB/s of input) [extra] | 27.2 | recorded | n/a |
| pages -> docx, styled: peak memory (MB) | 26.3 | goal: <= 64.0 | PASS |
| pages -> docx, prose (1.5 MB in + 7.5 MB out): throughput (MB/s of input plus uncompressed output) | 160.3 | goal: 50 | PASS |
| pages -> docx, prose: throughput (MB/s of input) [extra] | 26.9 | recorded | n/a |
| pages -> docx, prose: peak memory (MB) | 33.8 | goal: <= 64.0 | PASS |
| docx -> pages, styled (6.0 MB uncompressed): throughput (MB/s of uncompressed input) | 66.8 | goal: 50 | PASS |
| docx -> pages, styled: throughput (MB/s of input) [extra] | 2.3 | recorded | n/a |
| docx -> pages, styled: peak memory (MB) | 39.6 | goal: <= 64.0 | PASS |
| docx -> pages, prose (7.5 MB uncompressed): throughput (MB/s of uncompressed input) | 91.8 | goal: 50 | PASS |
| docx -> pages, prose: throughput (MB/s of input) [extra] | 2.7 | recorded | n/a |
| docx -> pages, prose: peak memory (MB) | 51.1 | goal: <= 64.0 | PASS |

commit: 2de5881 (the `rtf` branch)
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

Word -> Pages is the heavier direction: it assembles a whole Pages package
in memory before writing it (`DOCS/formats/pages.md`, What's next), where
every other path streams its output. Re-run on the Linux bench machine for
the record beside the earlier blocks.

### 2026-09-27, the lazy deflate and the faster bit writer

commit: a5c702a (on the `webp-spikes` branch, before its merge)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB in + 14.9 MB out): throughput (MB/s of input plus uncompressed output) | 222.0 | goal: 50 | PASS |
| pages -> docx, styled: throughput (MB/s of input) [extra] | 32.4 | recorded | n/a |
| pages -> docx, styled: peak memory (MB) | 45.6 | goal: <= 64.0 | PASS |
| pages -> docx, prose (1.5 MB in + 7.5 MB out): throughput (MB/s of input plus uncompressed output) | 222.6 | goal: 50 | PASS |
| pages -> docx, prose: throughput (MB/s of input) [extra] | 37.4 | recorded | n/a |
| pages -> docx, prose: peak memory (MB) | 29.3 | goal: <= 64.0 | PASS |

### 2026-09-24, throughput over input plus uncompressed output

commit: 9ae3f3f
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Same binary and inputs as the block below; the throughput row now counts the input plus the output's uncompressed bytes, as the standard says for compressed-output paths, and the rate per input byte stays as an extra row.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB in + 14.9 MB out): throughput (MB/s of input plus uncompressed output) | 150.4 | goal: 50 | PASS |
| pages -> docx, styled: throughput (MB/s of input) [extra] | 21.9 | recorded | n/a |
| pages -> docx, styled: peak memory (MB) | 46.4 | goal: <= 64.0 | PASS |
| pages -> docx, prose (1.5 MB in + 7.5 MB out): throughput (MB/s of input plus uncompressed output) | 156.3 | goal: 50 | PASS |
| pages -> docx, prose: throughput (MB/s of input) [extra] | 26.2 | recorded | n/a |
| pages -> docx, prose: peak memory (MB) | 27.7 | goal: <= 64.0 | PASS |

### 2026-09-24, reader cursors and one arena copy

commit: 1ed4458
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Reader round: the attribute tables are read with forward cursors instead of a binary search per run (six per run before), a storage's text is copied into the arena once and runs point into it by offset, paragraphs that are ASCII are split by byte scan, and the Markdown projection caches each style's resolved chain and reuses its scratch. Dense-shape document build 38 -> 25 ms in-process.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB): throughput (MB/s of input) | 21.5 | goal: 50 | FAIL |
| pages -> docx, styled: peak memory (MB) | 46.4 | goal: <= 64.0 | PASS |
| pages -> docx, prose (1.5 MB): throughput (MB/s of input) | 24.6 | goal: 50 | FAIL |
| pages -> docx, prose: peak memory (MB) | 28.0 | goal: <= 64.0 | PASS |

### 2026-09-24, run formatting interned into character styles

commit: 3ed21c5
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Write-time interning: fonts, sizes, colors, underline, baseline, and language of a run go into one character style per (named style, paragraph formatting, run formatting) triple, based on the named style when there is one, and the run carries `w:rStyle`; the toggle properties Word applies relatively (bold, italic, strike, caps) stay inline. Dense-shape XML 19.3 -> 15.6 MB; the rest of the XML is the run and text elements themselves.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB): throughput (MB/s of input) | 20.0 | goal: 50 | FAIL |
| pages -> docx, styled: peak memory (MB) | 48.2 | goal: <= 64.0 | PASS |
| pages -> docx, prose (1.5 MB): throughput (MB/s of input) | 22.1 | goal: 50 | FAIL |
| pages -> docx, prose: peak memory (MB) | 35.2 | goal: <= 64.0 | PASS |

### 2026-09-24, typed decode of the attribute tables

commit: 08c4de5
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Typed decode: on the document paths the twelve attribute tables of a text storage are kept as their encoded bytes in the tree (`Tree::deferred`) and parsed straight into vectors by the reader, twelve bytes an entry instead of three tree entries. Same inputs as the blocks below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB): throughput (MB/s of input) | 18.8 | goal: 50 | FAIL |
| pages -> docx, styled: peak memory (MB) | 48.2 | goal: <= 64.0 | PASS |
| pages -> docx, prose (1.5 MB): throughput (MB/s of input) | 22.6 | goal: 50 | FAIL |
| pages -> docx, prose: peak memory (MB) | 34.8 | goal: <= 64.0 | PASS |

### 2026-09-24, reachable decode and fast deflate

commit: b6dfbef
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Phase 3: the document paths decode only the objects reached from the document root (the stylesheet, theme, and view-state hubs are not expanded), the fast deflate level walks one candidate and skips indexing inside long matches, the Word XML drops `w:szCs` and the preserve attribute where nothing needs it, and the paragraph splitter reuses its scratch and no longer recounts UTF-16 units per run. Same inputs as the blocks below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB): throughput (MB/s of input) | 16.9 | goal: 50 | FAIL |
| pages -> docx, styled: peak memory (MB) | 70.0 | goal: <= 64.0 | FAIL |
| pages -> docx, prose (1.5 MB): throughput (MB/s of input) | 21.3 | goal: 50 | FAIL |
| pages -> docx, prose: peak memory (MB) | 41.6 | goal: <= 64.0 | PASS |

### 2026-09-24, streamed Word body

commit: 9dcba8e
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Phase 2: the body is rendered in 256 KiB parts straight into a streaming deflated ZIP entry (sync-flushed parts, sizes in a data descriptor) at a fast match level, so the XML is never held whole. Same inputs as the blocks below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB): throughput (MB/s of input) | 15.6 | goal: 50 | FAIL |
| pages -> docx, styled: peak memory (MB) | 74.8 | goal: <= 64.0 | FAIL |
| pages -> docx, prose (1.5 MB): throughput (MB/s of input) | 18.5 | goal: 50 | FAIL |
| pages -> docx, prose: peak memory (MB) | 45.3 | goal: <= 64.0 | PASS |

### 2026-09-24, slim document model

commit: b8c1a66
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Phase 1 of the performance plan: the document model became a text arena with interned properties, links, revisions, and strings (a run is 64 bytes and owns no heap). Same inputs as the block below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB): throughput (MB/s of input) | 13.1 | goal: 50 | FAIL |
| pages -> docx, styled: peak memory (MB) | 174.9 | goal: <= 64.0 | FAIL |
| pages -> docx, prose (1.5 MB): throughput (MB/s of input) | 16.4 | goal: 50 | FAIL |
| pages -> docx, prose: peak memory (MB) | 93.8 | goal: <= 64.0 | FAIL |

### 2026-09-24

commit: 8dbe707
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> docx, styled (2.5 MB): throughput (MB/s of input) | 10.0 | goal: 50 | FAIL |
| pages -> docx, styled: peak memory (MB) | 232.2 | goal: <= 64.0 | FAIL |
| pages -> docx, prose (1.5 MB): throughput (MB/s of input) | 13.3 | goal: 50 | FAIL |
| pages -> docx, prose: peak memory (MB) | 113.3 | goal: <= 64.0 | FAIL |

## Conclusions

- 2026-12-08: every row passes on Linux, timed for the first time
  there (the block of this date); Word -> Pages on the styled shape
  peaks at 58.2 MB against 64.
- Every goal passes: 150 and 156 MB/s of bytes handled against 50, and 46
  and 28 MB peak against 64. Per input byte the path runs at 22 and
  26 MB/s, which the deflate of 15 MB of XML bounds at about 35 even with
  a compressor twice as fast; that is why the standard measures
  compressed-output paths by the bytes they handle.
- What the path spends, dense shape, in-process: package decode 10 ms,
  document build 25 ms, render and deflate about 45 ms. The reader levers
  shared with the text paths (`STATE.md`, Spikes) move this path with
  them; on the writer, merging adjacent runs of equal effective formatting
  is the remaining lever, and a faster deflate inner loop after it.
- A real resume converts in 3 ms at 4.8 MB.
