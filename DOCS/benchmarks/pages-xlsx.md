# Pages -> Excel

**Latest** (2026-12-08, the table-at-a-time route, on a shared machine with 5 to 7 of 24 cores busy: `tables` 70 MB/s at 27 MB peak, `rich` 78 MB/s at 29 MB, `report` 60 MB/s at 39 MB, from 40, 23, and 45 MB/s at 280, 840, and 134 MB for the same packages the commit before. Every line passes both goals in that run; rerun `bench/run.sh pages-xlsx 100000` on a quiet machine before quoting it)

## Purpose

A Pages document's tables into a workbook, a worksheet per table
(`pages -> markdown -> xlsx`, the second hop `markdown-to-xlsx`; since
2026-12-08 the two run as one converter that reads the package a table at
a time and writes the same workbook, `src/converters/pages_to_xlsx.rs`).
One direction: a workbook into Pages is `xlsx -> markdown -> pages` and is
not timed here.

## Reference

No other tool converts Pages to Excel: LibreOffice opens Pages as a text
document and writes no workbook from it, and Pages exports none. The
reference column holds the goals every Pages pair shares (`pages-json.md`):
50 MB/s of input and 64 MB peak.

## Pass lines

At least 50 MB/s of input and at most 64 MB peak. Excel output is
compressed, so the input plus the output's uncompressed bytes is an extra
row (`README.md`).

## Method

**Machine.** Recorded with each results block from the harness's machine
line.

**Inputs** (`bench/pairs/pages-xlsx.sh`), Markdown from
`bench/pairs/pages-xlsx-gen.py` written to Pages by our own writer (no
large Pages document with tables can be committed); cells mix text,
decimals, ISO dates, and `TRUE` and `FALSE`:

- `tables`: 500 tables of 200 rows (100,000 rows), a heading over each,
  57.6 MB (23.0 MB since 2026-12-08, when the writer began to keep plain
  cells in the string list);
- `rich` (since 2026-12-08): the same tables with every body cell in
  italics, so each is a rich-text cell with a storage of its own, 60.2 MB:
  what `tables` was until then, and the form Pages gives a cell whose
  text was ever formatted (18 of the 21 filled cells of
  `tests/fixtures/pages/table.pages`);
- `report`: four paragraphs of prose, then a heading and a 25-row table,
  1,000 times (25,000 rows), 21.6 MB.

The Pages writer gives each table its own entries and writes no ZIP64, so
a package holds about 2,000 tables; the shapes stay under it.

**Statistics.** `bench/run.sh pages-xlsx 100000`: three runs, median wall
clock of the whole process, peak resident memory from GNU `time`.

**Commands.** `sublime -q convert in.pages out.xlsx`.

## Threats to validity

The inputs are our writer's packages. Its `Index/Metadata.iwa` (the
component and identifier map) is far larger than the one Pages writes: 16.7
MB here, 3.2 million decoded fields of the 31 million below. A Pages-made
document of the same tables will read lighter; the per-table cost remains.

## Results

### 2026-10-21, the `v1-wrapup` branch, the 1.0.0 release run

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> xlsx, tables (57.6 MB): throughput (MB/s of input) | 13.4 | goal: 50 | FAIL |
| pages -> xlsx, tables: peak memory (MB) | 1745.6 | goal: <= 64.0 | FAIL |
| pages -> xlsx, tables (57.6 MB in + 27.8 MB out): throughput (MB/s of input plus uncompressed output) [extra] | 19.8 | n/a | n/a |
| pages -> xlsx, report (21.6 MB): throughput (MB/s of input) | 16.3 | goal: 50 | FAIL |
| pages -> xlsx, report: peak memory (MB) | 596.7 | goal: <= 64.0 | FAIL |
| pages -> xlsx, report (21.6 MB in + 7.6 MB out): throughput (MB/s of input plus uncompressed output) [extra] | 22.1 | n/a | n/a |

