# Pages -> plain text

**Latest** (2026-12-08, timed on Linux with the harness pinning its commands and writing new files: pages -> text 75.1 MB/s of input on the styled shape and 85.8 on prose, at 38.5 and 25.4 MB peak; throughput and memory PASS on both shapes)

## Purpose

A Pages document as plain text through the Markdown event projection and
the text writer: the "just give me the text" ask, and the least work any
document path can do. If this path cannot meet the goals, no document path
can.

## Reference

No tool in any language reads the modern Pages (IWA) format, so the Pages
*reader* has no peer and the reference is the shared goal (`pages-json.md`). The
text *writer* is the same one measured against a `pulldown-cmark` text dump in
`markdown-text.md`. Implemented in `bench/src/pairs/pages_text.rs`.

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

**Commands.** `bench/run.sh pages-text` runs, per shape:

- ours: `sublime -q convert styled.pages out-styled.txt --to text`

The harness module (`bench/src/pairs/pages_text.rs`) exposes `ours` for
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
- The text writer is a few milliseconds; this pair is the clearest
  measure of the document model's own cost.

## Results

### 2026-12-08, timed: the harness pins its commands and writes new files; the tree keeps its stream and the body is read in one scan

commit: 6f882e9 (branch `perf/pages-prose`, on `bench/integration-1.1.3` at 8336480)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> text, styled (2.5 MB): throughput (MB/s of input) | 75.1 | goal: 50 | PASS |
| pages -> text, styled: peak memory (MB) | 38.5 | goal: <= 64.0 | PASS |
| pages -> text, prose (1.5 MB): throughput (MB/s of input) | 85.8 | goal: 50 | PASS |
| pages -> text, prose: peak memory (MB) | 25.4 | goal: <= 64.0 | PASS |
| [extra] pages -> text, styled: instructions in user space (millions) | 406.9 | integration: 537.7; 1.1.2: 1,014.1 | n/a |
| [extra] pages -> text, prose: instructions in user space (millions) | 164.6 | integration: 229.2; 1.1.2: 578.1 | n/a |

Timed, and the first block of this pair that can be: load average 3 on
24 threads (other work compiling), nine runs a command, each pinned to
one performance core and writing a new file. Two things in the harness,
not in the converter, had made the rows of this pair unreadable, and
both are fixed in `bench/run.sh` and the Pages pair scripts as of this
block:

- **The scheduler.** The machine's processor has two kinds of core, and
  a process that lives 15 to 40 ms lands on either and moves between
  them. One binary (the integration branch's) ran this pair's prose row
  five times in a row at 51.0, 53.7, 35.3, 36.5, and 47.0 MB/s; pinned
  to a performance core it gave 71.4, 69.7, 70.8, and 71.7, and to an
  efficiency core 45.4 and 43.1. A median of three does not absorb that.
  This is why the row "did not move" between 1.1.2 (36.8) and a binary
  that retires 60% fewer instructions (36.7): the second was a slow draw.
- **Replacing the output.** The pair wrote `prose.txt` over the last
  run's. The harness removes an output named `out-*` before each run,
  because a rename into place over an existing file costs a writeback on
  btrfs and ext4, but it looked only at the command's last word, and
  these commands end in `--to text`. Replacing costs 2.7 ms of a 14 ms
  conversion here and 7 to 14 ms where the output is 17 to 34 MB
  (`pages-json`). The harness now looks at every word, and the Pages
  pairs name their outputs `out-*`.

The same harness on the integration branch's binary (before the changes
below): styled 58.6 MB/s, prose 70.6 MB/s. What changed in the converter, all with the same
output byte for byte (28 Pages fixtures and both shapes to eight
formats): the object tree keeps the stream's decompressed buffer as its
own bytes and no longer copies the text out of it (a fifth fewer page
faults); a ZIP entry's CRC-32 parts are joined with polynomial products
where matrices were squared (a tenth of this row's processor time,
mispredicted branches); a paragraph is scanned once for its end, whether
it is ASCII, and whether it holds a tab; the body's blocks are read into
a vector sized for them and moved to their sections once; a paragraph's
section is found by walking the tables; style lookups try the last few
objects before hashing; Snappy writes by position into a buffer sized
once. A third of what is left of the wall clock is the kernel (page
faults for the 25 and 38 MB the model takes, the read, the write), which
instructions do not show.

