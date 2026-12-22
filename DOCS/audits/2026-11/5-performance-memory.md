# Audit 5: performance and memory on large, legitimate files

`A` is the audit folder, `W` is `A/work/5-performance-memory`, `S` is `A/bin/sublime` (1.1.0).
Line numbers are for `~/Developer/Sublime` at `509faf9`.

## 1. Summary

Sublime is fast and flat where it says it streams (CSV, TSV, JSON, JSON Lines, most image pairs), and it beats every reference tool I ran on the same files, usually by 5 to 50 times.
It gets slow or memory-hungry in four places:

1. **Reading PDFs.** One allocation rule in the inflater costs about half the run time and most of the resident memory on every multi-page PDF. This is the cause 2a could not find. A three-line patch gives 1.4 to 2 times the speed and 60 to 90% less memory, with identical output.
2. **Writing PDFs.** Every word and every space is its own text object. Writing runs at 2 to 3 MB/s, the slowest document path by a factor of ten. Two small patches give 36% more speed; setting a line as one text object is the larger fix.
3. **Anything that goes through the document model or a whole-file model.** Word, ODT, RTF and EPUB reads, ODT, RTF, EPUB and Pages writes, spreadsheets in, YAML, TOML and XML. Memory is 2 to 45 times the input and linear. Most of this is in Tech Debt already; the ODT writer and the Pages writer are the outliers.
4. **JSON to CSV with nested values.** One loss event per nested value is kept in memory and printed, so memory is no longer constant and stderr gets millions of lines.

I also hit one crash on ordinary text while building the corpus (C1).

| Severity | Count | Findings |
|---|---|---|
| critical | 1 | C1 |
| high | 3 | H1, H2, H3 |
| medium | 8 | M1 to M8 (M4, M5, M7, M8 are documented in whole or part) |
| low | 5 | L1 to L5 |

Severity here: critical is a crash on a small ordinary input; high is a large cost on common real files; medium is a cost that needs a big or unusual file; low is small.

### How things were measured

- Machine: M1 Max, 10 cores, 32 GB, macOS 15.5. It was in use throughout: load average 5 to 9 for most runs, 13 to 46 during my own HEIC encodes and ImageMagick runs.
- Every number is the median wall clock of 3 runs of the whole process (5 for the patch comparisons, 1 where marked), with peak resident memory from `wait4` (`W/scripts/bench.py`). Run-to-run spread was under 5% except on runs shorter than 0.1 s, where it reached 2 times; I draw no conclusions from those.
- MB is 1,048,576 bytes. Throughput is input bytes per second of wall clock.
- "Live heap" numbers come from `W/heapsub`, the CLI built with a counting allocator that records the call sites holding the heap at its peak. It is built from the working tree with `lto` off, so its times are 5 to 15% slower than `S`; I use it for memory attribution and for before/after patch comparisons only.
- One measurement trap: the PDF reader ran 2.4 times slower (7.3 s against 3.0 s on the Intel manual) while a single LibreOffice process was spinning on another core. Nothing else I measured reacted to that load. This fits H1: the time is in kernel page zeroing and `madvise`.
- The NYC collisions CSV download stopped at 372 MB; I cut the last partial line and used the 1,715,495 complete rows.

## 2. Findings

### C1 (critical). Markdown: a bare email address after non-ASCII text panics

- **Where:** `src/io/markdown/inline.rs:1751` and `:1754`. `text[start - 7..start]` and `text[start - 5..start]` slice by byte offset to look for `mailto:` and `xmpp:` before an autolinked address. When `start - 7` or `start - 5` falls inside a multi-byte character, the slice panics.
- **Repro:** `W/repro/autolink-panic.md` (one line: `Zoë abcd x@example.com`).
  `A/bin/guard.py -- S convert W/repro/autolink-panic.md out.html` gives `status=signal:SIGABRT`, "start byte index 3 is not a char boundary; it is inside 'ë'".
  Also `café  see a@b.co`, `é12345 a@b.co`, `日本語1 a@b.co`.
- **Reach:** every conversion that parses Markdown (to HTML, Word, PDF, EPUB and so on), and CSV to HTML, which goes through Markdown (`W/repro/autolink-panic2.csv`). I found it converting a 100,000-row customer export to HTML.
- **Not in earlier reports:** 1d fuzzed the inline parser and lists other shapes; none of the twelve reports mention this site.
- **Fix:** compare bytes, not a `str` slice: `bytes[start - 7..start].eq_ignore_ascii_case(b"mailto:")`, and the same for `xmpp:`.

### H1 (high). PDF reader: the inflater sizes every stream for the worst case

This is the cause of 2a's M5 (219 MB on a 9.5 MB, 1,390-page PDF).

