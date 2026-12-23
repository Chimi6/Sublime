# Binary size and startup

Binary-wide measurements, recorded once per release with `bench/run.sh
binary` rather than in every pair document, where they would go stale
with the next change. The size line is `size-budget` on the gnu binary
(what CI checks); the static binary is the release asset (musl through
1.8.0, glibc since: `linux-release.md`) and is recorded beside it. The WebAssembly module (`wasm/`) has its own line
against `wasm/size-budget`, and its gzipped size is recorded because
that is what a browser downloads. Startup is our conversion of a 1 KB
CSV from its spawn to its exit, less the same for `/bin/true`, the two
run alternately on one core (`bench/src/startup.rs`; the method changed
on 2026-12-08, see Method).

## Reference

Startup has a real reference: the `/bin/true` process-spawn floor, the same
spawn-to-exit measurement for the smallest possible program on the same
machine, so the reported number is what our binary adds above the OS floor, not
raw spawn time. Size has no peer tool — a general converter's binary is not
comparable to any single-format utility — so it is held to the project's
`size-budget` (and `wasm/size-budget`), an absolute product promise rather than
a comparison. Startup is implemented in `bench/src/startup.rs`.

## Pass lines

| Target | Pass line |
|---|---|
| Binary size, gnu | <= `size-budget` |
| WebAssembly module | <= `wasm/size-budget` |
| Startup above spawn floor | < 1 ms |

A difference below zero is reported as INVALID, never as a pass: ours
does everything the floor does and more.

## Method

**Startup, from 2026-12-08.** `sublime-bench startup <binary> <csv>
<floor>` spawns the floor (`/bin/true`) and ours (`sublime -q convert
tiny.csv --to json`, an 8-byte CSV) the same way: standard output a
pipe, read to its end, the process waited for, timed with `Instant` from
before the spawn until the wait returns. One round is one run of each,
floor first in even rounds and ours first in odd ones; 30 rounds are
thrown away as warm-up and 400 are measured (about half a second). The
line is the difference of the two medians, with both medians beside it
and, for continuity with the old figure, the median of ours to its first
byte of output. `bench/run.sh` runs the command under `taskset -c N`
where `taskset` exists (N the lowest-numbered core with the highest top
frequency, a performance core on a hybrid processor; the row names it),
so parent and children share one core that stays awake; on macOS, which
has no affinity, the row says "not pinned". The floor's 10th and 90th
percentiles are checked: more than half again apart, and the result cell
says the run was disturbed and to run it again.

**Startup, until 2026-12-08.** Two commands one after the other,
`startup` and `spawn-baseline`, 25 runs each (10 to 20 ms of measuring
apiece), unpinned, the difference of their medians. They timed different
events, ours to its first byte of output and the floor to its exit, and
at different moments. The blocks below that date were measured this way
and are not like for like with the ones above it: the old figure left
out our exit and the wait for it (about 0.08 ms here), and on this
machine it was usually taken on the efficiency cores.

**Why it changed.** The first 1.1.3 run printed `-0.685 (spawn 0.783,
floor 1.468)`, and three earlier blocks had read -0.028 to -0.044.
Left to the scheduler, a spawned child is often put on an idle core,
which must first leave its sleep state and raise its frequency (this
machine runs the `powersave` governor); how often depends on what else
the machine is doing, and it changes from one second to the next.
Measured on 2026-12-08 with other builds running: unpinned, 400
alternated rounds read ours 3.4 to 3.7 ms and the floor 1.47 to 1.51
(10th percentiles 0.76 and 0.29: two populations), while the same
command pinned to core 2 a second later read 0.445 and 0.177, and pinned
to an efficiency core 0.707 and 0.283. The old harness took its two
medians in two separate windows of 25 runs, so one could fall in the
fast population and the other in the slow one: the floor's 1.468 is the
slow population's median to the microsecond. Alternating the runs makes
both see the same conditions, which stops the sign from flipping but not
the inflation (the unpinned difference read 1.9 to 2.2 ms then, a false
FAIL); pinning removes the cause. Six runs of `bench/run.sh binary` in a
row under that load read 0.268 to 0.270 ms.

## Threats to validity

