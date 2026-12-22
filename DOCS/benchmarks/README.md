# Benchmarks

One document per conversion pair, written like a methods section: what was
measured, how, under what constraints, and what the numbers do and do not
show. The harness that produces the numbers is in `bench/`; it is run by hand,
never in CI, and only on cause: a change to a converter's hot path, or a
release.

A pair is unordered (`csv-json` covers both directions) because the two
directions share a generator and each direction's output is the other's
input. Each direction is still its own converter with its own pass line,
reference pipeline, and results.

## Standard rows and units

Every results table has the same shape, so any two documents can be read
against each other: `csv -> json` at 333 MB/s and `pages -> docx` at
10 MB/s are the same measurement of different work.

- **Throughput row**, one per direction and input shape:
  `<from> -> <to>, <shape> (<input size> MB): throughput (MB/s of input)`.
  MB/s is the input file's bytes on disk divided by the median wall clock
  of the whole process, spawn included. Bytes are what the user hands us,
  compressed or not, so a compressed format (Pages) reads low per byte;
  the extra row below says why.
- **Compressed-output paths.** When the output is a compressed package
  (Word, and later EPUB, ODF, and the Office family), the throughput row
  counts the bytes the converter handles: the input plus the output's
  uncompressed bytes, since the compressor's work is proportional to what
  it must compress, not to the input. The label says so:
  `<from> -> <to>, <shape> (<in> MB in + <out> MB out): throughput (MB/s of input plus uncompressed output)`.
  The goal number is the same as for every other path of the format.
- **Compressed-input paths.** When the input is a compressed package
  (Word in), the throughput row counts the input's uncompressed bytes,
  what the reader parses, for the same reason; the rate per file byte is
  an extra row. The label says so:
  `<from> -> <to>, <shape> (<in> MB uncompressed): throughput (MB/s of uncompressed input)`.
- **Peak memory row**, one per direction and shape:
  `<from> -> <to>, <shape>: peak memory (MB)`, the process's maximum
  resident set from GNU `time`.
- **Extra rows** are allowed for work the standard rows hide (decompressed
  bytes, a stdin variant, a floor), marked `[extra]` in the target or
  named in the reference cell; they never replace the standard rows.
- **Units.** MB is 1,048,576 bytes everywhere: sizes, throughput, memory.
  Time is the median of three runs of the whole process, or of nine when
  the command's first run took under a tenth of a second (from
  2026-12-08; a pair may fix the count with `bench_runs`, said in its
  document), each run pinned as "Pinning" below says. An output is named
  `out-*`, which the harness removes before each run wherever it stands
  in the command: replacing a file is the file system's cost, not the
  converter's. A pair whose runs each write gigabytes sets
  `bench_before_run=sync` (`mp4-remux`): the command is run before each
  timed run and outside its time, so that no run pays for flushing what
  the one before it wrote. Nothing is reported per second of CPU or in-process.
- **Reference cell.** The named reference's number, run in the same session
  on the same input: a peer crate compiled into the bench binary, or an
  external tool (pandoc, lynx) spawned and timed the same way, labelled with
  the tool in parentheses. A pair with two references uses two reference
  columns (`Reference 1`, `Reference 2`); the pass gate is the tighter peer,
  the other is context. When no tool anywhere does the conversion, a stated
  goal (`goal: 50`, `goal: <= 64.0`) that the pair's document defines and
  justifies, the same goal for every direction and shape of the format, so
  the rows read alike. Never a number copied from elsewhere, and never one
  direction of a pair judged against the other.
- **Result cell.** PASS or FAIL against that line; `n/a` for a recorded
  extra row with no line.
- **Latest** line at the top of every document: the standard rows' current
  numbers in one sentence, so the file answers "how fast" without
  scrolling. It is updated with every results block.
- **Binary size and startup** are binary-wide, not per pair; they are
  measured with `bench/run.sh binary` and recorded per release in
  `binary.md`, never in a pair document, where they would go stale with
  the next change. Startup is our binary and `/bin/true` run alternately
  on one core, each timed from its spawn to its exit (`binary.md`,
  Method); a difference below zero is reported as INVALID.

- **A reference tool that is not installed** leaves
  `n/a (tool not installed)` in its cells: never a timing (a command that
  is not there fails at once, and would read as the fastest converter in
  the table), and never a line ours is judged against. A row whose only
  reference is missing has `n/a` for its result. `time_cmd` also warns on
  standard error when any timed command exits with a status other than 0
  or 2 (2 is a conversion that reported a loss): that row is not a
  measurement.

An owner-supplied input that is not committed (a real photograph, a
real document) may carry rows marked `[stock]`, run only when the file
is present; the pair document says which file and why. They are not
pass lines for anyone else.

## Pinning

From 2026-12-08 every timed command, ours and each reference alike, runs
under `taskset` on chosen cores, and each time row ends with them in
brackets (`[cpu 8]`, `[cpus 0-15]`, `[not pinned]`); the `pinning:` line
under the table repeats it with the run count, and goes into the results
block with the commit and machine lines.

