# XLSX <-> CSV

**Latest** (2026-10-21, 1.0.0 release run: xlsx -> csv 136.6 MB/s of uncompressed input at 469 MB peak, against calamine's 86.7 at 756 MB; csv -> xlsx 415.6 MB/s of input plus uncompressed output at 6.7 MB, against rust_xlsxwriter's 96.5 at 1313 MB; every line PASSES)

## Purpose

The first format to use the ZIP reader, the inflater, the XML pull
reader, and the row writers together. Workbook to CSV is the reader
and the row writer; CSV to workbook is the row reader and the streaming
ZIP writer. Both are measured here against the Rust crates people use
for each side.

## Reference

Reading: `calamine` (the Rust spreadsheet reader) loading the first
sheet as a range, written out through the `csv` crate with the same
cell rendering (numbers as text, dates as `YYYY-MM-DD`). Writing: the
`csv` crate's reader into `rust_xlsxwriter` (the Rust workbook writer,
a port of XlsxWriter), with the same rule for which cells become
numbers. Implemented in `bench/src/pairs/xlsx_csv.rs`. LibreOffice's
`soffice --convert-to csv` is the conventional external tool and is not
wired in.

## Pass lines

Not slower, and no more memory, than the reference pipelines, in each
direction. Throughput follows the standard's rule for compressed
formats: uncompressed bytes parsed for the reader, input plus
uncompressed output for the writer.

## Method

**Machine.** Recorded with each results block from the harness's
machine line.

**Inputs.** A workbook written by `rust_xlsxwriter` with 1,000,000
rows of the csv-json record shape (an integer, three strings, a float,
a date-formatted serial, a note): 39.5 MB on disk, 326.4 MB inflated.
The CSV is the csv-json generator's file at 1,000,000 rows (56.8 MB);
our workbook of it inflates to 387.7 MB. The cap is the workbook: ten
million rows would be a 400 MB file that inflates past 3 GB.

**Statistics.** `bench/run.sh xlsx-csv`: three runs per command,
median wall clock of the whole process, peak resident memory from GNU
`time`. Rows and units follow `README.md`; the on-disk rate is an
`[extra]` row.

**Commands.**

- ours: `sublime -q convert big.xlsx out.csv` and `sublime -q convert medium.csv out.xlsx`
- reference: `sublime-bench xlsx-csv crates-xlsx-csv big.xlsx out.csv` and `crates-csv-xlsx medium.csv out.xlsx`

## Threats to validity

- The workbook is machine-written and regular: no shared-string reuse
  beyond the note column, no merged cells, one date column. A workbook
  from Excel with rich text and many styles spends more time in the
  shared strings and styles parts, which both sides read the same way.
- `calamine` loads the sheet as a range of typed cells and
  `rust_xlsxwriter` builds the whole workbook in memory before saving;
  their memory rows say what those designs cost, not that the crates
  could not stream.
- Ours inflates the sheet part whole before parsing, so its read memory
  scales with the sheet; that is the row to watch.

## Results

### 2026-12-08, the sheet read in pieces (`perf/pdf-xlsx-memory`)

Not a harness run: other builds were running on the machine, so wall
clock was not taken and the pass lines were not rerun against calamine.
What was measured instead, on a workbook of the harness's seven columns
and a million rows written with Python's `zipfile` (42.2 MB on disk,
278.4 MB of sheet, 2.0 million shared strings in 63.8 MB): user-space
instructions of the whole process (median of three, one pinned core),
allocator calls and peak live heap from a counting allocator, and peak
resident memory from GNU `time`. Before is 1.1.2 (f35980c).

| Path | Instructions (billions) | Allocator calls (millions) | Peak live heap (MB) | Peak memory (MB) |
|---|---|---|---|---|
| xlsx -> csv, 1000000 rows | 35.6 -> 29.8 | 34.0 -> 8.0 | 385.3 -> 84.5 | 416.0 -> 86.3 |
| xlsx -> json, 1000000 rows [extra] | 39.4 -> 33.5 | not counted | not counted | 484.6 -> 287.4 |

The CSV, JSON, ODS, and Numbers written are byte for byte the same
(Numbers but for its random document identifier), as they are on the 12
workbook fixtures.

commit: this one (on 077ec05)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-10-21, `v1-wrapup` branch, the 1.0.0 release run

| Target | Ours | Reference | Result |
|---|---|---|---|
| xlsx -> csv, 1000000 rows (326.4 MB uncompressed): throughput (MB/s of uncompressed input) | 136.6 | 86.7 (calamine + csv) | PASS |
| xlsx -> csv, 1000000 rows (39.5 MB on disk): throughput (MB/s of file bytes) [extra] | 16.5 | 10.5 (calamine + csv) | n/a |
| xlsx -> csv, 1000000 rows: peak memory (MB) | 468.8 | 756.1 (calamine + csv) | PASS |
| csv -> xlsx, 1000000 rows (56.8 MB in + 387.7 MB out): throughput (MB/s of input plus uncompressed output) | 415.6 | 96.5 (csv + rust_xlsxwriter) | PASS |
| csv -> xlsx, 1000000 rows: peak memory (MB) | 6.7 | 1313.3 (csv + rust_xlsxwriter) | PASS |

commit: ec68950
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

