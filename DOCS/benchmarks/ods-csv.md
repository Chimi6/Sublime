# ODS <-> CSV

**Latest** (2026-10-21, 1.0.0 release run: ods -> csv 322.3 MB/s of uncompressed input at 206 MB on the generated sheet and 940.5 MB/s at 51 MB on the real one, against calamine's 277.6 and 310.1 and LibreOffice's 75.7 and 39.9; csv -> ods 531.1 MB/s at 6.4 MB against LibreOffice's 49.2; every line PASSES)

## Purpose

The OpenDocument spreadsheet reader and writer. Spreadsheet to CSV is
the streaming inflate, the XML pull reader, and the number-format
renderer; CSV to spreadsheet is the row reader and the streaming ZIP
writer.

## Reference

Reading: `calamine` 0.36.1 (the Rust spreadsheet reader) loading the
first sheet as a range, written out through the `csv` crate, and
LibreOffice's CSV export (`soffice --convert-to csv`, cells as shown,
the first sheet). Writing: LibreOffice converting the CSV to ODS.
`spreadsheet-ods`, the Rust ODS writer, cannot be built: every release
needs `zip` 6, which is yanked. Implemented in `bench/pairs/ods-csv.sh`
and `bench/src/pairs/ods_csv.rs`.

## Pass lines

Not slower, and no more memory, than every reference, in each direction.
Throughput follows the standard's rule for compressed formats:
uncompressed bytes parsed for the reader, input plus uncompressed output
for the writer.

## Method

**Machine.** Recorded with each results block from the harness's machine
line.

**Inputs.** Generated: the csv-json generator's 1,000,000 rows (56.8 MB
of CSV) saved as ODS by LibreOffice: 764 MB of XML. Real: `veh9901.ods`,
the Department for Transport's vehicle licensing table (Open Government
Licence), 15 MB holding 710 MB of XML in several sheets, read for its
first sheet. The real file is one of the ODS check's held-out set, and
the reader's speed and memory work was done on it; the generated file
was not looked at until the second run below.

Without LibreOffice on the machine (from 2026-12-08; before, the pair
stopped without a word while generating): the generated spreadsheet is
our own writer's from the same CSV unless the LibreOffice-made one is
still in `bench/data` with its recipe, the rows are labelled
`generated, written by sublime`, the LibreOffice column reads
`n/a (tool not installed)`, the read lines are judged against calamine
alone, and the write lines, whose only reference is LibreOffice, are
recorded with `n/a` for a result. Our writer's sheet is not
LibreOffice's (583.7 MB of XML against
764.0 for a million rows), so those rows are not like for like with the
blocks below and are not recorded here as results. The real input is
skipped, with a line saying so, when it cannot be fetched.

**Statistics.** `bench/run.sh ods-csv`: three runs per command, median
wall clock of the whole process, peak resident memory from GNU `time`.

**Commands.**

- ours: `sublime -q convert in.ods --sheet 1 out.csv` and `sublime -q convert medium.csv out.ods`
- calamine: `sublime-bench ods-csv crates-ods-csv in.ods out.csv`
- LibreOffice: `soffice --headless --convert-to 'csv:...,1' in.ods` and `soffice --headless --convert-to ods medium.csv`

## Threats to validity

- calamine and LibreOffice give the cells their own way (calamine raw
  values, LibreOffice as shown); ours shows them as LibreOffice does, so
  it does more per cell than calamine.
- calamine's rate on the generated file moves between runs (283.5,
  218.7, 273.3 MB/s); ours led it in both runs of the final code (269.6
  against 218.7, 325.7 against 273.3). Memory does not move (177 to 205 MB
  against 920 to 940).
- LibreOffice's times include its start (about a second).

## Results

### 2026-12-23, against 1.7.1 and 1.8.0 (`perf/ods-regression`)

Not a run of the pair: our own releases against this branch, for the 1.8.0
slowdown LimeKit reported. i7-13700K, one performance core, versions
alternated in every round, load average 16 to 45, the same bytes from all
three. 40,000 rows of 8 columns as ODS (3.1 MB, 34.8 MB of XML) and as
Excel; a 3 MB Markdown text as Word and ODT; an EPUB of 60 chapters.

Processor time in node, milliseconds, medians (9 to 21 rounds):

| To CSV or Markdown | fast 1.7.1 | fast 1.8.0 | fast now | small 1.7.1 | small 1.8.0 | small now |
|---|---|---|---|---|---|---|
| ods | 198.7 | 240.5 | 193.6 | 614.5 | 616.5 | 486.8 |
| xlsx | 168.4 | 146.8 | 130.0 | 576.0 | 585.2 | 503.8 |
| docx | 47.5 | 50.8 | 43.6 | 152.5 | 147.8 | 124.4 |
| odt | 51.6 | 53.3 | 43.9 | 114.6 | 124.8 | 106.2 |
| epub | 21.7 | 21.5 | 20.8 | 31.2 | 28.4 | 27.8 |

User instructions, millions, which the load does not move (fast module:
optimised code only, `--no-liftoff --no-wasm-tier-up`):