- The pinned core must be free: another process busy on it lengthens
  both medians. The floor's spread in the result cell is the check.
- One core type: on a hybrid processor the line is the performance
  cores' (0.27 ms here; 0.42 on the efficiency cores, where an unpinned
  run mostly lands). Both are well inside the pass line.
- `/bin/true` is dynamically linked, as our gnu binary is; the musl
  release binary starts without the loader and is not what is timed.
- Where `taskset` is missing the line is unpinned and can inflate under
  load; it cannot go below zero by more than noise, since the runs
  alternate.

## Results

### 2026-12-08, where the bytes are (`chore/size`)

Not a harness run. Both budgets were nearly spent (gnu 5,785,184 of
5,840,000; the module 3,159,092 of 3,180,000 as built on this machine),
so the binary was mapped and the copies that buy nothing removed.
Method:

- **The map.** A release build with `strip = false` and v0 symbols;
  `nm --size-sort -S -C` summed by module path. A second build with
  `debug = "limited"`, every eighth byte of `.text` asked of
  `addr2line -i`, the bytes credited to the innermost inlined function:
  this finds a helper compiled into many callers, which symbols cannot.
  The module: a build with its name section, summed the same way.
- **Identity.** The base binary and the new one each convert every
  fixture under `tests/fixtures` to every format it reaches (57,916
  conversions); exit code, standard error, standard output and the
  output's bytes are compared. An EPUB's `dcterms:modified` is masked.
  Pages and Numbers output is compared as its `pages-json` dump with
  UUIDs masked and the objects as an unordered set: the writer names
  new objects in a per-process hash order, so one binary's own output
  differs from run to run in the order of a few style references.
