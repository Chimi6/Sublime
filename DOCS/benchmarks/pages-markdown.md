# Pages -> Markdown

**Latest** (2026-12-08, timed on Linux with the harness pinning its commands and writing new files: pages -> markdown 71.0 MB/s of input on the styled shape and 78.2 on prose, at 38.6 and 25.2 MB peak; throughput and memory PASS on both shapes)

## Purpose

A Pages document projected into the Markdown event stream and written
as Markdown: headings, lists, formatting, links, images, tables, footnotes.
It is the path into every Markdown workflow, and the projection also feeds
the HTML and text pairs.

## Reference

No tool in any language reads the modern Pages (IWA) format, so the Pages
*reader* has no peer and the reference is the shared goal (`pages-json.md`). The
Markdown *writer* is the same one peer-checked in `markdown-json.md`.
Implemented in `bench/src/pairs/pages_markdown.rs`.

## Pass lines

The goals every Pages pair shares, defined and justified in
`pages-json.md`: throughput >= 50 MB/s of input and peak memory <= 64 MB on
the benchmark inputs. No peer implementation exists to measure against.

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

**Commands.** `bench/run.sh pages-markdown` runs, per shape:

- ours: `sublime -q convert styled.pages out-styled.md --to markdown`

The harness module (`bench/src/pairs/pages_markdown.rs`) exposes `ours` for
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
- The Markdown writer is a small part of the cost (22 ms of 170 ms on
  `styled` in-process); this pair measures the document model and the
  package decode more than the writer.

## Results

### 2026-12-08, timed: the harness pins its commands and writes new files; the tree keeps its stream and the body is read in one scan

commit: 6f882e9 (branch `perf/pages-prose`, on `bench/integration-1.1.3` at 8336480)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> markdown, styled (2.5 MB): throughput (MB/s of input) | 71.0 | goal: 50 | PASS |
| pages -> markdown, styled: peak memory (MB) | 38.6 | goal: <= 64.0 | PASS |
| pages -> markdown, prose (1.5 MB): throughput (MB/s of input) | 78.2 | goal: 50 | PASS |
| pages -> markdown, prose: peak memory (MB) | 25.2 | goal: <= 64.0 | PASS |
| [extra] pages -> markdown, styled: instructions in user space (millions) | 455.8 | integration: 586.5; 1.1.2: 1,062.0 | n/a |
| [extra] pages -> markdown, prose: instructions in user space (millions) | 204.7 | integration: 269.4; 1.1.2: 617.9 | n/a |

Timed, nine runs a command, each pinned to one performance core and
writing a new file, at load average 3 on 24 threads. The rows of this
pair could not be read before this block for two reasons in the harness,
not in the converter, set out in `pages-text.md` under this date: a
process this short lands on either kind of the processor's cores (one
binary measured 35 to 54 MB/s from run to run, 70 to 72 pinned), and the
output replaced the last run's file, which costs a writeback at the
rename (about 3 ms of 17 to 35 here). The same harness on the integration branch's binary
(before the converter changes of this block): styled 57.3 MB/s, prose 61.8 MB/s. The converter
changes are listed in `pages-text.md`; the output is the same byte for
byte.

### 2026-12-08, attribute tables read in a straight line, a paragraph scanned once, streams decompressed once

commit: the head of `perf/pages-documents` (on f35980c, 1.1.2)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus (i7-13700K)

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> markdown, styled (2.5 MB): peak memory (MB) | 40.3 | goal: <= 64.0 | PASS |
| pages -> markdown, prose (1.5 MB): peak memory (MB) | 25.6 | goal: <= 64.0 | PASS |
| [extra] pages -> markdown, styled: instructions in user space (millions) | 597.6 | 1.1.2: 1,068.9 | n/a |
| [extra] pages -> markdown, prose: instructions in user space (millions) | 276.2 | 1.1.2: 618.0 | n/a |

