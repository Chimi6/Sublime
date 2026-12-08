# Pages <-> pages-json

**Latest** (2026-12-08, timed on Linux with the harness pinning its commands and writing new files: pages -> pages-json 83.7 MB/s of package bytes on the styled shape and 83.9 on prose, at 22.7 and 21.0 MB peak, and back at 347.9 and 365.1; throughput and memory PASS on every row)

## Purpose

The lossless layer under every Pages path: the package read into
schema-named object trees and written as JSON, and the JSON rebuilt into a
byte-identical package. Every document conversion pays the forward decode,
so its speed is the floor of the flagship; the round trip is the
correctness oracle for the format (`tests/pages_fixtures.rs`).

## Reference

No tool in any language reads the modern Pages (IWA) format — pandoc,
LibreOffice, and macOS `textutil` all decline it — so there is no peer for
either direction, in Rust or out of it. The reference is a stated goal — >= 50
MB/s of input and <= 64 MB peak memory — defined and justified in the Pass lines
below and shared by every Pages pair. Implemented in
`bench/src/pairs/pages_json.rs`.

## Pass lines

No other tool reads the modern Pages format, so there is no peer to
measure against. Every Pages pair uses the same two goals instead, chosen
so a document feels instant and the binary keeps its memory habits:

| Target | Goal |
|---|---|
| Throughput, every direction and shape | >= 50 MB/s of input, or, for a path whose output is a compressed package (Word), of input plus uncompressed output (`README.md`). A real resume (328 KB) at that rate is 7 ms, a 10 MB book 0.2 s. It is a third of what the markup-dense Markdown pair does per byte on uncompressed text, which is the discount a compressed, object-graph format earns |
| Peak memory, every direction and shape | <= 64 MB on these inputs. The object trees of the 2.5 MB package take 44 MB; the goal leaves room for a document model or an output buffer, not for both held whole |

The goals are provisional: when a peer implementation appears, it replaces
them as the reference. A row that misses a goal is a FAIL and a blocker in
`STATE.md`; the two directions of a pair are never judged against each
other.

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

**Commands.** `bench/run.sh pages-json` runs, per shape:

- forward: `sublime -q convert styled.pages out-styled.json --to pages-json` (then renamed `styled.json`)
- back: `sublime -q convert styled.json out-styled-back.pages --from pages-json --to pages`

The harness module (`bench/src/pairs/pages_json.rs`) holds the generator
and `ours` / `ours-back` modes for in-process runs.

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
- The two directions have different inputs (a 2.5 MB package, a 33.7 MB
  JSON file), so their MB/s are not comparable to each other, only to the
  goal. In seconds the forward direction takes 0.08 s and the reverse
  0.10 s on the dense shape.

## Results

### 2026-12-08, timed: the harness pins its commands and writes new files; the tree keeps its stream and the body is read in one scan

commit: 6f882e9 (branch `perf/pages-prose`, on `bench/integration-1.1.3` at 8336480)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> pages-json, styled (2.5 MB): throughput (MB/s of input) | 83.7 | goal: 50 | PASS |
| pages -> pages-json, styled: peak memory (MB) | 22.7 | goal: <= 64.0 | PASS |
| pages-json -> pages, styled (33.8 MB): throughput (MB/s of input) | 347.9 | goal: 50 | PASS |
| pages-json -> pages, styled: peak memory (MB) | 48.0 | goal: <= 64.0 | PASS |
| pages -> pages-json, prose (1.5 MB): throughput (MB/s of input) | 83.9 | goal: 50 | PASS |
| pages -> pages-json, prose: peak memory (MB) | 21.0 | goal: <= 64.0 | PASS |
| pages-json -> pages, prose (16.1 MB): throughput (MB/s of input) | 365.1 | goal: 50 | PASS |
| pages-json -> pages, prose: peak memory (MB) | 28.2 | goal: <= 64.0 | PASS |
| [extra] pages -> pages-json, styled: instructions in user space (millions) | 414.0 | integration: 438.5; 1.1.2: 1,016.5 | n/a |
| [extra] pages -> pages-json, prose: instructions in user space (millions) | 218.2 | integration: 225.4; 1.1.2: 410.8 | n/a |