- **Speed.** User-space instructions (`perf_event_open`, one pinned
  core, least of three runs) on 76 shapes over the bench inputs; a
  change may not cost more than 0.5% on any. The PDF and OpenDocument
  shapes move by 0.3 to 0.8% between runs of one binary (hash seeds,
  threads), and a start by 2,600 instructions with whether `.bss`
  crosses a page (one more line of `/proc/self/maps` for the standard
  library's stack-guard lookup to read), so those are read with care.

**The base** (`perf/text-and-harness` at 15a630f), 5,785,184 bytes:

| Section | Bytes | What |
|---|---|---|
| `.text` | 4,561,929 | code |
| `.rodata` | 657,603 | tables and text |
| `.eh_frame`, `.eh_frame_hdr` | 263,496 | unwind tables |
| `.rela.dyn` | 157,632 | 6,568 load-time relocations, 24 bytes each |
| `.data.rel.ro` | 125,880 | what they relocate: about 5,000 panic locations and vtables, and the registry |

By module, of the 4.94 MB that symbols name: Pages 791 KB (16.0%), HEVC
516 KB, PDF 256 KB, Word 240 KB, OpenDocument text 207 KB, the
converters 255 KB, RTF 188 KB, ODS 139 KB, the command line 120 KB,
Markdown 116 KB, WebP 114 KB, HEIF 110 KB, JPEG 101 KB, the Japanese
tables 85 KB. Symbols that name no type of ours come to about 500 KB
(`core` 193, `std` 127, `alloc` 50, `hashbrown` 48, the symbolizer's
crates 80); the backtrace symbolizer itself (gimli, addr2line, the
demangler, an inflater, and `std::backtrace_rs`) is 169 KB. Generic
library code compiled for our types is larger than that: 227 KB of
sorts (29 copies of the stable sort), 124 KB of hash tables (58 element
types, each with SipHash inlined), 71 KB of drop glue. The module:
2,451,402 bytes of code and 700,240 of data.

**What changed**, each commit measured alone (gnu bytes; module bytes
built from one directory):

| Change | gnu | module |
|---|---|---|
| Short lists off the hot paths share one stable sort (`src/order.rs`, 14 call sites) | -58,248 | -22,387 |
| The HEVC mode search's three rankings share one sort | -9,744 | -7,172 |
| Every JSON reader tokenizes through `dyn Read` (the tokenizer was compiled three times) | -16,448 | -10,342 |
| Every CSV reader reads through `dyn Read` | -6,592 | -6,153 |
| Integers in attribute text parsed by one function (`io::digits`, 64 calls) | -13,552 | +533 |
| `attribute` out of line in the Word and OpenDocument text readers, the 33 per-run lookups kept inlined | -21,648 | +327 |
| Error constructors cold and out of line (HEVC, HEIF, TOML, font, JPEG, TIFF) | -7,168 | +290 |
| Adobe-Japan1 stores the 22 runs it shares with JIS X 0208 once | -15,408 | -16,257 |
| Writer constructors, `Context::loss`/`warning`, the XML parser's `error` out of line | -10,752 | +134 |
| JSON, YAML and PDF error helpers cold | -2,888 | +703 |
| One-character searches through `scan::AsciiSearch` (38 calls) | -7,568 | +341 |
| The module built with the checkout's path mapped away (125 panic locations) | 0 | -6,752 here, about -4,100 as CI builds it |

The module is built with `opt-level = "z"`, which already keeps out of
line what six of these changes move there; those are for the binary
and cost the module 2,328 bytes together.

Gnu 5,785,184 -> 5,615,168 (-170,016, 2.9%), 224,832 under the budget.
The module 3,159,092 -> 3,092,349 as built here (-66,743), 87,651 under
its budget wherever it is built; gzipped 1,346,187 -> 1,318,458.

Identity: 0 of 57,916 conversions differ. Instructions, base to head,
all 76 shapes: the worst is CSV to JSON at +0.35%; 7 shapes are more
than 0.1% up and 30 more than 0.1% down. XML to JSON -7.0%, Markdown to text -3.4% and
to HTML -3.1%, ODS to CSV -1.7%, JSON Lines to JSON and back -1.3%,
HTML to text and Markdown -1.2%, JSON to CSV -1.2%, YAML to JSON -0.9%.
OpenDocument to Word read +0.88% in one pass and +0.27% in twelve runs,
where the base against itself reads 0.27% either way.

**Tried and left out**, each measured on this tree:

| What | Bytes | Why not |
|---|---|---|
| `opt-level = 2` | -289,000 | PNG to WebP +21% instructions, PNG to HEIC +5%, Pages to Markdown +4%, CSV to JSON +3.5% |
| `opt-level = "s"` | -1,123,000 | +10 to +40% on every shape tried |
| `lto = "thin"` | +79,000 | larger |
| `codegen-units = 16` | +164,000 | larger |
| `-C force-unwind-tables=no` | 0 | the standard library's objects carry their tables; the binary is identical |
| A panic hook set in `main` | +984 | the default hook and its symbolizer stay reachable; nothing on stable removes them (`build-std` with `panic_immediate_abort` is nightly) |
| `-Wl,-z,pack-relative-relocs` | -153,208 gnu, -155,576 musl | on gnu the binary then needs glibc 2.36 (not Ubuntu 22.04 or RHEL 9); a link argument has no place in `Cargo.toml` without a build script. Safe for the musl release asset, which relocates itself: see Tech Debt |
| `-C relocation-model=static` | -147,168 | gives up address-space randomisation |
| `-Wl,--icf=all` | -45,264 | folds functions whose addresses may be compared; `--icf=safe` needs address-significance tables the standard library's objects lack |
| `attribute` out of line in every reader | -30,032 | Excel +3.8%, ODS +6.3% (their lookups are per cell); kept for Word and OpenDocument text only, with the per-run lookups inlined |
| `JsonWriter::flush_buffer` out of line | -3,800 | CSV to JSON +0.6% |
| `fail<T>` helpers cold | +8,000 | out of line they are compiled once per result type |
| The registry's format list through the shared sort | -6,856 | +5,000 instructions at every start |
| `#[optimize(size)]` on cold functions | n/a | unstable |

commit: this one (on 6ac1d4f)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-12-08, the startup line measured again (`perf/text-and-harness`)

Six runs of `bench/run.sh binary` in a row, other agents' builds running
(load average 5 to 6). The sizes are this branch's on the 1.1.3
integration branch; startup is the new method (Method, above), so its
figure is not like for like with the blocks below.

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 5781264 | <= 5840000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 5891104 | recorded | n/a |
| WebAssembly module (bytes) | 3154527 | <= 3180000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 1343772 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.269 (ours 0.447, floor 0.178, spawn to exit, pinned to cpu 8; first output byte at 0.372) | < 1 | PASS |

The other five startup lines: 0.269 (0.446, 0.177), 0.270 (0.447,
0.177), 0.268 (0.446, 0.178), 0.269 (0.448, 0.178), 0.270 (0.448,
0.177). The old commands, run ten times in the same minute, read 0.365
to 0.410 (spawn 0.654 to 0.697, floor 0.273 to 0.296): the efficiency
cores' figures, in a quiet spell.

commit: this one (on 8336480)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-12-08, PDF paths without the image pairs (`perf/pdf-xlsx-memory`)

Not a harness run: other builds were running on the machine, so the
startup line was not rerun. User-space instructions of the whole
process (median of three, one pinned core), minor page faults from GNU
`time`, and allocator calls from a counting allocator. Before is 1.1.2
(f35980c).

| Command | Instructions | Page faults | Allocator calls |
|---|---|---|---|
| `check pdf text` | 2,669,738 -> 591,647 | 184 -> 156 | 879 -> 53 |
| `convert` of a one-page PDF to text | 2,739,177 -> 674,086 | 197 -> 178 | 956 -> 131 |
| `check docx text` | 630,605 -> 615,004 | 160 -> 152 | not counted |
| `version` | 452,276 -> 441,197 | 148 -> 138 | not counted |
| `convert` of an 8-byte CSV to JSON | 620,957 -> 620,408 | 183 -> 187 | not counted |

The last row is the startup line's own shape and does not move: a
conversion still runs on its 8 MiB thread. The same build without the
thread ran that conversion in 602,410 instructions and 176 page faults,
and 3,000 alternated spawns read 517 microseconds at the fastest
against 562 with the thread (`/bin/true` 201).

commit: this one (on 38eb963)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-10-21, 1.0.0: the registry as data

The gnu size and the module are CI's measurements on ec68950, the code
1.0.0 ships (the release commit changes only the version). The musl
size and the gzipped module were not on that Mac; they were read on
2026-12-07 from the v1.0.0 release assets (`gzip -9`, as the harness
does). Startup was measured on a Mac with the
harness's `startup` and `spawn-baseline` commands, five alternated rounds
against the commit before (93a37d4), median.

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 5596192 | <= 5620000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 5714976 | recorded | n/a |
| WebAssembly module (bytes) | 2951471 | <= 3140000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 1232425 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.783 (spawn 2.053, floor 1.270) | < 1 | PASS |
| Startup, the commit before (ms, 1 KB file) [extra] | 0.932 (spawn 2.202, floor 1.270) | recorded | n/a |

commit: ec68950 (the `v1-wrapup` branch, code as released in v1.0.0)
machine: CI (ubuntu-latest) for the gnu binary and the module; Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max for startup

From 0.29.0 the binary grew 1,407,600 bytes (+34%) and the module
670,352 over 0.30.0 to 0.33.0 (HEIC both ways, EPUB, the N64 orders and
the rest; those releases have no block here). The registry change itself
moved both by a few KB (binary 5,592,448 -> 5,596,192, module 2,952,440
-> 2,951,471, CI) and cut startup by 0.15 ms and starting memory from
2.24 to 1.95 MB. The machine was in use (load average 7 to 12): the
harness's own single `bench/run.sh binary` runs read 1.11 to 1.26 ms
above a 1.29 to 1.45 ms floor, FAIL; the alternated rounds above, where
both binaries share the load, are the comparison this block stands on,
and the line should be rerun on an idle machine.

### 2026-10-08, 0.29.0 with Numbers formats from Excel, pivot and categorised tables

The gnu size and the module are CI's measurements on the release commit;
the musl size is the release asset's; startup was measured on a Mac, the
median of three runs.

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 4188592 | <= 4300000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 4297664 | recorded | n/a |
| WebAssembly module (bytes) | 2281119 | <= 2400000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 965223 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.934 (spawn 2.080, floor 1.146) | < 1 | PASS |

commit: 5a1616d (the release merge, v0.29.0)
machine: CI (ubuntu-latest) for the gnu binary and the module; Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max for startup

From 0.28.0 the binary grew 89,664 bytes (+2.2%) and the module 40,526:
Excel number formats into Numbers, Numbers' merges read from every source,
pivot and categorised table views, and the writer's compact rows. The
budgets hold, with 111 KB (binary) and 119 KB (module) left; HEIC, next in
the v1 plan, will need them raised.

### 2026-10-06, 0.28.0 with Numbers display formats and the Numbers writer

The gnu size and the module are CI's measurements on the release commit;
the musl size is the release asset's; startup was measured on a Mac, the
median of three runs (one read 1.35 ms over a loaded spawn floor).

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 4098928 | <= 4300000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 4207552 | recorded | n/a |
| WebAssembly module (bytes) | 2240593 | <= 2400000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 947536 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.826 (spawn 1.960, floor 1.134) | < 1 | PASS |

commit: f24e759 (the release merge, v0.28.0)
machine: CI (ubuntu-latest) for the gnu binary and the module; Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max for startup

From 0.27.1 the binary grew 169,936 bytes (+4.3%) and the module 102,548:
Numbers' display formats, typed Excel cells, and the Numbers writer with
its template (50 KB deflated), less 58 KB from deflating both templates and
13 KB of merged converter code. The budgets were raised to 4.30 and 2.40
MB.

### 2026-10-06, 0.27.0 with workbooks whole and Apple Numbers

The gnu size and the module are CI's measurements on the release commit;
the musl size is the release asset's; startup was measured on a Mac, the
median of three runs (a first run read 1.34 ms over a loaded spawn floor
and was not repeated by the others).

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 3923792 | <= 4100000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 4035520 | recorded | n/a |
| WebAssembly module (bytes) | 2135007 | <= 2250000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 864411 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.721 (spawn 1.976, floor 1.255) | < 1 | PASS |

commit: 4d9849b (the release merge, v0.27.0)
machine: CI (ubuntu-latest) for the gnu binary and the module; Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max for startup

From 0.26.0 the binary grew 139,872 bytes (+3.7%) and the module 79,356:
the workbook converters and part writing, the Numbers reader and its five
converters, and package folders. The binary budget was raised 3.90 -> 4.10
MB for it; trimming the converters' shared code is open.

### 2026-10-06, 0.26.0 with RTF

The gnu size and the module are CI's measurements on the release branch;
the musl size is the release build's; startup was measured on a Mac (its
spawn floor is three times Linux's, so the margin reads smaller than on the
bench machine).

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 3783920 | <= 3900000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 3892160 | recorded | n/a |
| WebAssembly module (bytes) | 2055651 | <= 2250000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 838535 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.816 (spawn 1.925, floor 1.109) | < 1 | PASS |