commit: ec68950
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

The machine was in use during this run (load average 7 to 12 on 10
cores: a browser, a VPN client, a remote-desktop host), so the
wall-clock rows are noisier than the 2026-10-08 block's. Every line
still FAILS, as before. Against 2026-10-08, throughput read 13.4 and
16.3 MB/s where it read 14.8 and 18.0, and peak memory 1,745.6 and
596.7 MB where it was 1,777.2 and 618.0. The plain-cell writer and
streaming tables are still the tech debt in `STATE.md`.

### 2026-12-08, the table reader's levers (instructions and peak memory)

No wall clock: the machine was compiling for other work throughout, so
this block records user-space instructions retired (a hardware counter
around the whole process, pinned to one P-core; repeats agree to four
digits) and peak resident memory from GNU `time`, neither of which moves
with load. The throughput rows are not restated; rerun `bench/run.sh
pages-xlsx 100000` on a quiet machine before quoting MB/s. Inputs as in
Method, regenerated on this machine (60.4 and 22.6 MB packages); output
bytes are identical before and after.

| Target | 1.1.2 | This commit |
|---|---|---|
| pages -> xlsx, tables (60.4 MB): instructions (G) | 47.74 | 30.68 |
| pages -> xlsx, tables: peak memory (MB) | 1662.0 | 975.9 |
| pages -> xlsx, report (22.6 MB): instructions (G) | 14.79 | 9.96 |
| pages -> xlsx, report: peak memory (MB) | 548.9 | 341.4 |
| pages -> markdown, tables of 20,000 rows (11.8 MB): instructions (G) | 9.07 | 5.66 |
| pages -> markdown, tables of 20,000 rows: peak memory (MB) | 344.9 | 203.7 |

commit: this one (on f35980c, 1.1.2)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

Both memory lines still FAIL against 64 MB. What moved, by lever on the
20,000-row input: lookups by name without building the schema field
(9.07 to 6.27 G with the header and list changes below), no
`ArchiveInfo` header trees and no version or data-reference lists in a
scoped read (345 to 279 MB), exact vectors for a cell's blocks and runs,
a cell style read once, the strings and rich-text references read from
their entries' bytes (to 5.88 G and 231 MB), and the package metadata's
component map not kept (to 5.66 G and 204 MB).

### 2026-12-08, plain cells in the writer (instructions and peak memory)

As the block above: no wall clock. The inputs are regenerated by this
commit's writer, so `tables` and `report` are now plain-cell documents
(23.0 and 13.3 MB) and `rich` (60.2 MB) carries what `tables` used to.
The workbook written is byte-identical for the old and new `tables`
packages and for `rich`. Writing the 6.2 MB Markdown of `tables` to Pages
peaks at 1,157 MB, from 2,493 MB.

| Target | 1.1.2 reader | This commit |
|---|---|---|
| pages -> xlsx, tables (23.0 MB): instructions (G) | 10.65 | 8.15 |
| pages -> xlsx, tables: peak memory (MB) | 510.9 | 395.1 |
| pages -> xlsx, rich (60.2 MB): instructions (G) | 48.46 | 31.86 |
| pages -> xlsx, rich: peak memory (MB) | 1676.0 | 976.7 |
| pages -> xlsx, report (13.3 MB): instructions (G) | 5.23 | 4.15 |
| pages -> xlsx, report: peak memory (MB) | 238.0 | 187.6 |

commit: this one
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

The plain-cell packages have not been opened in Apple Pages
(`STATE.md`, Blockers).

### 2026-12-08, row offsets trimmed and trees shrunk (instructions and peak memory)