Timed, nine runs a command, each pinned to one performance core and
writing a new file, at load average 3 on 24 threads. The rows of this
pair could not be read before this block for two reasons in the harness,
not in the converter, set out in `pages-text.md` under this date: a
process this short lands on either kind of the processor's cores (one
binary measured 35 to 54 MB/s from run to run, 70 to 72 pinned), and the
output replaced the last run's file, which costs a writeback at the
rename (7 ms of 15 for the prose shape's 17 MB of JSON and 14 of 26 for the styled shape's 34 MB, the largest share of any pair). The same harness on the integration branch's binary
(before the converter changes of this block): styled 75.6 MB/s, prose 73.5 MB/s, styled 322.1 MB/s, prose 328.3 MB/s (forward, then back). The converter
changes are listed in `pages-text.md`; the output is the same byte for
byte.

### 2026-12-08, attribute tables written from their bytes

commit: the head of `perf/pages-documents` (on f35980c, 1.1.2)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus (i7-13700K)

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> pages-json, styled (2.5 MB): peak memory (MB) | 25.7 | goal: <= 64.0 | PASS |
| pages -> pages-json, prose (1.5 MB): peak memory (MB) | 21.6 | goal: <= 64.0 | PASS |
| [extra] pages -> pages-json, styled: instructions in user space (millions) | 447.1 | 1.1.2: 1,016.5 | n/a |
| [extra] pages -> pages-json, prose: instructions in user space (millions) | 232.2 | 1.1.2: 410.8 | n/a |

Not timed. The machine was building for other work throughout (load
average 18 to 34 on 24 threads), so this block records what load does
not move: the instructions the whole process retires in user space (a
`perf_event_open` counter, the process pinned to one performance core;
repeated runs agree to four digits) and peak memory. The throughput
rows are owed a run of `bench/run.sh` on a quiet machine. The 1.1.2
binary measured 35.7 and 34.3 MB/s here at low load; if wall clock
followed instructions that would be 81 and 61, and it will not
quite, because process start, file I/O, and page faults do not shrink
with them (runs of the two binaries in turn, under that load, had this
one at 1.4 to 1.9 times 1.1.2's speed). The output is 1.1.2's byte for
byte on both shapes. Where the instructions went: a text
storage's object attribute tables are 295,000 of the styled shape's
entries and 92,000 of prose's, and each was three tree entries read and
three fields written; they are now left as their bytes
(`Scope::Json`) and written from them. The writer's per-field work
(a `Field` built and compared for each entry, a string for each
number, an escape scan for each key) was 17% and 16% on its own. The
reverse direction is untouched and was not measured.

### 2026-10-21, the `v1-wrapup` branch, the 1.0.0 release run

commit: ec68950
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> pages-json, styled (1.4 MB): throughput (MB/s of input) | 24.4 | goal: 50 | FAIL |
| pages -> pages-json, styled: peak memory (MB) | 27.6 | goal: <= 64.0 | PASS |
| pages-json -> pages, styled (15.1 MB): throughput (MB/s of input) | 145.9 | goal: 50 | PASS |
| pages-json -> pages, styled: peak memory (MB) | 27.8 | goal: <= 64.0 | PASS |
| pages -> pages-json, prose (1.5 MB): throughput (MB/s of input) | 25.9 | goal: 50 | FAIL |
| pages -> pages-json, prose: peak memory (MB) | 35.6 | goal: <= 64.0 | PASS |
| pages-json -> pages, prose (16.1 MB): throughput (MB/s of input) | 238.6 | goal: 50 | PASS |
| pages-json -> pages, prose: peak memory (MB) | 45.2 | goal: <= 64.0 | PASS |

The machine was in use during this run (load average 7 to 12 on 10
cores: a browser, a VPN client, a remote-desktop host), so the
wall-clock rows are noisier than they would be on an idle machine. This
block is from the M1 Max laptop and the previous one from the Linux
bench machine, and the generator's styled shape is now a 1.4 MB package
and 15.1 MB of JSON where it was 2.5 and 33.7 MB, so the styled rows
are not a like-for-like comparison. The standing is unchanged: the
forward direction's throughput still FAILS on both shapes (24.4 and
25.9 MB/s against 50), and the reverse direction and every memory row
pass.