### 2026-12-08, attribute tables read in a straight line, a paragraph scanned once, streams decompressed once

commit: the head of `perf/pages-documents` (on f35980c, 1.1.2)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus (i7-13700K)

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> text, styled (2.5 MB): peak memory (MB) | 40.5 | goal: <= 64.0 | PASS |
| pages -> text, prose (1.5 MB): peak memory (MB) | 25.1 | goal: <= 64.0 | PASS |
| [extra] pages -> text, styled: instructions in user space (millions) | 549.7 | 1.1.2: 1,014.1 | n/a |
| [extra] pages -> text, prose: instructions in user space (millions) | 236.3 | 1.1.2: 578.1 | n/a |

Not timed. The machine was building for other work throughout (load
average 18 to 34 on 24 threads), so this block records what load does
not move: the instructions the whole process retires in user space (a
`perf_event_open` counter, the process pinned to one performance core;
repeated runs agree to four digits) and peak memory. The throughput
rows are owed a run of `bench/run.sh` on a quiet machine. The 1.1.2
binary measured 38.3 and 36.8 MB/s here at low load; if wall clock
followed instructions that would be 71 and 90, and it will not
quite, because process start, file I/O, and page faults do not shrink
with them (runs of the two binaries in turn, under that load, had this
one at 1.4 to 1.9 times 1.1.2's speed). The output is 1.1.2's byte for
byte on both shapes. Where the instructions went: the
projection's hidden-text test and bare-address scan (15% of the styled
shape, 28% of prose), the attribute tables' three nested field readers
(10% and 5%), a paragraph scanned again for every run and its UTF-16
length counted twice (14% and 22%), and every stream decompressed twice
(7% and 5%).

### 2026-10-21, the `v1-wrapup` branch, the 1.0.0 release run

commit: ec68950
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> text, styled (1.4 MB): throughput (MB/s of input) | 29.3 | goal: 50 | FAIL |
| pages -> text, styled: peak memory (MB) | 29.9 | goal: <= 64.0 | PASS |
| pages -> text, prose (1.5 MB): throughput (MB/s of input) | 28.0 | goal: 50 | FAIL |
| pages -> text, prose: peak memory (MB) | 43.4 | goal: <= 64.0 | PASS |

The machine was in use during this run (load average 7 to 12 on 10
cores: a browser, a VPN client, a remote-desktop host), so the
wall-clock rows are noisier than they would be on an idle machine. This
block is from the M1 Max laptop and the previous one from the Linux
bench machine, and the styled package the generator makes is now
1.4 MB where it was 2.5 MB, so the styled rows are not a like-for-like
comparison. The standing is unchanged: throughput still FAILS on both
shapes (29.3 and 28.0 MB/s against 50) and memory still passes (29.9
and 43.4 MB against 64).

### 2026-09-24, reader cursors and one arena copy

commit: 1ed4458
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Reader round: the attribute tables are read with forward cursors instead of a binary search per run (six per run before), a storage's text is copied into the arena once and runs point into it by offset, paragraphs that are ASCII are split by byte scan, and the Markdown projection caches each style's resolved chain and reuses its scratch. Dense-shape document build 38 -> 25 ms in-process.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> text, styled (2.5 MB): throughput (MB/s of input) | 40.1 | goal: 50 | FAIL |
| pages -> text, styled: peak memory (MB) | 45.3 | goal: <= 64.0 | PASS |
| pages -> text, prose (1.5 MB): throughput (MB/s of input) | 32.3 | goal: 50 | FAIL |
| pages -> text, prose: peak memory (MB) | 28.1 | goal: <= 64.0 | PASS |

### 2026-09-24, typed decode of the attribute tables

commit: 08c4de5
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Typed decode: on the document paths the twelve attribute tables of a text storage are kept as their encoded bytes in the tree (`Tree::deferred`) and parsed straight into vectors by the reader, twelve bytes an entry instead of three tree entries. Same inputs as the blocks below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> text, styled (2.5 MB): throughput (MB/s of input) | 31.8 | goal: 50 | FAIL |
| pages -> text, styled: peak memory (MB) | 48.2 | goal: <= 64.0 | PASS |
| pages -> text, prose (1.5 MB): throughput (MB/s of input) | 31.1 | goal: 50 | FAIL |
| pages -> text, prose: peak memory (MB) | 34.9 | goal: <= 64.0 | PASS |