As the two blocks above: no wall clock. A tile row's cell offsets are
kept without the `FF FF` pairs that end them (Pages and our writer store
255 columns' worth for every row), a scoped stream's tree is shrunk to
its contents once decoded, and the schema lookups a scoped decode makes
per stream are made once. Output bytes are unchanged.

| Target | 1.1.2 reader | This commit | Reference | Result |
|---|---|---|---|---|
| pages -> xlsx, tables (23.0 MB): instructions (G) | 10.65 | 8.14 | n/a | n/a |
| pages -> xlsx, tables: peak memory (MB) | 510.9 | 281.2 | goal: <= 64.0 | FAIL |
| pages -> xlsx, rich (60.2 MB): instructions (G) | 48.46 | 31.82 | n/a | n/a |
| pages -> xlsx, rich: peak memory (MB) | 1676.0 | 841.5 | goal: <= 64.0 | FAIL |
| pages -> xlsx, report (13.3 MB): instructions (G) | 5.23 | 4.07 | n/a | n/a |
| pages -> xlsx, report: peak memory (MB) | 238.0 | 134.9 | goal: <= 64.0 | FAIL |

commit: this one
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

The 1.1.2 packages (every cell rich: 60.4 MB `tables`, 22.6 MB `report`)
read at 30.66 G and 843.9 MB, and 9.86 G and 279.0 MB, from 47.74 G and
1,662.0 MB, and 14.79 G and 548.9 MB. Where the 281 MB of plain `tables`
is (counting allocator and resident memory at the converter's steps):
162 MB the document model (600,000 cells at 270 bytes), 120 MB the
package (56 MB of tree entries, 20 MB of rows and strings, the 23 MB
input). The memory line needs the tables read one at a time straight to
the workbook; `STATE.md` has the measurements and the route.

### 2026-12-08, a table at a time, straight to the workbook

The two converters of the path run as one (`STATE.md`, Now): the file's
entries are read as they are needed, the document is read with a stand-in
for each table, and each table's rows go from its tiles to its sheet
before the next table is opened. Not the harness: the machine was shared
(load average 4.5 to 5 on 24 cores), so each shape was converted nine times
by the commit before and by this one in turn, and the medians are below,
with peak resident memory from GNU `time` and user-space instructions
from a hardware counter, neither of which moves with load. MB are the
harness's (2^20 bytes). Inputs as in Method, written by this tree's
writer: 21.9, 57.4, and 12.7 MB. The workbook is the same bytes before
and after for all three.

| Target | Commit before | This commit | Reference | Result |
|---|---|---|---|---|
| pages -> xlsx, tables (21.9 MB): throughput (MB/s of input) | 39.9 | 70.1 | goal: 50 | PASS |
| pages -> xlsx, tables: peak memory (MB) | 279.7 | 27.5 | goal: <= 64.0 | PASS |
| pages -> xlsx, tables: instructions (G) | 7.42 | 4.73 | n/a | n/a |
| pages -> xlsx, rich (57.4 MB): throughput (MB/s of input) | 23.2 | 77.5 | goal: 50 | PASS |
| pages -> xlsx, rich: peak memory (MB) | 840.1 | 29.5 | goal: <= 64.0 | PASS |
| pages -> xlsx, rich: instructions (G) | 30.52 | 12.54 | n/a | n/a |
| pages -> xlsx, report (12.7 MB): throughput (MB/s of input) | 44.6 | 59.7 | goal: 50 | PASS |
| pages -> xlsx, report: peak memory (MB) | 134.0 | 38.7 | goal: <= 64.0 | PASS |
| pages -> xlsx, report: instructions (G) | 3.41 | 2.60 | n/a | n/a |

commit: this one (on `bench/integration-1.1.3`, 8336480)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

The packages the 1.1.2 writer made of the same Markdown (every cell rich:
57.6 and 21.6 MB, what a harness data folder from before the plain-cell
writer still holds) convert at 77.4 MB/s and 29.1 MB peak, and 66.0 MB/s
and 39.1 MB, from 24.7 MB/s and 843.3 MB, and 30.5 MB/s and 277.3 MB.

What the peak is now (resident memory at the converter's steps): about
8 MB once the streams have been passed over for their objects'
identifiers (10 MB on `report`), 23 MB on `tables` and `rich` while the
document is read with its stand-ins, and 28 to 30 MB at the end, with up
to 8 MB of streams kept loaded and the workbook's writer. `report`
reaches nearly all of its 39 MB before the first table is read: its
1,000 table models, the calculation engine read for the merges, and the
prose with its Markdown.

### 2026-10-06, 0.27.1

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> xlsx, tables (57.6 MB): throughput (MB/s of input) | 14.0 | goal: 50 | FAIL |
| pages -> xlsx, tables: peak memory (MB) | 2230.7 | goal: <= 64.0 | FAIL |
| pages -> xlsx, tables (57.6 MB in + 27.8 MB out): throughput (MB/s of input plus uncompressed output) [extra] | 20.8 | n/a | n/a |
| pages -> xlsx, report (21.6 MB): throughput (MB/s of input) | 17.2 | goal: 50 | FAIL |
| pages -> xlsx, report: peak memory (MB) | 735.9 | goal: <= 64.0 | FAIL |
| pages -> xlsx, report (21.6 MB in + 7.6 MB out): throughput (MB/s of input plus uncompressed output) [extra] | 23.2 | n/a | n/a |

commit: 38a872d (main before 0.27.1)
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

### 2026-10-08, the reader's levers

| Target | Ours | Reference | Result |
|---|---|---|---|
| pages -> xlsx, tables (57.6 MB): throughput (MB/s of input) | 14.8 | goal: 50 | FAIL |
| pages -> xlsx, tables: peak memory (MB) | 1777.2 | goal: <= 64.0 | FAIL |
| pages -> xlsx, tables (57.6 MB in + 27.8 MB out): throughput (MB/s of input plus uncompressed output) [extra] | 21.9 | n/a | n/a |
| pages -> xlsx, report (21.6 MB): throughput (MB/s of input) | 18.0 | goal: 50 | FAIL |
| pages -> xlsx, report: peak memory (MB) | 618.0 | goal: <= 64.0 | FAIL |
| pages -> xlsx, report (21.6 MB in + 7.6 MB out): throughput (MB/s of input plus uncompressed output) [extra] | 24.4 | n/a | n/a |

commit: 1e3bf3a (the reader's levers, before release)
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

The document read now walks the streams twice (the objects a reader reaches,
then those decoded) so no two streams are held decompressed at once; data
list entries and tile rows are kept as their bytes and decoded as read; a
tile row's legacy copy of its cells is left out. Most of what remains on
these inputs is our own writer's: it stores every cell as rich text, a
payload and a text storage of about 43 tree fields a cell, where Pages keeps
a plain cell in the string table. Written that way (branch
`pages-plain-cells`, not yet checked in Pages), `tables` is 23 MB instead of
60 and `pages -> markdown` takes 0.9 s at 551 MB.

## Conclusions

2026-12-08: streaming is taken for this pair and both lines pass on the
shared machine; what is left is in `STATE.md` (Optimization).

2026-10-08: the levers below are taken except streaming; the rest is tech
debt in `STATE.md` (plain cells in the writer, then streaming tables, the
only way under 64 MB). As first measured: the cost is the Pages reader, not
the workbook: `pages -> markdown` alone
peaks at 2,247 MB in 3.9 s on `tables`, and `markdown -> xlsx` at 62 MB in
0.2 s. Of the reader's peak, 1.7 GB is the package decode: 31 million
protobuf fields in the generic tree (957 MB of entries) for 600,000 cells,
about fifty a cell, before the document model is built. The text-only
Pages pairs never showed it (40 to 57 MB). The levers are the ones the
Numbers reader took (`numbers-csv.md`): defer the tables' tile rows and
data lists as bytes and read cells from them, skip the objects no reader
uses, decode stream by stream; and for this route, write each table to the
workbook as it is read rather than building the whole document first.