### 2026-09-24, reader cursors and one arena copy

commit: 1ed4458
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Unchanged in substance (the lossless path does not use the document reader); recorded for the date trail.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> pages-json, styled (2.5 MB): throughput (MB/s of input) | 29.7 | goal: 50 | FAIL |
| pages -> pages-json, styled: peak memory (MB) | 47.9 | goal: <= 64.0 | PASS |
| pages-json -> pages, styled (33.7 MB): throughput (MB/s of input) | 312.4 | goal: 50 | PASS |
| pages-json -> pages, styled: peak memory (MB) | 46.0 | goal: <= 64.0 | PASS |
| pages -> pages-json, prose (1.5 MB): throughput (MB/s of input) | 37.5 | goal: 50 | FAIL |
| pages -> pages-json, prose: peak memory (MB) | 27.2 | goal: <= 64.0 | PASS |
| pages-json -> pages, prose (16.1 MB): throughput (MB/s of input) | 285.3 | goal: 50 | PASS |
| pages-json -> pages, prose: peak memory (MB) | 30.3 | goal: <= 64.0 | PASS |

### 2026-09-24, typed decode of the attribute tables

commit: 08c4de5
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Unchanged (the lossless path decodes everything, deferring nothing); recorded for the date trail.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> pages-json, styled (2.5 MB): throughput (MB/s of input) | 29.5 | goal: 50 | FAIL |
| pages -> pages-json, styled: peak memory (MB) | 47.9 | goal: <= 64.0 | PASS |
| pages-json -> pages, styled (33.7 MB): throughput (MB/s of input) | 329.5 | goal: 50 | PASS |
| pages-json -> pages, styled: peak memory (MB) | 46.3 | goal: <= 64.0 | PASS |
| pages -> pages-json, prose (1.5 MB): throughput (MB/s of input) | 39.5 | goal: 50 | FAIL |
| pages -> pages-json, prose: peak memory (MB) | 27.6 | goal: <= 64.0 | PASS |
| pages-json -> pages, prose (16.1 MB): throughput (MB/s of input) | 285.3 | goal: 50 | PASS |
| pages-json -> pages, prose: peak memory (MB) | 30.8 | goal: <= 64.0 | PASS |

### 2026-09-24, reachable decode and fast deflate

commit: b6dfbef
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Unchanged by phase 3 (the lossless path still decodes everything); recorded for the date trail.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> pages-json, styled (2.5 MB): throughput (MB/s of input) | 28.5 | goal: 50 | FAIL |
| pages -> pages-json, styled: peak memory (MB) | 48.6 | goal: <= 64.0 | PASS |
| pages-json -> pages, styled (33.7 MB): throughput (MB/s of input) | 330.0 | goal: 50 | PASS |
| pages-json -> pages, styled: peak memory (MB) | 46.0 | goal: <= 64.0 | PASS |
| pages -> pages-json, prose (1.5 MB): throughput (MB/s of input) | 40.4 | goal: 50 | FAIL |
| pages -> pages-json, prose: peak memory (MB) | 28.1 | goal: <= 64.0 | PASS |
| pages-json -> pages, prose (16.1 MB): throughput (MB/s of input) | 323.8 | goal: 50 | PASS |
| pages-json -> pages, prose: peak memory (MB) | 30.6 | goal: <= 64.0 | PASS |