Every line passes, at 1.6 times calamine's throughput reading and 4.3
times rust_xlsxwriter's writing. This run is on a different machine from
the previous blocks (an M1 Max, not the Linux i7-13700K), so its absolute
MB/s and memory do not compare with theirs. The machine was in use during
the run (load average 7 to 12 on 10 cores: a browser, a VPN client, a
remote-desktop host), so the wall-clock rows are noisier than earlier
blocks'. Peak memory is higher than in the previous block on both rows
(xlsx -> csv 415.9 -> 468.8 MB, csv -> xlsx 4.6 -> 6.7 MB), and the
reference's read rose with it (593.9 -> 756.1 MB).

### 2026-09-27, 0.24.0 release

| Target | Ours | Reference | Result |
|---|---|---|---|
| xlsx -> csv, 1000000 rows (326.4 MB uncompressed): throughput (MB/s of uncompressed input) | 176.0 | 118.8 (calamine + csv) | PASS |
| xlsx -> csv, 1000000 rows (39.5 MB on disk): throughput (MB/s of file bytes) [extra] | 21.3 | 14.4 (calamine + csv) | n/a |
| xlsx -> csv, 1000000 rows: peak memory (MB) | 415.9 | 593.9 (calamine + csv) | PASS |
| csv -> xlsx, 1000000 rows (56.8 MB in + 387.7 MB out): throughput (MB/s of input plus uncompressed output) | 641.0 | 100.6 (csv + rust_xlsxwriter) | PASS |
| csv -> xlsx, 1000000 rows: peak memory (MB) | 4.6 | 1302.7 (csv + rust_xlsxwriter) | PASS |

commit: e8088c4 (main at the release, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-09-27, the inflate memory fix

commit: 90df146 (on the `fix-xlsx-memory` branch, before its merge)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| xlsx -> csv, 1000000 rows (326.4 MB uncompressed): throughput (MB/s of uncompressed input) | 170.2 | 116.5 (calamine + csv) | PASS |
| xlsx -> csv, 1000000 rows (39.5 MB on disk): throughput (MB/s of file bytes) [extra] | 20.6 | 14.1 (calamine + csv) | n/a |
| xlsx -> csv, 1000000 rows: peak memory (MB) | 415.4 | 592.3 (calamine + csv) | PASS |
| csv -> xlsx, 1000000 rows (56.8 MB in + 387.7 MB out): throughput (MB/s of input plus uncompressed output) | 647.1 | 99.8 (csv + rust_xlsxwriter) | PASS |
| csv -> xlsx, 1000000 rows: peak memory (MB) | 4.3 | 1301.5 (csv + rust_xlsxwriter) | PASS |

The 0.19.0 inflater grew its buffer by zero-writing a doubled slab and copied the result out: 950 MB on this workbook. Sized from the entry and moved out, it holds 415 MB again and reads 10% faster.

### 2026-09-27, the lazy deflate and the faster bit writer

commit: a5c702a (on the `webp-spikes` branch, before its merge)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| xlsx -> csv, 1000000 rows (326.4 MB uncompressed): throughput (MB/s of uncompressed input) | 152.5 | 114.2 (calamine + csv) | PASS |
| xlsx -> csv, 1000000 rows (39.5 MB on disk): throughput (MB/s of file bytes) [extra] | 18.5 | 13.8 (calamine + csv) | n/a |
| xlsx -> csv, 1000000 rows: peak memory (MB) | 928.1 | 592.6 (calamine + csv) | FAIL |
| csv -> xlsx, 1000000 rows (56.8 MB in + 387.7 MB out): throughput (MB/s of input plus uncompressed output) | 632.6 | 101.6 (csv + rust_xlsxwriter) | PASS |
| csv -> xlsx, 1000000 rows: peak memory (MB) | 4.2 | 1301.2 (csv + rust_xlsxwriter) | PASS |

The `xlsx -> csv` memory regression is not this change: `main` at 20a1985 holds 950 MB on the same file. It is recorded in `STATE.md` to be found.

### 2026-09-25, first release of Excel workbooks

commit: 18e676f
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| xlsx -> csv, 1000000 rows (326.4 MB uncompressed): throughput (MB/s of uncompressed input) | 133.6 | 112.9 (calamine + csv) | PASS |
| xlsx -> csv, 1000000 rows (39.5 MB on disk): throughput (MB/s of file bytes) [extra] | 16.2 | 13.7 (calamine + csv) | n/a |
| xlsx -> csv, 1000000 rows: peak memory (MB) | 414.7 | 592.6 (calamine + csv) | PASS |
| csv -> xlsx, 1000000 rows (56.8 MB in + 387.7 MB out): throughput (MB/s of input plus uncompressed output) | 284.3 | 101.1 (csv + rust_xlsxwriter) | PASS |
| csv -> xlsx, 1000000 rows: peak memory (MB) | 4.7 | 1300.9 (csv + rust_xlsxwriter) | PASS |

## Conclusions

The writer streams and is the clear win: 284 MB/s of bytes handled in
under 5 MB against a reference that holds the workbook. The reader is
ahead of calamine on time and memory. Until 2026-12-08 it held the
inflated sheet (326 MB of the 415 MB peak); it now reads the sheet and
the shared strings in pieces, and what it holds is the file and the
strings (86 MB where it held 416, on that day's input). The numbers do not
justify claims about workbooks heavy in shared strings, styles, or
merged cells.

On 2026-10-21, on an M1 Max, the read peaked at 469 MB rather than 415,
and the writer at 6.7 MB rather than under 5.