- **Why.** Left to the scheduler, a process lands on either kind of core
  of a hybrid processor (performance and efficiency cores: the bench
  machine's i7-13700K has eight and eight) and moves between them. One
  binary read 51.0, 53.7, 35.3, 36.5, and 47.0 MB/s in five `pages-text`
  runs; pinned to a performance core 71.4, 69.7, 70.8, 71.7, and to an
  efficiency core 45.4 and 43.1. A short process may also start on a core
  that has to wake first, which made the startup line negative
  (`binary.md`, Method).
- **The default, `bench_pin=core`:** the core with the highest top
  frequency (`cpuinfo_max_freq`; the lowest numbered of those), for every
  command of the pair. A reference that would use several threads
  (LibreOffice, a runtime with a collector thread) gets the one core as
  ours does.
- **`bench_pin=set`, for work on many threads:** the pair's commands run
  on every core whose top frequency is within a tenth of the highest: the
  performance cores of a hybrid processor, every core of any other. Ours
  and the references get the same set, so each keeps its threads and none
  is timed on the slow cores; within the set the scheduler still moves
  them, so these rows are steadier than unpinned ones and less steady
  than one core's. The pairs: the image pairs (`heic-png`, `png-heic`,
  `ico-png`, `jpeg-pdf`, `jpeg-png`, `png-bmp`, `png-pdf`, `ppm-png`,
  `qoi-png`, `tga-png`, `tiff-png`, `webp-png`), whose PNG, JPEG, WebP,
  and HEIC writers and HEIC reader work on every core they are given, and
  `pages-xlsx`, two converters on two threads with a pipe between them.
  Each script says so beside the setting.
- **`bench_pin=none`** leaves a pair to the scheduler; none uses it.
- **Where it cannot pin** (no `taskset`, or no frequency files: macOS)
  the rows say `[not pinned]`.

Blocks before 2026-12-08 were not pinned (the Pages document pairs'
blocks of that date were, on one core, by the first form of this), so on
a hybrid machine their time rows are the scheduler's mixture of the two
kinds of core and are not like for like with pinned blocks: expect a
pinned row to read higher and to repeat. The Mac's blocks are unpinned.

## Generated inputs

Inputs are kept in `bench/data` (or the directory `$SUBLIME_BENCH_DATA`
names) from run to run, and several pairs share one (`big.md`,
`prose.md`, `big.csv`, `medium.csv`, the 4000-pixel images). Each has a
recipe beside it, `<file>.recipe`: the command that made it with every
parameter, the size of each file under the data directory that command
read, and the size it came out at. A pair script makes an input through
`gen <file> <command...>` (or `stale`/`made` around several commands;
`bench/run.sh` has the four helpers), and the input is made again, with
a line on standard error saying why, when its recipe is not the one this
run would write: other parameters (a smaller row count left by a quick
run), a source that has since been made again, no recipe (a file from
before 2026-12-08, or one cut short while it was written), or a size
that is no longer the one recorded. What a recipe does not see: a change
in the generator's own code, or in our converter where an input is
converted from another (the `.txt` from the `.md`); delete the file
after such a change.

## Template

Every pair document has these sections, in this order.

1. **Purpose.** What the pair is and why its performance matters.
2. **Reference.** What we compare against and why it was chosen, in a
   sentence or two. A reference is any real, conventional way to do the same
   job: a Rust crate compiled into the bench binary, or a widely used tool
   in another language (pandoc, lynx, LibreOffice) run as an external
   process and timed the same way. A cross-language or general-purpose tool
   does more work than we do, so it is a loose reference — beating it is
   expected — but a real number from a tool people actually use beats an
   invented one. Prefer a real tool wherever one exists in any language; a
   stated goal is the fallback only when no tool anywhere does the
   conversion (the Pages format, a near-identity conversion). If a plausible
   tool exists but is not yet wired in, name it here so the gap is visible
   rather than silently a goal.
3. **Pass lines.** One row per direction. A pass line is a comparison
   against the reference above on the same machine in the same session,
   never an absolute number copied from elsewhere.
4. **Method.** Machine. How inputs are generated and their shape. The exact
   commands. How many runs and which statistic is reported. How memory,
   size, and startup are measured. What the reference pipelines are, with
   the file that implements them.
5. **Threats to validity.** Everything that could make the numbers mislead:
   synthetic data shape, page cache state, CPU power state, a single
   machine, choices made in the reference implementation.
6. **Results.** Dated blocks, newest first, each with the commit hash and
   machine line printed by the harness. Never edit an old block; add a new
   one.
7. **Conclusions.** What the numbers say to do next, and what they do not
   justify claiming.

## Recording a result

Run `bench/run.sh <pair>`, copy the printed table, commit line, and machine
line into a new results block, and note anything unusual about the run. If a
pass line fails, record it anyway; a failed row in the document is the
blocker entry in `STATE.md` pointing back here.