### 2026-09-24, slim document model

commit: b8c1a66
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

Unchanged by the model work (this pair does not build the model); recorded for the date trail.

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> pages-json, styled (2.5 MB): throughput (MB/s of input) | 26.7 | goal: 50 | FAIL |
| pages -> pages-json, styled: peak memory (MB) | 44.6 | goal: <= 64.0 | PASS |
| pages-json -> pages, styled (33.7 MB): throughput (MB/s of input) | 324.7 | goal: 50 | PASS |
| pages-json -> pages, styled: peak memory (MB) | 45.9 | goal: <= 64.0 | PASS |
| pages -> pages-json, prose (1.5 MB): throughput (MB/s of input) | 33.6 | goal: 50 | FAIL |
| pages -> pages-json, prose: peak memory (MB) | 27.1 | goal: <= 64.0 | PASS |
| pages-json -> pages, prose (16.1 MB): throughput (MB/s of input) | 322.0 | goal: 50 | PASS |
| pages-json -> pages, prose: peak memory (MB) | 30.9 | goal: <= 64.0 | PASS |

### 2026-09-24

commit: 8dbe707
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> pages-json, styled (2.5 MB): throughput (MB/s of input) | 30.0 | goal: 50 | FAIL |
| pages -> pages-json, styled: peak memory (MB) | 44.1 | goal: <= 64.0 | PASS |
| pages-json -> pages, styled (33.7 MB): throughput (MB/s of input) | 325.3 | goal: 50 | PASS |
| pages-json -> pages, styled: peak memory (MB) | 46.1 | goal: <= 64.0 | PASS |
| pages -> pages-json, prose (1.5 MB): throughput (MB/s of input) | 40.6 | goal: 50 | FAIL |
| pages -> pages-json, prose: peak memory (MB) | 27.3 | goal: <= 64.0 | PASS |
| pages-json -> pages, prose (16.1 MB): throughput (MB/s of input) | 338.2 | goal: 50 | PASS |
| pages-json -> pages, prose: peak memory (MB) | 30.9 | goal: <= 64.0 | PASS |

## Conclusions

- 2026-12-08: every row passes; forward at 83.7 and 83.9 MB/s against
  50. Most of what the forward rows had missed by was the harness
  replacing 17 and 34 MB of JSON from the last run (the block of this
  date). What is left forward is writing the attribute tables' JSON
  (a third of the processor time on the styled shape) and the kernel
  taking the output.
- 2026-12-08: the cheap levers were not spent (the bullets below are
  the standing before this date). The forward direction
  takes 56% fewer instructions on the styled shape and 43% fewer on
  prose, at 26 and 22 MB peak: the typed table lever below is in (the
  tables are written from their bytes), with the writer's per-field
  work. What is left is `Tree::decode` of everything else and Snappy.
  The throughput rows have not been timed since; by instructions both
  shapes project past the goal, and a run on a quiet machine decides.
- Failing rows: the forward direction's throughput on both shapes (28 and
  40 MB/s of package bytes against 50). Memory passes everywhere and the
  reverse direction passes with a wide margin (330 MB/s of JSON, the class
  of our JSON tokenizer everywhere else).
- Per decompressed byte the forward direction runs at 84 to 172 MB/s (the
  package is 3x compressed), the class of the markup-dense Markdown parse;
  the goal asks for more because every document path pays this decode
  first.
- Levers, recorded under Spikes in `STATE.md`: the typed decode of the
  attribute tables serves this path too, since a typed table can be
  written as JSON directly (the same key-named entries the tree produces
  today) without ever building the tree entries; behind it, `Tree::decode`
  itself (one entry write per field, the field-slot lookup by number) and
  the JSON writer's per-field work. With the typed table the forward
  direction projects to about 40 MB/s dense and past the goal on prose;
  the last stretch on the dense shape is the tree decode of the rest.