| | fast 1.7.1 | fast 1.8.0 | fast now | binary 1.7.1 | binary 1.8.0 | binary now |
|---|---|---|---|---|---|---|
| ods | 2,444 | 2,978 | 2,370 | 1,943 | 2,205 | 1,561 |
| xlsx | 2,102 | 2,306 | 2,016 | 1,638 | 1,716 | 1,323 |
| docx | 567 | 625 | 537 | 454 | 464 | 367 |
| odt | 509 | 543 | 492 | 414 | 422 | 335 |
| epub | 208 | 210 | 208 | 149 | 142 | 137 |

The cause was the XML reader and not the inflater: since 1.8.0 a tag's
end is its first `>` outside a quoted value, and the search for the quotes
went byte by byte over every tag. 1.8.0 with only that put back took 0.97
of 1.7.1's time on ODS where 1.8.0 took 1.14. The search now counts the
quotes in the same pass as it looks for the `>`, eight bytes at a time.
ZIP entries read in pieces are inflated 64 KiB at a time, in the cache,
where a slab of the reader's own piece (4 MB for ODS) was filled first.

commit: the one that adds this block, with the inflater change before it
machine: Linux 7.2.7 x86_64, 24 threads, 13th Gen Intel Core i7-13700K, node 26.14.0

2026-10-21, `v1-wrapup` branch, the 1.0.0 release run:

| Target | Ours | calamine | LibreOffice | Result |
|---|---|---|---|---|
| ods -> csv, generated (764.0 MB uncompressed): throughput (MB/s of uncompressed input) | 322.3 | 277.6 | 75.7 | PASS |
| ods -> csv, generated: peak memory (MB) | 206.4 | 990.5 | 850.2 | PASS |
| ods -> csv, real (710.1 MB uncompressed): throughput (MB/s of uncompressed input) | 940.5 | 310.1 | 39.9 | PASS |
| ods -> csv, real: peak memory (MB) | 51.3 | 898.5 | 396.1 | PASS |
| csv -> ods, generated (56.8 MB in + 583.7 MB out): throughput (MB/s of input plus uncompressed output) | 531.1 | n/a | 49.2 | PASS |
| csv -> ods, generated: peak memory (MB) | 6.4 | n/a | 786.1 | PASS |

commit: ec68950
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

Every line passes, and the throughput rows are within 1 percent of the
`ods` branch's final run. The machine was in use during this run (load
average 7 to 12 on 10 cores: a browser, a VPN client, a remote-desktop
host), so the wall-clock rows are noisier than earlier blocks'. Peak
memory on the real document rose from 40.1 to 51.3 MB, still under a
seventh of LibreOffice's; csv -> ods fell from 7.4 to 6.4 MB, and the
generated read is level (204.8 -> 206.4 MB).

2026-10-17, `ods` branch, final code:

| Target | Ours | calamine | LibreOffice | Result |
|---|---|---|---|---|
| ods -> csv, generated (764.0 MB uncompressed): throughput (MB/s of uncompressed input) | 325.7 | 273.3 | 84.3 | PASS |
| ods -> csv, generated: peak memory (MB) | 204.8 | 920.8 | 841.1 | PASS |
| ods -> csv, real (710.1 MB uncompressed): throughput (MB/s of uncompressed input) | 947.4 | 311.3 | 40.4 | PASS |
| ods -> csv, real: peak memory (MB) | 40.1 | 898.3 | 399.7 | PASS |
| csv -> ods, generated (56.8 MB in + 583.7 MB out): throughput (MB/s of input plus uncompressed output) | 532.7 | n/a | 50.8 | PASS |
| csv -> ods, generated: peak memory (MB) | 7.4 | n/a | 764.9 | PASS |

machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

The run before, after the reader became one streaming pass:

| Target | Ours | calamine | LibreOffice | Result |
|---|---|---|---|---|
| ods -> csv, generated (764.0 MB uncompressed): throughput (MB/s of uncompressed input) | 269.6 | 218.7 | 81.8 | PASS |
| ods -> csv, generated: peak memory (MB) | 177.2 | 940.3 | 810.2 | PASS |
| ods -> csv, real (710.1 MB uncompressed): throughput (MB/s of uncompressed input) | 949.3 | 319.6 | 30.8 | PASS |
| ods -> csv, real: peak memory (MB) | 40.3 | 836.8 | 407.2 | PASS |
| csv -> ods, generated (56.8 MB in + 583.7 MB out): throughput (MB/s of input plus uncompressed output) | 519.9 | n/a | 47.7 | PASS |
| csv -> ods, generated: peak memory (MB) | 6.6 | n/a | 771.5 | PASS |

machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

The first run, with the reader holding `content.xml` whole and parsing
each sheet twice, failed two lines: generated throughput 164.3 against
calamine's 283.5 MB/s, and real memory 729.4 against LibreOffice's 354.0
MB. Reading `content.xml` four megabytes at a time in one pass, each
sheet gathered as its cells' text, fixed both.
