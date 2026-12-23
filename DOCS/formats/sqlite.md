# SQLite

SQLite 3 database files ([file format](https://www.sqlite.org/fileformat2.html)),
read directly (`src/io/sqlite`): no SQL engine, no locks, nothing written.
A database is to Sublime what a workbook is, a table to a sheet, and
`src/converters/sqlite.rs` turns its tables into CSV, TSV, JSON, JSON
Lines, Excel, OpenDocument spreadsheets, Numbers and Markdown (and every
document format through it). Reading only.

## Choosing tables

As with a workbook's sheets. CSV, TSV and JSON Lines hold one table, so a
database becomes a folder of one file a table; the other targets hold them
all: a sheet each, a member each of one JSON object (one table alone is
its array), a heading each in Markdown. `--sheet` picks one table, by name
(in any case, as in SQL) or by number from 1 in the order they were made.

SQLite's own tables (`sqlite_sequence`, `sqlite_stat1`) are not among
them, but `--sheet sqlite_sequence` reads one.

## What is read

- Every page size (512 to 65,536 bytes), reserved bytes at the end of
  pages, free pages and pointer maps (never looked at: nothing points to
  them), table and index b-trees, overflow pages, every serial type.
- UTF-8, UTF-16LE and UTF-16BE. Bytes that are no text in the database's
  encoding become U+FFFD (reported).
- `WITHOUT ROWID` tables, whose rows keep the key's columns first;
  `INTEGER PRIMARY KEY` as the rowid it stands for (and
  `INTEGER PRIMARY KEY DESC`, which by an old quirk is not one).
- Columns added by `ALTER TABLE` to rows that were there: the default the
  definition gives, as the column's type makes it (`TEXT DEFAULT 5` is
  text). A default that is an expression (`CAST(...)`) is left empty and
  reported. Dropped and renamed columns, `STRICT` tables, stored generated
  columns.
- Whole numbers in a `REAL` column, which SQLite stores as integers, are
  reals again.
- The write-ahead log. On the command line a `-wal` file beside the
  database (beside the file a link leads to) is read with it: its frames
  are taken up to the last commit whose salts and checksums hold, as
  SQLite's own recovery takes them. A log that is not the database's is
  passed over with a warning. Where one file is all there is (standard
  input, the browser) and the header says write-ahead log mode, a warning
  says that newer rows may lie elsewhere; `PRAGMA wal_checkpoint` puts
  them in the file.

The columns come from the SQL in `sqlite_schema`, read far enough for
names in any quoting, types, keys, defaults and generated columns, past
comments and constraints (`schema.rs`).

## Values

| SQLite | CSV, TSV, Markdown | JSON, JSON Lines | Excel, ODS, Numbers |
|---|---|---|---|
| NULL | empty cell (reported where its column has empty text too) | `null` | empty cell (reported for Numbers, likewise) |
| integer | in full | number, in full | number; of 16 digits or more, text (a warning) |
| real | shortest that reads back, always with a fraction or exponent | the same | number |
| infinity | `inf`, `-inf` | string (reported) | text (reported) |
| text | as it is | string | text, even where it looks like a number, date or boolean |
| blob | base64 (reported) | base64 string (reported) | base64 text (reported) |

Integers and base64 follow the value hub and the spreadsheet writers.
JSON numbers past 2^53 are written in full, as the hub writes them; a
reader that keeps numbers as doubles (JavaScript) rounds them. A
spreadsheet has one kind of number, so `1.0` and `1` are the same there;
empty text is an empty text cell in Excel and ODS, and an empty cell in
Numbers. Dates are not guessed: SQLite has no date type, and a number of
seconds stays a number.

## What is left out

Reported by name as losses: virtual tables (FTS, R-tree), whose rows only
SQLite can work out, virtual generated columns, and a table whose
definition cannot be read; as warnings: views and triggers, which hold no
rows. The ordinary tables a virtual table
keeps its data in (`notes_content`) are tables like any other and are
read. Not reported, since no target has a place for them: column types,
keys, indexes and other constraints, and the rowid of a table without an
`INTEGER PRIMARY KEY`.

Encrypted databases (SQLCipher, SEE) are refused; they do not start as a
database does.

## A database in use

Nothing is locked, so a program may write while a conversion reads. If the
header, or the log's, has changed by the end, a warning says so. A hot
rollback journal (`-journal`) beside the database is warned of and not
applied: opening the database once with SQLite rolls it back.

## Limits and damage

Rows are streamed: one page a level of the tree (at most 20), one row, and
256 KB read ahead are held, however large the table; the schema's SQL (64
MB at most) and, with a log, 8 to 16 bytes a page in it are held too. A row
is held whole. Numbers' writer takes its tables whole, so that target
holds them, up to 2 GiB of cells and 2,000 tables. Input that is not a file (standard
input) is held whole.

Every page belongs to one place in one tree. A page reached twice (a
circle, two trees grown together) is refused, so work is bounded by the
file's size whatever its pointers say. Lengths are checked against the
page, the record and the file before anything is sized by them, and what
defaults may add to short rows is counted against the 2 GiB budget. A
damaged table fails the conversion, naming the table and the page;
`--sheet` still reads the others.

A table of more rows than a sheet holds continues on further sheets
(`xlsx.md`, "Tables larger than a sheet"). A cell of more than 32,767
characters is written with a warning that Excel does not open it.

## Tested

`scripts/sqlite-check/make.py` makes databases of every page size in every
encoding with every feature above, and `check.py` compares each table with
what Python's `sqlite3` reads, value for value and in order.
`tests/sqlite.rs` holds small ones of them (`tests/fixtures/sqlite`),
cuts at every page, damages and circles. Speed: `DOCS/benchmarks/sqlite-csv.md`.