commit: e163544 (the `rtf` branch, versions bumped)
machine: CI (ubuntu-latest) for the gnu binary and the module; Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max for startup

From 0.25.0 the binary grew 235,632 bytes (+6.6%) and the module 132,618:
the RTF lexer, reader, writer, and code-page tables, and the model's letter
spacing and width scale.

### 2026-10-05, 0.25.0 with Word <-> Apple Pages and documents to PDF

Recorded after the release: the bench machine did not run at 0.25.0, so the
gnu size and the module are CI's measurements on the release commit and the
musl size the release asset's; startup was not measured.

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 3548288 | <= 3600000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 3658688 | recorded | n/a |
| WebAssembly module (bytes) | 1923033 | <= 2000000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 785040 | recorded | n/a |

commit: 2dc879d (main at the release)
machine: CI (ubuntu-latest) for the gnu binary and the module

From 0.24.0 the binary grew 1,008,704 bytes (+40%): the Word <-> Pages
writer and mappings (about 300 KB of code, an 83 KB template, the Pages
schema the writer uses, and the readers' new mappings), documents to PDF
(the composer, about 62 KB), and the font reader and subsetter. The module
grew 652,751 bytes. Word <-> Pages is the largest single feature to date;
`DOCS/formats/pages.md` (What's next) lists the slimming it can take.

### 2026-09-27, 0.24.0 with PDF text

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 2539584 | <= 2550000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 2642656 | recorded | n/a |
| WebAssembly module (bytes) | 1270282 | <= 1300000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 529014 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.340 (spawn 0.690, floor 0.350) | < 1 | PASS |

commit: 786da4a (the release branch, versions bumped)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-09-27, 0.23.1 with PDF page sizes and the BMP backward reader

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 2429024 | <= 2550000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 2532064 | recorded | n/a |
| WebAssembly module (bytes) | 1197387 | <= 1300000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 494657 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.342 (spawn 0.791, floor 0.449) | < 1 | PASS |

commit: 9d76ce0 (the release branch, versions bumped)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-09-27, 0.23.0 with images <-> PDF

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 2420008 | <= 2550000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 2519776 | recorded | n/a |
| WebAssembly module (bytes) | 1194261 | <= 1300000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 493228 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.404 (spawn 0.704, floor 0.300) | < 1 | PASS |

commit: fd64e36 (the release branch, versions bumped)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

### 2026-09-27, 0.22.0 with the image set

commit: a90eb92 (the release branch, versions bumped)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 2312824 | <= 2400000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 2413280 | recorded | n/a |
| WebAssembly module (bytes) | 1134139 | <= 1200000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 467711 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.367 (spawn 0.704, floor 0.337) | < 1 | PASS |

### 2026-09-27, 0.21.0 with WebP and the lazy deflate

commit: 1029e9a (main before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 2200024 | <= 2250000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 2302624 | recorded | n/a |
| WebAssembly module (bytes) | 1063134 | <= 1100000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 439263 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.044 (spawn 0.594, floor 0.638) | < 1 | PASS |

### 2026-09-26, 0.20.1 with the JPEG margin work

commit: 78a2973 (the merge of the margins branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 2064496 | <= 2100000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 2167456 | recorded | n/a |
| WebAssembly module (bytes) | 982748 | <= 1050000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 405503 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.236 (spawn 0.538, floor 0.302) | < 1 | PASS |

### 2026-09-26, 0.20.0 with JPEG

commit: d88773b (the merge of the JPEG branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 2060344 | <= 2100000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 2159264 | recorded | n/a |
| WebAssembly module (bytes) | 982356 | <= 1050000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 405423 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.028 (spawn 0.560, floor 0.588) | < 1 | PASS |

The startup figure is below zero: our spawn and the `/bin/true` floor
landed within noise of each other in this run.

### 2026-09-26, 0.19.0 with the image category

commit: 611f7ca (the merge of the streaming BMP reader, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1960208 | <= 2000000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 2060960 | recorded | n/a |
| WebAssembly module (bytes) | 937689 | <= 1000000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 386563 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.229 (spawn 0.530, floor 0.301) | < 1 | PASS |

### 2026-09-26, 0.18.0 with batch conversion

commit: b222f32 (the merge of the batch branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1868064 | <= 1900000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1966752 | recorded | n/a |
| WebAssembly module (bytes) | 867813 | <= 900000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 349654 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.029 (spawn 0.528, floor 0.557) | < 1 | PASS |

Batch conversion (threads, the directory walk, the glob matcher, the
part-file writer, three events) cost 17 KB of binary after a first
draft on `std::sync::mpsc` was replaced by a mutex and a condition
variable to save 10 KB; the per-category map rendering before it cost
4 KB. The budget went to 1.9 MB (changelog).

### 2026-09-25, 0.17.0 with the rows-to-document bridge

commit: 0b33385 (the merge of the bridge branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1796800 | <= 1800000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1897120 | recorded | n/a |
| WebAssembly module (bytes) | 867742 | <= 900000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 349443 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.490 (spawn 0.823, floor 1.313) | < 1 | PASS |

The bridge's two converter pairs and the Markdown changes cost 10 KB
of binary and 5 KB of module; the binary sits 3 KB under its budget,
so the next feature raises it. The startup row's negative value is the
spawn floor swinging on a busy machine, not the binary.

### 2026-09-25, 0.16.0 with Excel workbooks

commit: 8381f93 (the merge of the xlsx branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1786840 | <= 1800000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1888928 | recorded | n/a |
| WebAssembly module (bytes) | 863102 | <= 900000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 349257 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.157 (spawn 0.525, floor 0.682) | < 1 | PASS |

The workbook reader and writer and four converters cost 31 KB of binary
and 17 KB of module; the module budget was raised to 900,000
(changelog), the binary stayed inside its own with 13 KB to spare.

### 2026-09-25, 0.15.0 with TSV and JSON Lines

commit: 4651490 (the merge of the rows branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1755616 | <= 1800000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1856160 | recorded | n/a |
| WebAssembly module (bytes) | 845902 | <= 850000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 342949 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.139 (spawn 0.510, floor 0.371) | < 1 | PASS |

Two formats and twelve row paths cost 12 KB of binary and 7 KB of
module; the binary budget was raised to 1.8 MB (changelog).

### 2026-09-25, 0.14.0 with the direct hub pairs

commit: b2304d4 (the merge of the direct-pairs branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1743184 | <= 1750000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1843872 | recorded | n/a |
| WebAssembly module (bytes) | 839320 | <= 850000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 340833 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.141 (spawn 0.527, floor 0.386) | < 1 | PASS |

Six direct pairs through one generic converter cost 8 KB of binary and
4 KB of module; the budgets are unchanged, with 7 KB of headroom left
on the binary before the next format needs a raise.

### 2026-09-25, 0.13.1 with the arena tree

commit: 7daf756 (the merge of the arena branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1735176 | <= 1750000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1835680 | recorded | n/a |
| WebAssembly module (bytes) | 834992 | <= 850000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 339866 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.069 (spawn 0.524, floor 0.593) | < 1 | PASS |

The arena tree cost 4 KB of binary and took 1 KB off the module; the
budgets are unchanged.

### 2026-09-24, 0.13.0 with XML

commit: 65d2ceb (the merge of the XML branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1731320 | <= 1750000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1831584 | recorded | n/a |
| WebAssembly module (bytes) | 836184 | <= 850000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 340248 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.265 (spawn 0.571, floor 0.306) | < 1 | PASS |

The XML tree reader, writer, and two converters added 43 KB to the
binary and 18 KB to the module; the binary budget was raised to 1.75 MB
(changelog), the module stayed inside its own.

### 2026-09-24, 0.12.0 with YAML

commit: 7dc62b1 (the merge of the YAML branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1688424 | <= 1700000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1790624 | recorded | n/a |
| WebAssembly module (bytes) | 817872 | <= 850000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 333317 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.231 (spawn 0.511, floor 0.280) | < 1 | PASS |

The YAML reader and writer and two converters added 68 KB to the binary
and 37 KB to the module (the reader is the largest grammar in the data
category); both budgets were raised (changelog). The startup row moved
with the spawn floor, not the binary: spawn stayed at 0.51 ms.

### 2026-09-24, 0.11.0 with TOML and the value hub

commit: b2e466d (the merge of the TOML branch, before the version bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1620152 | <= 1650000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1720992 | recorded | n/a |
| WebAssembly module (bytes) | 780979 | <= 800000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 319997 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.037 (spawn 0.506, floor 0.469) | < 1 | PASS |

The TOML reader and writer, the value hub, and two converters added
27 KB to the binary and 14 KB to the module; the binary budget was
raised to 1.65 MB (changelog), the module stayed inside its own.

### 2026-09-24, 0.10.0 with the HTML and text readers

commit: 34a9e90 (the working tree, before its commit)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1592688 | <= 1600000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1696384 | recorded | n/a |
| WebAssembly module (bytes) | 767166 | <= 800000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 314842 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.015 (spawn 0.497, floor 0.512) | < 1 | PASS |

The HTML reader, the text reader, six converters, and the streaming
Word writer added 49 KB to the binary and 24 KB to the module; both
budgets were raised (changelog).

### 2026-09-24, 0.9.0 with the events bridge

commit: e25c786 (the bridge's working tree, before its commit)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1544072 | <= 1560000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1643136 | recorded | n/a |
| WebAssembly module (bytes) | 743164 | <= 750000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 306126 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.214 (spawn 0.535, floor 0.749) | < 1 | PASS |

The bridge, its converter, and the projection's formatting stack added
28 KB to the binary and 15 KB to the module; the binary budget was raised
for it (changelog).

### 2026-09-24, 0.8.0 with the Word reader

commit: 436b708 (the feature commit, before the release bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1515672 | <= 1530000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1618560 | recorded | n/a |
| WebAssembly module (bytes) | 728388 | <= 750000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 301208 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.007 (spawn 0.510, floor 0.517) | < 1 | PASS |

The Word reader added 86 KB to the binary and 47 KB to the module; both
budgets were raised for it (changelog).

### 2026-09-24, 0.7.0 with the WebAssembly module

commit: 1084f36 (the commit before the release bump)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1420416 | <= 1430000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1520256 | recorded | n/a |
| WebAssembly module (bytes) | 681266 | <= 700000 (wasm/size-budget, what CI checks) | PASS |
| WebAssembly module, gzipped (bytes, what a browser downloads) | 281949 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | 0.226 (spawn 0.508, floor 0.282) | < 1 | PASS |

The module is built with `opt-level = "z"`; `"s"` gave 753,596 bytes for
the same fixture timing within noise (7.8 versus 8.9 ms on
`text-styles.pages` under node).

### 2026-09-24, 0.6.0 plus the Pages benchmark work

commit: c60d037
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| Binary size, gnu (bytes) | 1399665 | <= 1400000 (size-budget, what CI checks) | PASS |
| Binary size, musl static (bytes, the release asset) | 1499776 | recorded | n/a |
| Startup above spawn floor (ms, 1 KB file) | -0.117 (spawn 0.857, floor 0.974) | < 1 | PASS |

The startup row moves by a millisecond either way with machine load and is
read as "under a millisecond", not as a trend.

## History

| Release | gnu bytes | musl bytes | budget | wasm bytes | wasm budget |
|---|---|---|---|---|---|
| 0.3.0 | 651,904 | 656,000 | 1,048,576 | | |
| 0.6.0 | 1,399,664 | 1,499,776 | 1,400,000 | | |
| 0.7.0 | 1,420,416 | 1,520,256 | 1,430,000 | 681,266 | 700,000 |
| 0.8.0 | 1,515,672 | 1,618,560 | 1,530,000 | 728,388 | 750,000 |
| 0.9.0 | 1,544,072 | 1,643,136 | 1,560,000 | 743,164 | 750,000 |
| 0.10.0 | 1,592,688 | 1,696,384 | 1,600,000 | 767,166 | 800,000 |
| 0.11.0 | 1,620,152 | 1,720,992 | 1,650,000 | 780,979 | 800,000 |
| 0.12.0 | 1,688,424 | 1,790,624 | 1,700,000 | 817,872 | 850,000 |
| 0.13.0 | 1,731,320 | 1,831,584 | 1,750,000 | 836,184 | 850,000 |
| 0.13.1 | 1,735,176 | 1,835,680 | 1,750,000 | 834,992 | 850,000 |
| 0.14.0 | 1,743,184 | 1,843,872 | 1,750,000 | 839,320 | 850,000 |
| 0.15.0 | 1,755,616 | 1,856,160 | 1,800,000 | 845,902 | 850,000 |
| 0.16.0 | 1,786,840 | 1,888,928 | 1,800,000 | 863,102 | 900,000 |
| 0.17.0 | 1,796,800 | 1,897,120 | 1,800,000 | 867,742 | 900,000 |
| 0.18.0 | 1,868,064 | 1,966,752 | 1,900,000 | 867,813 | 900,000 |
| 0.19.0 | 1,960,208 | 2,060,960 | 2,000,000 | 937,689 | 1,000,000 |
| 0.20.0 | 2,060,344 | 2,159,264 | 2,100,000 | 982,356 | 1,050,000 |
| 0.20.1 | 2,064,496 | 2,167,456 | 2,100,000 | 982,748 | 1,050,000 |
| 0.21.0 | 2,200,024 | 2,302,624 | 2,250,000 | 1,063,134 | 1,100,000 |
| 0.22.0 | 2,312,824 | 2,413,280 | 2,400,000 | 1,134,139 | 1,200,000 |
| 0.23.0 | 2,420,008 | 2,519,776 | 2,550,000 | 1,194,261 | 1,300,000 |
| 0.23.1 | 2,429,024 | 2,532,064 | 2,550,000 | 1,197,387 | 1,300,000 |
| 0.24.0 | 2,539,584 | 2,642,656 | 2,550,000 | 1,270,282 | 1,300,000 |