- **Where:** `src/io/deflate/inflate.rs:1062-1074`, reached from `src/io/pdf/filter.rs:261-266` (`flate`), which passes `LIMIT` of 2 GB.
- **Cause:** `inflate` allocates a zeroed slab of `min(limit, input * 1032) + 1 MB`. A ZIP entry passes its real size as the limit, so the slab fits. A PDF stream passes 2 GB, so a 5 KB content stream gets an 8 MB slab and a 57 KB one gets 59 MB. Every page does this. The live heap stays small, but macOS keeps the freed regions resident and has to zero each one again.
- **Evidence** (`heapsub`, `W/gen/big.pdf`): peak live heap 20.0 MB (9.1 MB of it the file), 11,670 MB allocated in total over 1.4 s, resident 198 MB. On the Intel manual, 27,437 MB allocated; `sample` puts 896 of 2,495 samples in `__bzero` and 370 in `madvise`, 51% together (`W/logs/prof-intel-txt.txt`).

| File | Pages | Size | Time | Peak memory | pdftotext |
|---|---|---|---|---|---|
| `gen/big.pdf` (ours, from 2a's `big.md`) | 1,390 | 9.1 MB | 1.44 s | 208 MB | 2.50 s, 16.6 MB |
| Intel SDM (`downloads/pdf/intel-sdm.pdf`) | 5,364 | 25.4 MB | 3.02 s | 263 MB | 5.04 s, 114 MB |
| US budget, Analytical Perspectives | 284 | 6.0 MB | 0.24 s | 153 MB | 0.64 s, 60.8 MB |
| `doc.4.md.pdf` (ours) | not counted | 11.4 MB | 1.72 s | 220 MB | not run |
| Arm instruction set guide | 39 | 1.3 MB | 0.055 s | 20.5 MB | 0.071 s, 9.1 MB |

- **Grows with:** the number of Flate streams times their compressed size, not with the text.
- **Fix, measured.** Use the worst-case slab only when the caller's limit is the binding bound; otherwise start at a few times the input and double. Also drop the 1 MB floor in `reserve_room` (`inflate.rs:538`). The patch is in `W/patched/patches.diff`. Baseline and patched are the same `heapsub` build, 5 runs each, text output byte-identical:

| File | Time before | Time after | Memory before | Memory after | Live heap after |
|---|---|---|---|---|---|
| `big.pdf` | 1.58 s | 1.09 s | 202 MB | 23 MB | 11.7 MB |
| Intel SDM | 3.22 s | 1.89 s | 239 MB | 102 MB | 68.9 MB |
| US budget | 0.255 s | 0.170 s | 198 MB | 23 MB | 11.9 MB |
| `doc.4.md.pdf` | 2.11 s | 1.03 s | 247 MB | 28 MB | 15.5 MB |
| Arm guide | 0.077 s | 0.051 s | 63 MB | 7.5 MB | 1.9 MB |

  Word, EPUB and Excel reads were unchanged by the patch (within 1%), as expected.
- **Not tested, by reading only:** in the WebAssembly build `vec![0u8; n]` grows linear memory for good, so a PDF with one 2 MB Flate stream would ask for 2 GB. Worth a check alongside 7b's M1.
- **What is left on the Intel manual after the patch** (69 MB live for a 25 MB file): the file itself, 12.5 MB for the cross-reference `HashMap<u32, Entry>` (`document.rs:73`; a `Vec` indexed by object number would be about a third), and about 28 MB of small allocations, mostly each page's dictionary and its cloned resources (`document.rs:412-426`).

### H2 (high). PDF writer: one text object per word and per space

- **Where:** `src/io/pdf/compose.rs:530` (the loop over a line's pieces) and `:576-621` (`set_segment`), which writes `BT /F1 11 Tf 1 0 0 1 x y Tm (word) Tj ET` for each piece.
- **Evidence:** page 101 of the Shakespeare PDF holds 1,430 characters of text in 24,284 bytes of content stream (17 bytes a character), 3,865 bytes deflated.
- **Cost:** PDF is the slowest document output by ten times, and linear.

| Input | Size | Time | Throughput | Peak memory | Output |
|---|---|---|---|---|---|
| `doc.1.md` | 1.0 MB | 0.43 s | 2.3 MB/s | 8.5 MB | 2.9 MB |
| `doc.4.md` | 4.0 MB | 1.68 s | 2.4 MB/s | 16.0 MB | 11.4 MB |
| `doc.16.md` | 16.0 MB | 6.84 s | 2.3 MB/s | 48.4 MB | 45.3 MB |
| `pg100.txt` (Shakespeare) | 5.4 MB | 2.22 s | 2.4 MB/s | 15.0 MB | 14.0 MB, 4,059 pages |
| `pg100.html` | 7.0 MB | 2.24 s | 3.1 MB/s | 25.2 MB | 16.1 MB |
| `pg100` EPUB | 2.75 MB | 2.36 s | 1.2 MB/s | 78.9 MB | not recorded |

  The same Markdown to Word runs at 36 MB/s and to HTML at 174 MB/s.
- **Where the time goes** (`sample`, text to PDF, 1,684 samples; `W/logs/prof-txt-pdf.txt`): deflate of the content 21%, the per-character `HashMap<(char, bool), Face>` lookup with SipHash 20% (`compose.rs:142`, `:172-179`, `:220-232`), number formatting 18%, most of it `format!("{value:.2}")` in `points` (`writer.rs:838-841`; it takes the slow exact float path and allocates twice), malloc and free 24%.
- **Fix, part measured.** Two small patches (an ASCII array in front of the face map; `points` as integer hundredths) give 36% (5 runs, `pdftotext` output identical, file size within 0.05%):

| Input | Before | After |
|---|---|---|
| `pg100.txt` | 2.70 s | 1.69 s |
| `doc.4.md` | 2.00 s | 1.29 s |
| `pg100.html` | 2.62 s | 1.70 s |

- **Fix, estimated.** Set each run of one face on a line as a single `Tj` (or `TJ` with adjustments for justified lines) inside one `BT`/`ET` per line. Content drops from about 17 to about 1.5 bytes a character, so I expect files 3 to 5 times smaller and the deflate and formatting shares mostly gone, about 2 times faster again. Our own reader would read these files faster too. I did not build this.
- **For scale:** LibreOffice took 3.1 s and 316 MB for the first 600 KB of the same text (ours 0.24 s, 6.9 MB) and did not finish the whole 5.4 MB in 600 s. Its 600 KB PDF is 3.5 MB against our 1.55 MB, so our files are not large next to LibreOffice's; they are large next to what they could be.

### H3 (high). JSON and JSON Lines to CSV: one loss event per nested value

- **Where:** `src/converters/json_to_csv.rs:493-496` reports every nested value; scalars and nulls on the lines above use `report_column_once` (`:508`). `CollectingSink::emit` keeps every event (`src/event/mod.rs:123-127`) and `report` clones them again (`:102-118`).
- **Evidence:** GitHub Archive, one hour of events (`gharchive-2020-06-01-12.jsonl`, 470 MB): 2.57 s, peak 101 MB. `heapsub`: 28 MB in `Vec<Event>`, 28 MB in `Vec<LossRecord>`, the rest their strings. The same file to JSON peaks at 3.3 MB.

| Input | Size | Time | Peak memory |
|---|---|---|---|
| `gharchive-2015-01-01-15.jsonl` | 24.9 MB | 0.17 s | 14.7 MB |
| `gharchive-2020-06-01-12.jsonl` | 470 MB | 2.57 s | 101 MB |
| `records.1600000.jsonl` (flat records) | 474 MB | 3.16 s | 2.7 MB |

- **Second cost:** without `-q`, each event is a line on stderr. The 24.9 MB file (11,351 rows) prints 37,301 lines and takes 0.40 s against 0.17 s with stderr going to a file; the 470 MB file would print about two million.
- **Grows with:** rows times nested columns.
- **Fix:** report nested values once per column, as scalars and nulls are. Memory returns to constant.

### M1 (medium). ODT writer holds the body three more times

- **Where:** `src/io/odt/writer.rs:38-45` (`write_odt`): `body()` builds the body as a `String` (`:262`), `content_xml(&body)` copies it into a second string behind the automatic styles (`:1120`), and `add_deflated` compresses that whole. Table cells build their own strings on the way (`:335`, `:1090`).
- **Evidence** (`heapsub`, `doc.4.md` to ODT): 181 MB live, of which about 75 MB is the document model and 110 MB is four strings (39.8, 25.0, 25.0, 19.9 MB).

| Input | Size | To ODT | To Word | To RTF | To EPUB |
|---|---|---|---|---|---|
| `doc.1.md` | 1.0 MB | 60 MB | 7.4 MB | 22 MB | 21 MB |
| `doc.4.md` | 4.0 MB | 205 MB | 19 MB | 81 MB | 82 MB |
| `doc.16.md` | 16.0 MB | 715 MB | 61 MB | 317 MB | 318 MB |

  Word to ODT on the 16 MB document peaks at 933 MB.
- **Fix:** pass one buffer down instead of returning strings, and feed the header, the automatic styles and the body to the deflater as three pieces. Expected: ODT comes down to the RTF and EPUB column.

### M2 (medium). The document model costs 20 to 30 times the file

- **Where:** `src/document/from_events.rs:722` and `:755` (the builder), `src/io/docx/reader.rs:2374` and `:1184`, and the same shape in the ODT, RTF and EPUB readers. Each table cell owns a `Vec<Block>` and each paragraph a `Vec<Run>`, both grown from empty: about 300 bytes a cell and 210 a paragraph before any text.
- **Paths:** Word, ODT, RTF, EPUB and Pages in; ODT, RTF, EPUB and Pages out (`converters/rtf.rs:224`, `converters/epub.rs:182`). Markdown and HTML to Word, HTML or text do not use the model and stay small.

| Input (from `doc.N.md`) | Size | Time to Markdown | Peak memory |
|---|---|---|---|
| Word, 4 MB source | 2.9 MB | 0.15 s | 89 MB |
| Word, 16 MB source | 11.6 MB | 0.64 s | 352 MB |
| Word, 64 MB source | 46.6 MB | 3.94 s | 1,377 MB |
| ODT, 16 MB source | 11.9 MB | 1.01 s | 399 MB |
| RTF, 16 MB source | 53.2 MB | 0.99 s | 330 MB |
| EPUB, 16 MB source | 11.2 MB | 0.49 s | 345 MB |

- **Real files are fine:** the complete Shakespeare EPUB (2.75 MB, 287 parts) reads in 0.13 s at 74 MB; War and Peace in 0.09 s at 23 MB. My generated documents are a quarter tables, which is the expensive shape. This matters for documents of thousands of pages with many tables.
- **Fix:** for a cell holding one plain paragraph, store the paragraph inline (an enum or a small vector) and size `Vec<Run>` exactly. Expected: about half. Streaming Word to Markdown without the model is the larger change.

### M3 (medium). Word reader: lists and hyperlinks are looked up by linear scan

- **Where:** `src/io/docx/reader.rs:1930-1934` (`list_item`: `self.nums.iter().find` and `self.seen_nums.contains` for every list paragraph) and `:438-444` (`hyperlink_target`: a scan of the relationships for every link). The same shape at `:1585` (footnotes), `:877` (comments), `:836`.
- **Evidence:** time quadruples as the count doubles.

| Lists of five items (`gen/lists.N.docx`, written by us) | File | Time to Markdown |
|---|---|---|
| 10,000 | 0.33 MB | 0.17 s |
| 20,000 | 0.65 MB | 0.58 s |
| 40,000 | 1.30 MB | 1.88 s |
| 80,000 | 2.60 MB | 7.04 s |

| Links (`gen/lo/links.N.docx`, written by LibreOffice) | File | Time to Markdown |
|---|---|---|
| 10,000 | 0.19 MB | 0.16 s |
| 20,000 | 0.38 MB | 0.38 s |
| 40,000 | 0.75 MB | 1.37 s |

  The same link documents written by us read linearly (0.23 s at 80,000), because our writer uses field codes, not relationships. ODT and EPUB reads of the same documents are linear.
- **Reach:** a real document needs tens of thousands of lists or links before this shows. It is also why the 64 MB Word row in M2 took 6 times the 16 MB row, not 4.
- **Fix:** `HashMap` for `nums`, relationships, footnotes and comments; a `HashSet` for `seen_nums`. Not listed in 1a, 1b, 1d or 7a.

### M4 (medium, documented). Spreadsheets in: the sheet is held whole

| Input | File | Rows | To CSV | Peak memory | Reference |
|---|---|---|---|---|---|
| Excel, LibreOffice-made | 8.7 MB | 100,000 | 0.49 s | 106 MB | openpyxl read-only 5.1 s, 146 MB; LibreOffice 3.1 s, 288 MB |
| Excel, LibreOffice-made | 34.4 MB | 400,000 | 1.95 s | 400 MB | not run |
| Excel, ours | 48.7 MB | 400,000 | 1.91 s | 355 MB | not run |
| ODS, LibreOffice-made | 35.3 MB | 400,000 | 2.28 s | 207 MB | not run |
| Numbers, ours | 76.2 MB | 400,000 | 2.49 s | 835 MB | not run |

- **Excel** (documented in Tech Debt and `xlsx.md`): the sheet part is inflated whole, `src/io/xlsx/reader.rs:142`. One new detail: `read_text` (`:344-349`) reserves `Vec::with_capacity(uncompressed_size)` and `inflate` then replaces that vector with its own slab (`inflate.rs:1093-1094`), so the reservation is never used. It is free on macOS and Linux and costs a second copy of the sheet in WebAssembly. Drop the `with_capacity`.
- **ODS** (not documented): the XML is read through a window, but every cell goes into a `Sheet` before a row is written (`src/io/ods/reader.rs:702`, `converters/ods.rs:215-225`): two 64 MB vectors at 400,000 rows. A first pass for the width, as JSON to CSV does, would make it constant.
- **Numbers:** 205 MB in seven decoded streams (`src/io/pages/package.rs:632`) and 50 MB in the string table (`document.rs:2645`). `numbers.md:182` says each stream is decoded and freed; the largest ones are held.
- **Excel to JSON, ODS or Numbers** costs more than Excel to CSV (544 MB, 404 MB and 1,029 MB at 400,000 rows).

### M5 (medium, documented). YAML, TOML and XML build a tree

| Path | Input | Time | Peak memory | Memory / input |
|---|---|---|---|---|
| YAML to JSON | 227 MB | 1.75 s | 812 MB | 3.6 |
| TOML to JSON | 227 MB | 1.89 s | 822 MB | 3.6 |
| XML to JSON | 282 MB | 2.18 s | 536 MB | 1.9 |
| JSON to YAML | 120 MB | 1.34 s | 326 MB | 2.7 |
| JSON to XML | 120 MB | 0.91 s | 318 MB | 2.7 |
| CSV to YAML | 64 MB | 1.45 s | 337 MB | 5.2 |
| CSV to XML | 64 MB | 0.87 s | 281 MB | 4.4 |
| `citylots.json` to YAML (real GeoJSON) | 181 MB | 2.22 s | 524 MB | 2.9 |

- **Where:** `src/value/tree.rs:371` (`Vec<Node>` grown by doubling: 64 MB for 100,000 records) and `src/io/json/value.rs:90`. Linear, and documented under "Value hub leftovers".
- **Worth adding to Tech Debt:** CSV to YAML or XML goes through JSON and then the tree, although rows could be written as they arrive; these are the paths a user with a large CSV will try.
- **Small:** JSON or CSV to TOML reads the whole input (0.33 s, 167 MB at 64 MB) before failing with "a TOML document is a table; the JSON root is an array". The first token decides it.
- **For scale:** PyYAML's C loader (`CSafeLoader`) took 3.4 s and 574 MB on 14 MB of the same YAML, where we take 0.13 s and 55 MB.

### M6 (medium, part documented). Pages and Numbers writers

| Path | Input | Time | Peak memory |
|---|---|---|---|
| Markdown to Pages | 1.0 MB | 0.24 s | 139 MB |
| Markdown to Pages | 4.0 MB | 1.00 s | 503 MB |
| Markdown to Pages | 16.0 MB | 4.25 s, then fails | 1,974 MB |
| CSV to Numbers | 16.0 MB | 0.57 s | 193 MB |
| CSV to Numbers | 64.2 MB | 2.16 s | 614 MB |

- **Pages:** 125 times the input, 4 MB/s. The heap is protobuf trees: `copy_chain` (`src/io/pages/writer.rs:7722`), `emit_data_table` (`:5304`), `rebuild_body` (`:515`). Tech Debt covers tables at scale and the plain-cell fix.
- **Not documented:** the 16 MB document fails with "more than 65535 ZIP entries" after 4.2 s and 2 GB. The table count is known before the package is built; fail then.
- **Numbers:** all rows are held (`src/converters/to_numbers.rs:170`), then the table (`writer.rs:1460`) and the string list (`:5362`). Linear, about 9.5 times the CSV. Numbers itself stops at a million rows, so this is bounded.

### M7 (medium, documented). JSON to CSV from stdin holds 1.5 times the input

| Input | From a file | From stdin |
|---|---|---|
| `records.100000.json`, 30 MB | 2.5 MB | 40.7 MB |
| `records.1600000.json`, 479 MB | 2.7 MB | 738 MB |
| `records.1600000.jsonl`, 474 MB | 2.7 MB | 733 MB |

Documented (Tech Debt, 2026-09-22). The 1.5 is the buffer's doubling. A temporary file for the second pass, or writing in one pass while the keys match the first object's, would make it constant.

### M8 (medium, part documented). Images that are held whole

Bytes per pixel is peak memory over pixel count.

| Path | 12 MP | 24 MP | 48 MP | Per pixel | Held |
|---|---|---|---|---|---|
| PNG to lossless WebP | 77 MB | 149 MB | 292 MB | 6.1 B | the image, re-read five times (Optimization) |
| PNG to HEIC | 68 MB | 119 MB | 214 MB | 4.4 B | planes and reconstruction |
| PNG to TIFF | 35 MB | 60 MB | 111 MB | 2.3 B | every compressed strip (`src/io/tiff.rs:685-700`) |
| lossless WebP to BMP | 71 MB | not run | 267 MB | 5.6 B | ARGB whole (`webp.md`) |
| progressive JPEG to BMP | 79 MB | not run | 302 MB | 6.3 B | coefficients, 4:4:4 (`src/io/jpeg/reader.rs:576`) |
| TIFF to JPEG | 42 MB | not run | 130 to 176 MB | the file | `read_to_end` (`src/io/tiff.rs:666`) |
| interlaced PNG to BMP | not run | not run | 145 MB | 3.0 B | the image (Adam7) |

- **TIFF** is the one with a cheap fix and no note in the docs. The reader takes the file whole even when it is uncompressed strips (144 MB TIFF to BMP: 146 MB, where PPM to BMP of the same pixels is 3.3 MB). The writer holds the output because the directory goes ahead of the data; with a seekable output (the `.part` file) strips can go out as they close. It also casts offsets to `u32` (`tiff.rs`, `data_at as u32`), so output past 4 GB would wrap; I did not test that.
- **HEIC encode** is the slowest image path: 48 MP in 9.0 s of wall clock and 71 s of CPU. Apple's hardware encoder (`sips`) takes 0.93 s at 563 MB. Documented under Optimization.
- **Batch:** `--jobs` defaults to the CPU count, and the HEIC encoder already uses every core. Ten 12 MP PNGs to HEIC: 19.6 s and 580 MB at the default, 21.9 s and 148 MB with `--jobs 1`. Ten 12 MP JPEGs to lossless WebP peak at 715 MB. Capping jobs for writers that thread internally would save the memory for nothing lost.

### Low

- **L1. `open_single` counts a line's characters for every glyph.** `src/io/pdf/text.rs:67-69`: `line.text.chars().count() <= 1`. 88 of 2,495 samples on the Intel manual. Use `chars().nth(1).is_none()`.
- **L2. PDF to Markdown, HTML or Word holds every block** before writing (`src/io/pdf/markdown.rs:37-46`), because the body size is found from the whole document. Same time as text; fine at these sizes.
- **L3. Object streams are cloned on every lookup.** `src/io/pdf/document.rs:279` and `:345-352` return `objects.clone()` for each `get`. It did not show in the Intel profile; an `Rc<[..]>` would remove it.
- **L4. Encrypted PDFs.** The 9/11 Commission Report and the PDF 1.7 specification are both refused ("encrypted PDFs are not supported"); both have an empty user password and open everywhere else. Documented, but two of my six real PDFs hit it.
- **L5. The benchmark inputs do not show H1 or H3.** `pdf-text`'s inputs are 300 pages and flat records; the recorded 10 to 22 MB peaks are real but small files hide the slab cost. A 1,000-page input and a nested JSON Lines input would have caught both.

## 3. Checked and fine

### Streaming data: constant memory, linear time, files and stdin

| Path | 16 MB | 64 MB | 257 MB | Peak memory |
|---|---|---|---|---|
| CSV to JSON | 0.077 s | 0.270 s | 1.04 s (247 MB/s) | 2.5 to 2.8 MB |
| CSV to JSON Lines | 0.082 s | 0.257 s | 1.01 s | 2.5 MB |
| CSV to TSV | 0.090 s | 0.312 s | 1.14 s | 2.3 MB |
| TSV to CSV | 0.080 s | 0.303 s | 1.13 s | 2.4 MB |

| Path | 30 MB | 120 MB | 479 MB | Peak memory |
|---|---|---|---|---|
| JSON to CSV | 0.207 s | 0.814 s | 3.16 s (152 MB/s) | 2.5 to 2.7 MB |
| JSON Lines to JSON | 0.114 s | 0.389 s | 1.54 s (308 MB/s) | 2.2 MB |
| JSON Lines to CSV | 0.204 s | 0.812 s | 3.16 s | 2.6 MB |

- From stdin: CSV, TSV and JSON Lines to JSON, and JSON to JSON Lines, are the same times at 2.2 to 2.8 MB. Only JSON to CSV buffers (M7).
- Real files: NYC collisions CSV (355 MB, 1.7 million rows, 29 columns) to JSON in 2.08 s at 2.9 MB, to TSV in 1.66 s at 2.3 MB, to Markdown in 2.03 s at 2.3 MB. `citylots.json` (181 MB) to JSON Lines in 0.70 s at 2.4 MB. GitHub Archive (470 MB) to JSON in 1.11 s at 3.3 MB.
- Writing to stdout costs nothing against writing a file (within noise on six paths).

### Spreadsheet writers: constant memory

| Path | 16 MB | 64 MB | 355 MB (NYC) | Peak memory |
|---|---|---|---|---|
| CSV to Excel | 0.35 s | 1.24 s | 8.88 s (40 MB/s) | 6.7 to 8.2 MB |
| CSV to ODS | 0.43 s | 1.68 s | 10.2 s | 6.0 to 7.4 MB |

LibreOffice on the 64 MB CSV: 17.3 s and 1,595 MB to Excel, 12.7 s and 565 MB to ODS.

### Against reference tools, same files, same session

| Job | Sublime | Reference |
|---|---|---|
| CSV to JSON, 64 MB | 0.27 s, 2.5 MB | Python `csv`+`json` 2.61 s, 13 MB; Miller 1.13 s, 725 MB |
| JSON to CSV, 120 MB | 0.81 s, 2.7 MB | Python 2.79 s, 782 MB |
| JSON to JSON Lines, 120 MB | 0.39 s, 2.3 MB | `jq -c '.[]'` 4.96 s, 706 MB |
| CSV to Excel, 16 MB | 0.35 s, 6.7 MB | openpyxl write-only 8.9 s, 38 MB; LibreOffice 5.6 s, 522 MB |
| Markdown to HTML, 4 MB | 0.041 s, 12.7 MB | pandoc 8.9 s, 785 MB |
| Markdown to Word, 4 MB | 0.126 s, 19 MB | pandoc 9.1 s, 928 MB |
| Word to Markdown, 2.9 MB | 0.147 s, 89 MB | pandoc 10.7 s, 1,519 MB |
| Shakespeare EPUB to Markdown | 0.134 s, 74 MB | pandoc 16.1 s, 1,603 MB |
| Shakespeare HTML to Markdown, 7 MB | 0.075 s, 9.9 MB | pandoc 10.6 s, 2,898 MB |
| PDF to text, Intel SDM | 3.02 s, 263 MB | pdftotext 5.04 s, 114 MB |
| JPEG to PNG, 48 MP | 1.43 s, 36 MB | ImageMagick 8.21 s, 1,111 MB; sips 3.39 s, 404 MB |
| PNG to JPEG, 48 MP | 0.49 s, 12 MB | ImageMagick 1.49 s, 836 MB; sips 0.92 s, 281 MB |
| TIFF (LZW) to PNG, 48 MP | 1.95 s, 133 MB | ImageMagick 7.24 s, 1,117 MB |
| PNG to lossless WebP, 48 MP | 1.00 s, 292 MB | ImageMagick (lossy) 12.0 s, 936 MB |
| lossy WebP to PNG, 48 MP | 2.58 s, 22 MB | ImageMagick 15.6 s, 1,304 MB |
| HEIC to JPEG, 48 MP | 0.23 s, 66 MB | sips 0.31 s, 66 MB |
| HEIC to PNG, 48 MP | 1.78 s, 63 MB | sips 3.12 s, 416 MB |

ImageMagick here is the Q16 HDRI build, which accounts for much of its memory.

### Images that stream: flat memory from 12 to 48 MP

| Path | 12 MP | 24 MP | 48 MP | Peak memory at 48 MP |
|---|---|---|---|---|
| PNG to JPEG | 0.14 s | 0.25 s | 0.49 s | 12.3 MB |
| PNG to BMP | 0.13 s | 0.22 s | 0.46 s | 7.0 MB |
| PNG to QOI | 0.20 s | 0.39 s | 0.76 s | 6.5 MB |
| BMP to PNG | 0.22 s | not run | 0.91 s | 12.3 MB |
| BMP to JPEG | 0.06 s | not run | 0.11 s | 10.2 MB |
| PPM to JPEG | not run | not run | 0.11 s | 9.3 MB |
| 16-bit PNG to JPEG | not run | not run | 0.49 s | 12.2 MB |
| JPEG to PNG | 0.41 s | 0.75 s | 1.43 s | 36 MB (the JPEG file, 19 MB, is held) |
| JPEG to BMP | 0.15 s | 0.31 s | 0.61 s | 30 MB |
| lossy WebP to JPEG | 0.34 s | not run | 1.26 s | 18.9 MB |
| HEIC to JPEG | 0.10 s | not run | 0.23 s | 66 MB |

- A 91 MP JPEG to BMP: 1.11 s at 51 MB. Apple's 36 MP wallpapers (HEIC grids): 0.22 s and 0.38 s at 66 and 82 MB.
- PNG from stdin streams as from a file (12.2 MB at 48 MP). BMP and TIFF from stdin are read whole (148 and 216 MB at 48 MP), which the docs say for BMP.

### Documents that do not build the model

| Path | 1 MB | 4 MB | 16 MB | 64 MB | Peak at 16 MB |
|---|---|---|---|---|---|
| Markdown to HTML | 0.022 s | 0.041 s | 0.092 s | 0.34 s | 41 MB |
| Markdown to text | 0.015 s | 0.056 s | 0.120 s | 0.42 s | 41 MB |
| Markdown to Word | 0.046 s | 0.126 s | 0.443 s | 1.81 s | 61 MB |
| HTML to Markdown | 0.042 s | 0.094 s | 0.142 s | 0.51 s | 24 MB |
| HTML to Word | not run | not run | 0.478 s | not run | 44 MB |

All linear; memory is 1.5 to 4 times the input, as `markdown.md` says. Markdown with 80,000 separate lists or 80,000 links converts linearly to Word, ODT and HTML.

## 4. Not covered

- The WebAssembly build. The two places where a native-only lazy allocation would become real memory there (H1, and M4's `with_capacity`) are from reading the code.
- Pages and Numbers files made by Apple's apps (only our own writer's output), and Excel files made by Excel (LibreOffice's, openpyxl's and ours).
- Scanned PDFs and PDF to image at scale; CCITT and JBIG2 are refused anyway.
- TGA, ICO, QOI and Netpbm inputs beyond PPM; 16-bit TIFF; CMYK JPEG (refused); HEIC encode at `--effort fast` and `max`.
- RTF and EPUB from other producers at scale; the RTF reader's quadratic shapes are in 1d.
- Linux. Peak memory on glibc will differ for H1: its large blocks are unmapped on free, so resident memory should stay low while the zeroing and mapping time remains.
- An idle machine. Ratios should hold; absolute numbers will be somewhat better.
- A reference for HEIC encode from `heif-enc`: its x265 library is missing on this Mac.

## Ranking

### Top 10 improvements by real-world payoff

| # | Change | Where | Gain | Status |
|---|---|---|---|---|
| 1 | Size the inflate slab from the input when the limit is loose | `inflate.rs:1062-1074`, `:538` | PDF reads 1.4 to 2 times faster, 60 to 90% less memory, on every multi-page PDF | measured, 3 lines |
| 2 | Fix the email autolink slice | `inline.rs:1751`, `:1754` | no crash on non-ASCII text with an email address | repro kept |
| 3 | One text object per line in the PDF writer | `compose.rs:530`, `:576-621` | PDFs 3 to 5 times smaller, writing about 2 times faster | estimated |
| 4 | ASCII face table and integer `points` | `compose.rs:172-179`, `writer.rs:838` | PDF writing 36% faster | measured |
| 5 | Nested-value loss once per column | `json_to_csv.rs:493-496` | constant memory again; no flood on stderr | by reading; same shape as the scalar case |
| 6 | Stream the ODT body into the deflater | `odt/writer.rs:38-45` | ODT output from 45 to about 20 times the input | estimated from heap sites |
| 7 | Hash maps for Word lists, links, footnotes, comments | `docx/reader.rs:1930`, `:438`, `:1585`, `:877` | 80,000 lists: 7 s to about 0.3 s | by scaling |
| 8 | Windowed inflate for the Excel sheet (already planned); drop the dead `with_capacity`; two-pass ODS | `xlsx/reader.rs:142`, `:344`; `ods/reader.rs:702` | 400,000 rows: 400 MB and 207 MB to tens of MB | planned lever |
| 9 | Slimmer cells and runs in the document model | `document/from_events.rs:722`, `:755`; `docx/reader.rs:2374` | about half the memory on table-heavy Word, ODT, RTF, EPUB | estimated |
| 10 | Stream CSV rows to YAML and XML; spool stdin JSON for CSV; TIFF strips out as they close; cap batch jobs for threaded writers | `value/tree.rs`, `json_to_csv.rs`, `tiff.rs:685`, `batch.rs` | each removes one linear memory term | by reading |

### Paths that already perform well

- CSV, TSV, JSON and JSON Lines among themselves, from files and stdin: 150 to 420 MB/s at 2 to 3 MB, flat to 480 MB.
- CSV to Excel and ODS: 35 to 50 MB/s at 6 to 8 MB, flat to 355 MB.
- CSV to Markdown: 175 MB/s at 2.3 MB.
- PNG, BMP, PPM and QOI among themselves and to JPEG: flat memory, 100 to 1,500 MB/s.
- JPEG, lossy WebP and HEIC decoding: memory near the file size plus a few rows, and faster than `sips` and ImageMagick.
- Markdown and HTML to HTML, text, Markdown and Word: 35 to 190 MB/s, linear, small.
- Real books (EPUB, HTML, text) to anything but PDF: under 0.2 s.
- PDF to text is already faster than pdftotext on every file both could read; fix 1 widens that to about 2.7 times.

## Kept

- `W/README.txt`: what each script and folder is, and how the deleted large inputs are rebuilt.
- `W/scripts/`: `urls.txt` and `fetch.sh`, the generators, `bench.py`, `prof.sh`, `ref_data.py`.
- `W/downloads/` and `W/gen/`: 799 MB in total.
- `W/heapsub/`: the heap-attribution build. `W/patched/patches.diff`: the three measured patches (60 changed lines).
- `W/repro/`: the C1 inputs. `W/logs/`: raw results and profiles.
- `A/target-5-performance-memory/` (320 MB) holds the `heapsub` builds and can be deleted.
