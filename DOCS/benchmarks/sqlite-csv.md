# SQLite -> CSV and JSON

**Latest** (2026-12-23, on a machine busy with other work, so the ratios mean more than the rates: one table of 12.3 million rows to CSV at 47.4 MB/s and to JSON at 45.2, against sqlite3's 17.0 and 13.6, in 5 to 6 MB of memory against its 7; a 1 GB database to CSV at 49.8 MB/s against Python's 9.5; every line PASSES)

## Purpose

SQLite databases read into rows (`DOCS/formats/sqlite.md`): the pages, the
b-trees and the records, and the CSV and JSON writers behind them. One
direction: Sublime does not write databases.

## Reference

- **sqlite3**, the command line of SQLite itself, `SELECT * FROM people`
  in `-csv -header` and `-json` mode into a file: one table, since it
  writes one query's rows.
- **Python**, its `sqlite3` and `csv` modules writing every table to a CSV
  of its own (`bench/pairs/sqlite-python.py`), blobs as base64 as ours
  are: a whole database.

## Pass lines

Not slower, and no more memory, than the reference on the same tables.
Throughput is MB/s of input: the pages of the table read, by SQLite's own
`dbstat`, or the whole file.

## Method

**Machine.** Recorded with each results block from the harness's machine
line.

**Input.** `scripts/sqlite-check/make.py --large`, 1024 MB asked for: a
table of 12,288,000 short rows (an integer key, three texts, a real, an
integer, a fifth of the notes NULL), a `WITHOUT ROWID` table of 1,536,000,
and one of 6,144 blobs of 20,000 bytes on overflow pages. Pages of 4,096
bytes, written in key order, so pages in a row are read in a row.

**Statistics.** `bench/run.sh sqlite-csv`: three runs per command, median
wall clock of the whole process, peak resident memory from GNU `time`.

**Commands.**

- ours: `sublime -q convert large.db --sheet people out.csv` (and
  `out.json`), and `sublime -q convert large.db out.csv` for the database
- references: `sqlite3 -readonly -csv -header large.db ".once out.csv"
  "SELECT * FROM people"` (and `-json`), and
  `python3 bench/pairs/sqlite-python.py large.db out`

## Threats to validity

- The database is written in one go. One that has been changed for years
  has its pages in no order, and reads one page at a time instead of 256
  KB; both sides then wait for the same disk.
- The file is in the page cache after the first run, for every command.
- sqlite3 spells reals with other digits than ours (its shortest form is
  not always the shortest), so the outputs are not the same bytes; that
  the values are the same is `scripts/sqlite-check`'s to say.

## Results

### 2026-12-23, commit 3f2d52d1 (`feat/sqlite`)

Other builds ran on the machine throughout (load 25 to 75 on 8 cpus), and
every command shared its core with them: the rates are far below what the
converter does alone, for both sides. The processor times under the table
say how much work each does; they moved by up to a third from run to run where
the wall clock doubled. To be run again on an idle machine.

| Target | Ours | Reference | Result |
|---|---|---|---|
| sqlite -> csv, one table of 12288000 rows (830.9 MB of pages): throughput (MB/s of input) [cpu 8] | 47.4 | 17.0 (sqlite3) | PASS |
| sqlite -> csv, one table of 12288000 rows: peak memory (MB) | 5.7 | 6.7 (sqlite3) | PASS |
| sqlite -> json, one table of 12288000 rows (830.9 MB of pages): throughput (MB/s of input) [cpu 8] | 45.2 | 13.6 (sqlite3) | PASS |
| sqlite -> json, one table of 12288000 rows: peak memory (MB) | 5.4 | 6.9 (sqlite3) | PASS |
| sqlite -> csv, three tables (982.7 MB): throughput (MB/s of input) [cpu 8] | 49.8 | 9.5 (Python sqlite3 + csv) | PASS |
| sqlite -> csv, three tables: peak memory (MB) | 5.4 | 15.3 (Python sqlite3 + csv) | PASS |

Processor time, user and system, of the one-table commands run by hand on
the same core straight after (the least of three runs; of two for
sqlite3): CSV 6.9 s against sqlite3's 16.2, JSON 5.9 against 17.2. So
about 121 and 142 MB of pages a second of processor time.

pinning: cpu 8 (bench_pin=core); runs a command: 3, or 9 when it takes under 0.1 s
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 8 cpus, 13th Gen Intel(R) Core(TM) i7-13700K
sqlite3 3.55.0; Python's SQLite 3.51.2