### 2026-09-24, reachable decode and fast deflate

commit: b6dfbef
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Phase 3: the document paths decode only the objects reached from the document root (the stylesheet, theme, and view-state hubs are not expanded), the fast deflate level walks one candidate and skips indexing inside long matches, the Word XML drops `w:szCs` and the preserve attribute where nothing needs it, and the paragraph splitter reuses its scratch and no longer recounts UTF-16 units per run. Same inputs as the blocks below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> text, styled (2.5 MB): throughput (MB/s of input) | 27.4 | goal: 50 | FAIL |
| pages -> text, styled: peak memory (MB) | 70.5 | goal: <= 64.0 | FAIL |
| pages -> text, prose (1.5 MB): throughput (MB/s of input) | 29.7 | goal: 50 | FAIL |
| pages -> text, prose: peak memory (MB) | 41.5 | goal: <= 64.0 | PASS |

### 2026-09-24, slim document model

commit: b8c1a66
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Phase 1 of the performance plan: the document model became a text arena with interned properties, links, revisions, and strings (a run is 64 bytes and owns no heap). Same inputs as the block below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> text, styled (2.5 MB): throughput (MB/s of input) | 25.9 | goal: 50 | FAIL |
| pages -> text, styled: peak memory (MB) | 74.8 | goal: <= 64.0 | FAIL |
| pages -> text, prose (1.5 MB): throughput (MB/s of input) | 26.4 | goal: 50 | FAIL |
| pages -> text, prose: peak memory (MB) | 44.7 | goal: <= 64.0 | PASS |

### 2026-09-24

commit: 8dbe707
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> text, styled (2.5 MB): throughput (MB/s of input) | 15.9 | goal: 50 | FAIL |
| pages -> text, styled: peak memory (MB) | 142.3 | goal: <= 64.0 | FAIL |
| pages -> text, prose (1.5 MB): throughput (MB/s of input) | 19.3 | goal: 50 | FAIL |
| pages -> text, prose: peak memory (MB) | 64.5 | goal: <= 64.0 | FAIL |

## Conclusions

- 2026-12-08: both rows pass, at 75.1 and 85.8 MB/s against 50 (the 1.1.2
  binary, pinned to the same core and writing new files, converts them
  at 40.6 and 44.6 without the harness's own two milliseconds). The rows had failed for the binary before this one too,
  and that was the harness: an unpinned 15 ms process on a processor
  with two kinds of core, and an output that replaced the last run's
  (the block of this date). What is left is a third kernel (page faults
  for the model's memory, file I/O) and two thirds the reader; the
  model's size (a run is 56 bytes, a paragraph 80) is the next lever,
  and it belongs to every document format.
- 2026-12-08: the cheap levers were not spent (the bullets below are
  the standing before this date). Reading a Pages
  document takes 44 to 46% fewer instructions on the styled shape and
  55 to 59% fewer on prose, in five small changes (the block of that
  date), and peak memory is 40 and 26 MB.
  The throughput rows have not been timed since; by instructions both
  shapes project past the goal, and a run on a quiet machine decides.
- Standing: memory passes on both shapes (45 and 28 MB against 64);
  throughput fails on both (40 and 32 MB/s against 50), a fifth to a
  third short. A real resume converts in 3 ms at 4.5 MB.
- The cheap levers are spent. After cursors, one arena copy, the ASCII
  fast path, cached style chains, 16-byte spans, and a bulk-copy Snappy
  decoder, the dense shape's wall clock is 58 ms against a 50 ms line and
  splits into package decode 10 ms (7.5 of it Snappy), document build
  25 ms, the text writer 11 ms, and about 10 ms of process start, file
  I/O, and first-touch page faults; the last round of micro-changes moved
  none of them.
- What would close the gap is structural, not tuning: a Snappy decoder
  inner loop at 1.5 GB/s instead of 1 (about 3 ms), a document built
  without per-paragraph vectors (fewer pages touched, cheaper drop), and
  ultimately a text path that streams from the storage tables without
  building the model, which trades the hub architecture for the last
  10 ms and is not worth it for this shape. Recorded under Spikes in
  `STATE.md`; the goal stands as a target, met on any real document.