Not timed. The machine was building for other work throughout (load
average 18 to 34 on 24 threads), so this block records what load does
not move: the instructions the whole process retires in user space (a
`perf_event_open` counter, the process pinned to one performance core;
repeated runs agree to four digits) and peak memory. The throughput
rows are owed a run of `bench/run.sh` on a quiet machine. The 1.1.2
binary measured 36.6 and 35.4 MB/s here at low load; if wall clock
followed instructions that would be 65 and 79, and it will not
quite, because process start, file I/O, and page faults do not shrink
with them (runs of the two binaries in turn, under that load, had this
one at 1.4 to 1.9 times 1.1.2's speed). The output is 1.1.2's byte for
byte on both shapes. Where the instructions went is in `pages-text.md`'s block of this date.

### 2026-10-21, the `v1-wrapup` branch, the 1.0.0 release run

commit: ec68950
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> markdown, styled (1.4 MB): throughput (MB/s of input) | 31.5 | goal: 50 | FAIL |
| pages -> markdown, styled: peak memory (MB) | 26.2 | goal: <= 64.0 | PASS |
| pages -> markdown, prose (1.5 MB): throughput (MB/s of input) | 26.1 | goal: 50 | FAIL |
| pages -> markdown, prose: peak memory (MB) | 44.2 | goal: <= 64.0 | PASS |

The machine was in use during this run (load average 7 to 12 on 10
cores: a browser, a VPN client, a remote-desktop host), so the
wall-clock rows are noisier than they would be on an idle machine. This
block is from the M1 Max laptop and the previous one from the Linux
bench machine, and the styled package the generator makes is now
1.4 MB where it was 2.5 MB, so the styled rows are not a like-for-like
comparison. The standing is unchanged: throughput still FAILS on both
shapes (31.5 and 26.1 MB/s against 50) and memory still passes (26.2
and 44.2 MB against 64).

### 2026-09-24, reader cursors and one arena copy

commit: 1ed4458
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Reader round: the attribute tables are read with forward cursors instead of a binary search per run (six per run before), a storage's text is copied into the arena once and runs point into it by offset, paragraphs that are ASCII are split by byte scan, and the Markdown projection caches each style's resolved chain and reuses its scratch. Dense-shape document build 38 -> 25 ms in-process.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> markdown, styled (2.5 MB): throughput (MB/s of input) | 38.7 | goal: 50 | FAIL |
| pages -> markdown, styled: peak memory (MB) | 45.4 | goal: <= 64.0 | PASS |
| pages -> markdown, prose (1.5 MB): throughput (MB/s of input) | 33.4 | goal: 50 | FAIL |
| pages -> markdown, prose: peak memory (MB) | 27.9 | goal: <= 64.0 | PASS |

### 2026-09-24, typed decode of the attribute tables

commit: 08c4de5
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Typed decode: on the document paths the twelve attribute tables of a text storage are kept as their encoded bytes in the tree (`Tree::deferred`) and parsed straight into vectors by the reader, twelve bytes an entry instead of three tree entries. Same inputs as the blocks below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> markdown, styled (2.5 MB): throughput (MB/s of input) | 29.3 | goal: 50 | FAIL |
| pages -> markdown, styled: peak memory (MB) | 48.3 | goal: <= 64.0 | PASS |
| pages -> markdown, prose (1.5 MB): throughput (MB/s of input) | 29.2 | goal: 50 | FAIL |
| pages -> markdown, prose: peak memory (MB) | 35.0 | goal: <= 64.0 | PASS |

### 2026-09-24, reachable decode and fast deflate

commit: b6dfbef
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Phase 3: the document paths decode only the objects reached from the document root (the stylesheet, theme, and view-state hubs are not expanded), the fast deflate level walks one candidate and skips indexing inside long matches, the Word XML drops `w:szCs` and the preserve attribute where nothing needs it, and the paragraph splitter reuses its scratch and no longer recounts UTF-16 units per run. Same inputs as the blocks below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> markdown, styled (2.5 MB): throughput (MB/s of input) | 26.3 | goal: 50 | FAIL |
| pages -> markdown, styled: peak memory (MB) | 70.0 | goal: <= 64.0 | FAIL |
| pages -> markdown, prose (1.5 MB): throughput (MB/s of input) | 25.1 | goal: 50 | FAIL |
| pages -> markdown, prose: peak memory (MB) | 41.6 | goal: <= 64.0 | PASS |

### 2026-09-24, slim document model

commit: b8c1a66
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Phase 1 of the performance plan: the document model became a text arena with interned properties, links, revisions, and strings (a run is 64 bytes and owns no heap). Same inputs as the block below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> markdown, styled (2.5 MB): throughput (MB/s of input) | 24.9 | goal: 50 | FAIL |
| pages -> markdown, styled: peak memory (MB) | 75.0 | goal: <= 64.0 | FAIL |
| pages -> markdown, prose (1.5 MB): throughput (MB/s of input) | 22.1 | goal: 50 | FAIL |
| pages -> markdown, prose: peak memory (MB) | 45.1 | goal: <= 64.0 | PASS |

### 2026-09-24

commit: 8dbe707
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> markdown, styled (2.5 MB): throughput (MB/s of input) | 15.3 | goal: 50 | FAIL |
| pages -> markdown, styled: peak memory (MB) | 142.0 | goal: <= 64.0 | FAIL |
| pages -> markdown, prose (1.5 MB): throughput (MB/s of input) | 18.1 | goal: 50 | FAIL |
| pages -> markdown, prose: peak memory (MB) | 64.8 | goal: <= 64.0 | FAIL |

## Conclusions

- 2026-12-08: both rows pass, at 71.0 and 78.2 MB/s against 50. The rows
  could not be read before: see the block of this date and
  `pages-text.md`. This is the slowest of the text paths by the Markdown
  writer's escaping, which looks at prose a byte at a time.
- 2026-12-08: the cheap levers were not spent (the bullets below are
  the standing before this date). Reading a Pages
  document takes 44 to 46% fewer instructions on the styled shape and
  55 to 59% fewer on prose, in five small changes (the block of that
  date), and peak memory is 40 and 26 MB.
  The throughput rows have not been timed since; by instructions both
  shapes project past the goal, and a run on a quiet machine decides.
- Standing: memory passes on both shapes (45 and 28 MB against 64);
  throughput fails on both (39 and 33 MB/s against 50), a fifth to a
  third short. A real resume converts in 3 ms at 4.5 MB.
- The cheap levers are spent. After cursors, one arena copy, the ASCII
  fast path, cached style chains, 16-byte spans, and a bulk-copy Snappy
  decoder, the dense shape's wall clock is 58 ms against a 50 ms line and
  splits into package decode 10 ms (7.5 of it Snappy), document build
  25 ms, the Markdown writer 11 ms, and about 10 ms of process start, file
  I/O, and first-touch page faults; the last round of micro-changes moved
  none of them.
- What would close the gap is structural, not tuning: a Snappy decoder
  inner loop at 1.5 GB/s instead of 1 (about 3 ms), a document built
  without per-paragraph vectors (fewer pages touched, cheaper drop), and
  ultimately a text path that streams from the storage tables without
  building the model, which trades the hub architecture for the last
  10 ms and is not worth it for this shape. Recorded under Spikes in
  `STATE.md`; the goal stands as a target, met on any real document.
